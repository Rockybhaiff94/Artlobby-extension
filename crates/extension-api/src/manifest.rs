//! Extension manifest specification (`manifest.json` / `extension.toml`) and validation.

use std::collections::{BTreeMap, HashSet};
use std::path::Path;

use semver::Version;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use thiserror::Error;

use crate::permissions::Permission;
use crate::version::{CompatibilityError, EXTENSION_API_VERSION, MANIFEST_SCHEMA_VERSION, check_compatibility};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ExtensionCategory {
    AiCaptioning,
    Audio,
    VideoEffects,
    Color,
    Workflow,
    Export,
    Accessibility,
    Utility,
}

impl ExtensionCategory {
    pub const ALL: [Self; 8] = [
        Self::AiCaptioning,
        Self::Audio,
        Self::VideoEffects,
        Self::Color,
        Self::Workflow,
        Self::Export,
        Self::Accessibility,
        Self::Utility,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::AiCaptioning => "AI & Captions",
            Self::Audio => "Audio",
            Self::VideoEffects => "Video Effects",
            Self::Color => "Color",
            Self::Workflow => "Workflow",
            Self::Export => "Export",
            Self::Accessibility => "Accessibility",
            Self::Utility => "Utility",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeveloperInfo {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
    #[serde(default)]
    pub verified: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ApiRange {
    pub min: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max: Option<String>,
}

impl Default for ApiRange {
    fn default() -> Self {
        Self { min: EXTENSION_API_VERSION.into(), max: None }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScreenshotEntry {
    pub path: String,
    #[serde(default)]
    pub caption: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PanelContribution {
    pub id: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    #[serde(default)]
    pub default_open: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CommandContribution {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub description: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SettingKind {
    Bool,
    Text,
    Number,
    Choice { options: Vec<String> },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SettingDef {
    pub key: String,
    pub label: String,
    pub kind: SettingKind,
    pub default: Value,
    #[serde(default)]
    pub description: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExtensionManifest {
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    pub id: String,
    pub name: String,
    pub version: String,
    pub description: String,
    pub developer: DeveloperInfo,
    #[serde(default)]
    pub categories: Vec<ExtensionCategory>,
    #[serde(default)]
    pub api_version: ApiRange,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub screenshots: Vec<ScreenshotEntry>,
    /// Map of platform key (`windows-x86_64`, `macos-aarch64`, `linux-x86_64`, `default`) to relative binary path.
    pub entrypoints: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub permissions: Vec<Permission>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub panels: Vec<PanelContribution>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub commands: Vec<CommandContribution>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub settings: Vec<SettingDef>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub features: Vec<String>,
    #[serde(default = "default_license")]
    pub license: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub homepage: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repository: Option<String>,
}

fn default_schema_version() -> u32 {
    MANIFEST_SCHEMA_VERSION
}

fn default_license() -> String {
    "MIT".into()
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ManifestError {
    #[error("unsupported manifest schemaVersion `{0}` (expected {MANIFEST_SCHEMA_VERSION})")]
    UnsupportedSchema(u32),
    #[error("invalid extension id `{0}`: use reverse-DNS lowercase letters, digits, `.`, `-`, `_`")]
    InvalidId(String),
    #[error("invalid extension name `{0}`")]
    InvalidName(String),
    #[error("invalid SemVer version `{0}`: {1}")]
    InvalidVersion(String, String),
    #[error("invalid developer name")]
    InvalidDeveloper,
    #[error("extension description must not be empty")]
    EmptyDescription,
    #[error("extension must declare at least one entrypoint")]
    NoEntrypoints,
    #[error("unsafe relative path `{0}`")]
    UnsafePath(String),
    #[error("duplicate contribution id `{0}`")]
    DuplicateId(String),
    #[error("invalid permission configuration: {0}")]
    InvalidPermission(String),
    #[error("API compatibility error: {0}")]
    Compatibility(#[from] CompatibilityError),
    #[error("could not parse manifest: {0}")]
    Parse(String),
}

/// Checks whether `rel` is a safe relative path inside an extension package (no traversal or root).
pub fn is_safe_relative_path(rel: &str) -> bool {
    if rel.trim().is_empty() || rel.starts_with('/') || rel.starts_with('\\') || rel.contains(':') {
        return false;
    }
    let p = Path::new(rel);
    !p.is_absolute() && !p.components().any(|c| matches!(c, std::path::Component::ParentDir | std::path::Component::RootDir | std::path::Component::Prefix(_)))
}

fn is_valid_extension_id(id: &str) -> bool {
    (3..=128).contains(&id.len())
        && id.contains('.')
        && !id.starts_with('.')
        && !id.ends_with('.')
        && !id.contains("..")
        && id.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'-' | b'_'))
}

impl ExtensionManifest {
    pub fn from_json_str(s: &str) -> Result<Self, ManifestError> {
        serde_json::from_str(s).map_err(|e| ManifestError::Parse(e.to_string()))
    }

    pub fn from_toml_str(s: &str) -> Result<Self, ManifestError> {
        toml::from_str(s).map_err(|e| ManifestError::Parse(e.to_string()))
    }

    /// Validates structural correctness, path safety, permissions, and host API compatibility.
    pub fn validate(&self) -> Result<(), ManifestError> {
        if self.schema_version != MANIFEST_SCHEMA_VERSION {
            return Err(ManifestError::UnsupportedSchema(self.schema_version));
        }
        if !is_valid_extension_id(&self.id) {
            return Err(ManifestError::InvalidId(self.id.clone()));
        }
        let name = self.name.trim();
        if name.is_empty() || name.chars().count() > 80 {
            return Err(ManifestError::InvalidName(self.name.clone()));
        }
        Version::parse(&self.version).map_err(|e| ManifestError::InvalidVersion(self.version.clone(), e.to_string()))?;
        if self.developer.name.trim().is_empty() {
            return Err(ManifestError::InvalidDeveloper);
        }
        if self.description.trim().is_empty() || self.description.chars().count() > 4000 {
            return Err(ManifestError::EmptyDescription);
        }
        if self.entrypoints.is_empty() {
            return Err(ManifestError::NoEntrypoints);
        }
        for ep in self.entrypoints.values() {
            if !is_safe_relative_path(ep) {
                return Err(ManifestError::UnsafePath(ep.clone()));
            }
        }
        if let Some(icon) = &self.icon
            && !icon.starts_with("icon:")
            && !is_safe_relative_path(icon)
        {
            return Err(ManifestError::UnsafePath(icon.clone()));
        }
        for ss in &self.screenshots {
            if !is_safe_relative_path(&ss.path) {
                return Err(ManifestError::UnsafePath(ss.path.clone()));
            }
        }
        self.validate_contributions()?;
        self.validate_permissions()?;
        check_compatibility(EXTENSION_API_VERSION, &self.api_version.min, self.api_version.max.as_deref())?;
        Ok(())
    }

    fn validate_contributions(&self) -> Result<(), ManifestError> {
        let mut panel_ids = HashSet::new();
        for p in &self.panels {
            if p.id.trim().is_empty() || !panel_ids.insert(p.id.as_str()) {
                return Err(ManifestError::DuplicateId(p.id.clone()));
            }
        }
        let mut cmd_ids = HashSet::new();
        for c in &self.commands {
            if c.id.trim().is_empty() || !cmd_ids.insert(c.id.as_str()) {
                return Err(ManifestError::DuplicateId(c.id.clone()));
            }
        }
        let mut setting_keys = HashSet::new();
        for s in &self.settings {
            if s.key.trim().is_empty() || !setting_keys.insert(s.key.as_str()) {
                return Err(ManifestError::DuplicateId(s.key.clone()));
            }
        }
        Ok(())
    }

    fn validate_permissions(&self) -> Result<(), ManifestError> {
        for perm in &self.permissions {
            match perm {
                Permission::NetworkAccess { hosts } if hosts.is_empty() || hosts.iter().any(|h| h.trim().is_empty() || h == "*") => {
                    return Err(ManifestError::InvalidPermission("networkAccess must name specific non-wildcard hosts".into()));
                }
                Permission::ProcessSpawn { binaries } if binaries.is_empty() || binaries.iter().any(|b| b.trim().is_empty() || b.contains(['/', '\\'])) => {
                    return Err(ManifestError::InvalidPermission("processSpawn must name explicit binary filenames".into()));
                }
                _ => {}
            }
        }
        Ok(())
    }

    /// Selects the best entrypoint relative path for the current host OS and architecture.
    pub fn resolve_entrypoint(&self, os: &str, arch: &str) -> Option<&str> {
        let specific = format!("{os}-{arch}");
        self.entrypoints
            .get(&specific)
            .or_else(|| self.entrypoints.get(os))
            .or_else(|| self.entrypoints.get("default"))
            .map(String::as_str)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> ExtensionManifest {
        ExtensionManifest {
            schema_version: 1,
            id: "org.example.demo".into(),
            name: "Demo Extension".into(),
            version: "0.1.0".into(),
            description: "Example extension".into(),
            developer: DeveloperInfo { name: "Example Dev".into(), url: None, email: None, verified: false },
            categories: vec![ExtensionCategory::Utility],
            api_version: ApiRange::default(),
            icon: None,
            screenshots: vec![],
            entrypoints: BTreeMap::from([("default".into(), "bin/demo".into())]),
            args: vec![],
            permissions: vec![Permission::TimelineRead],
            panels: vec![PanelContribution { id: "main".into(), title: "Demo".into(), icon: None, default_open: false }],
            commands: vec![],
            settings: vec![],
            features: vec![],
            license: "MIT".into(),
            homepage: None,
            repository: None,
        }
    }

    #[test]
    fn valid_manifest_passes() {
        assert!(sample().validate().is_ok());
    }

    #[test]
    fn path_traversal_in_entrypoint_is_rejected() {
        let mut m = sample();
        m.entrypoints.insert("default".into(), "../escape.exe".into());
        assert!(matches!(m.validate(), Err(ManifestError::UnsafePath(_))));
    }

    #[test]
    fn wildcard_network_permission_is_rejected() {
        let mut m = sample();
        m.permissions.push(Permission::NetworkAccess { hosts: vec!["*".into()] });
        assert!(matches!(m.validate(), Err(ManifestError::InvalidPermission(_))));
    }
}
