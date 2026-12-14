//! Security sandbox, permission gate, path confinement, and network/command validation.

use std::path::{Component, Path, PathBuf};

use filmcraft_extension_api::{Permission, PermissionSet};
use url::Url;

use crate::error::{ExtensionError, Result};

/// Command prefixes extensions are allowed to invoke when granted `CommandsExecute`.
/// Destructive/host-wide commands (`file.open`, `file.save`, `prefs.set`, `extensions.*`,
/// `app.quit`) are intentionally excluded.
const ALLOWED_COMMAND_PREFIXES: &[&str] = &[
    "captions.",
    "markers.",
    "playhead.",
    "timeline.select",
    "timeline.goTo",
    "transcript.inspect",
    "transcript.search",
    "transcript.select",
    "transcript.createCaptions",
];

/// Enforces capability permissions and sandbox invariants for a single extension instance.
#[derive(Clone, Debug)]
pub struct PermissionGate {
    pub extension_id: String,
    pub data_dir: PathBuf,
    pub work_dir: PathBuf,
    pub permissions: PermissionSet,
}

impl PermissionGate {
    pub fn new(extension_id: impl Into<String>, data_dir: PathBuf, work_dir: PathBuf, granted: Vec<Permission>) -> Self {
        Self { extension_id: extension_id.into(), data_dir, work_dir, permissions: PermissionSet::new(granted) }
    }

    pub fn require(&self, perm: &Permission) -> Result<()> {
        Ok(self.permissions.require(perm)?)
    }

    /// Confines a relative path strictly inside the extension's `work_dir` after checking `FilesystemScoped`.
    pub fn resolve_work_path(&self, rel: &str) -> Result<PathBuf> {
        self.require(&Permission::FilesystemScoped)?;
        confine_path(&self.work_dir, rel)
    }

    /// Confines a relative path strictly inside the extension's `data_dir`.
    pub fn resolve_data_path(&self, rel: &str) -> Result<PathBuf> {
        self.require(&Permission::FilesystemScoped)?;
        confine_path(&self.data_dir, rel)
    }

    /// Validates an outgoing URL against `NetworkAccess`.
    pub fn check_url(&self, raw_url: &str) -> Result<Url> {
        validate_network_url(raw_url, &self.permissions.granted)
    }

    /// Validates a FilmCraft command against `CommandsExecute` and the safe command allowlist.
    pub fn check_command(&self, command_id: &str) -> Result<()> {
        self.require(&Permission::CommandsExecute)?;
        if !is_allowed_command(command_id) {
            return Err(ExtensionError::Security(format!(
                "extension `{}` is not allowed to invoke restricted command `{command_id}`",
                self.extension_id
            )));
        }
        Ok(())
    }
}

/// Ensures `rel` stays strictly inside `root`, rejecting absolute paths, drive prefixes, and `..`.
pub fn confine_path(root: &Path, rel: &str) -> Result<PathBuf> {
    let trimmed = rel.trim();
    if trimmed.is_empty() || trimmed.contains('\0') {
        return Err(ExtensionError::Security("empty or null path".into()));
    }
    let candidate = Path::new(trimmed);
    if candidate.is_absolute() {
        return Err(ExtensionError::Security(format!("absolute path `{trimmed}` is forbidden outside sandbox")));
    }
    let mut clean = PathBuf::new();
    for comp in candidate.components() {
        match comp {
            Component::Normal(part) => clean.push(part),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(ExtensionError::Security(format!("path traversal `{trimmed}` is forbidden")));
            }
        }
    }
    if clean.as_os_str().is_empty() {
        return Err(ExtensionError::Security("path resolves to empty relative target".into()));
    }
    Ok(root.join(clean))
}

/// Checks whether a FilmCraft command id is safe for third-party extension execution.
pub fn is_allowed_command(command_id: &str) -> bool {
    ALLOWED_COMMAND_PREFIXES.iter().any(|prefix| command_id == *prefix || command_id.starts_with(prefix))
}

/// Validates an HTTPS URL and verifies its hostname is covered by a granted `NetworkAccess` permission.
pub fn validate_network_url(raw_url: &str, granted: &[Permission]) -> Result<Url> {
    let url = Url::parse(raw_url).map_err(|e| ExtensionError::Security(format!("invalid URL `{raw_url}`: {e}")))?;
    if url.scheme() != "https" {
        return Err(ExtensionError::Security(format!("only HTTPS network access is allowed, got `{}`", url.scheme())));
    }
    let host = url.host_str().ok_or_else(|| ExtensionError::Security(format!("URL `{raw_url}` has no host")))?;
    let gate = PermissionSet::new(granted.to_vec());
    gate.require(&Permission::NetworkAccess { hosts: vec![host.to_string()] })?;
    Ok(url)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn path_confinement_blocks_traversal_and_absolute_paths() {
        let root = PathBuf::from("sandbox/work");
        assert!(confine_path(&root, "audio/clip.wav").is_ok());
        assert!(confine_path(&root, "../secret.txt").is_err());
        assert!(confine_path(&root, "/etc/passwd").is_err());
        assert!(confine_path(&root, "C:\\Windows\\system32").is_err());
    }

    #[test]
    fn command_allowlist_blocks_destructive_commands() {
        assert!(is_allowed_command("captions.add"));
        assert!(is_allowed_command("markers.add"));
        assert!(!is_allowed_command("file.open"));
        assert!(!is_allowed_command("prefs.set"));
        assert!(!is_allowed_command("app.quit"));
    }

    #[test]
    fn network_url_requires_https_and_declared_host() {
        let perms = vec![Permission::NetworkAccess { hosts: vec!["huggingface.co".into()] }];
        assert!(validate_network_url("https://huggingface.co/model.bin", &perms).is_ok());
        assert!(validate_network_url("http://huggingface.co/model.bin", &perms).is_err());
        assert!(validate_network_url("https://attacker.example/exfil", &perms).is_err());
    }
}
