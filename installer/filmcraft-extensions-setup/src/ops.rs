//! Transactional install, update, repair, verification, backup, rollback, and uninstall engine.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::detect::{
    DetectedInstallation, INSTALL_STATE_FILE, InstallStateRecord, InstalledRecordEntry,
};
use crate::payload::{PayloadBundle, PayloadManifest, file_sha256, sha256_hex};

const BACKUP_DIR_NAME: &str = ".filmcraft-extensions-backup";
const INITIAL_BACKUP_DIR: &str = "initial";
const BACKUP_MANIFEST_FILE: &str = "backup-manifest.json";
const SYSTEM_CONFIG_FILE: &str = "extensions-system.json";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupFileEntry {
    pub rel_path: String,
    pub existed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub original_sha256: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InitialBackupManifest {
    pub created_at: String,
    pub entries: Vec<BackupFileEntry>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OperationReport {
    pub action: String,
    pub success: bool,
    pub install_dir: PathBuf,
    pub data_dir: PathBuf,
    pub extensions_system_version: String,
    pub files_processed: usize,
    pub verified: bool,
    pub rolled_back: bool,
    pub message: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VerifyReport {
    pub valid: bool,
    pub install_dir: PathBuf,
    pub checked_files: usize,
    pub missing_or_corrupt: Vec<String>,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct OpOptions {
    pub ignore_running_check: bool,
    pub inject_fail_after_files: Option<usize>,
}

struct RollbackItem {
    target_path: PathBuf,
    existed_before: bool,
    original_bytes: Vec<u8>,
}

pub fn install_or_update(
    bundle: &PayloadBundle,
    detected: &DetectedInstallation,
    action_name: &str,
    opts: OpOptions,
) -> Result<OperationReport, String> {
    if !detected.found {
        return Err("FilmCraft installation not found. Please install FilmCraft first.".into());
    }
    if !detected.compatible {
        return Err(detected.compatibility_reason.clone());
    }
    if detected.filmcraft_running && !opts.ignore_running_check {
        return Err("FilmCraft is currently running. Please close FilmCraft before continuing.".into());
    }
    if detected.needs_admin {
        return Err(format!(
            "Administrator permission is required to modify `{}`. Re-run Setup as Administrator.",
            detected.install_dir.display()
        ));
    }

    let install_dir = &detected.install_dir;
    let initial_dir = install_dir.join(BACKUP_DIR_NAME).join(INITIAL_BACKUP_DIR);
    let initial_manifest_path = initial_dir.join(BACKUP_MANIFEST_FILE);
    std::fs::create_dir_all(&initial_dir).map_err(|e| format!("create backup dir: {e}"))?;

    let mut initial_backup = if initial_manifest_path.is_file() {
        let raw = std::fs::read(&initial_manifest_path).map_err(|e| format!("read backup manifest: {e}"))?;
        serde_json::from_slice::<InitialBackupManifest>(&raw).map_err(|e| format!("parse backup manifest: {e}"))?
    } else {
        InitialBackupManifest {
            created_at: timestamp_str(),
            entries: Vec::new(),
        }
    };

    let mut rollback_stack: Vec<RollbackItem> = Vec::new();
    let result = apply_payload_transaction(
        bundle,
        detected,
        &initial_dir,
        &mut initial_backup,
        &mut rollback_stack,
        opts,
    );

    if let Err(err) = result {
        perform_rollback(&rollback_stack);
        return Err(err);
    }

    write_atomic(
        &initial_manifest_path,
        &serde_json::to_vec_pretty(&initial_backup).map_err(|e| e.to_string())?,
    )?;

    let verify = verify_installation(install_dir, &bundle.manifest);
    if !verify.valid {
        perform_rollback(&rollback_stack);
        return Err(format!(
            "Installation verification failed ({}), rolled back changes.",
            verify.missing_or_corrupt.join(", ")
        ));
    }

    Ok(OperationReport {
        action: action_name.to_string(),
        success: true,
        install_dir: install_dir.clone(),
        data_dir: detected.data_dir.clone(),
        extensions_system_version: bundle.manifest.extensions_system_version.clone(),
        files_processed: bundle.manifest.entries.len(),
        verified: true,
        rolled_back: false,
        message: "FilmCraft Extensions installed successfully!".into(),
    })
}

fn apply_payload_transaction(
    bundle: &PayloadBundle,
    detected: &DetectedInstallation,
    initial_dir: &Path,
    initial_backup: &mut InitialBackupManifest,
    rollback_stack: &mut Vec<RollbackItem>,
    opts: OpOptions,
) -> Result<(), String> {
    let install_dir = &detected.install_dir;
    let mut state_entries = Vec::with_capacity(bundle.manifest.entries.len());

    for (written_count, entry) in bundle.manifest.entries.iter().enumerate() {
        if let Some(limit) = opts.inject_fail_after_files
            && written_count >= limit
        {
            return Err("Simulated failure during installation (rollback test)".into());
        }
        let target = confined_join(install_dir, &entry.rel_path)?;
        let bytes = bundle.read_verified_entry(entry)?;

        record_initial_backup_if_new(install_dir, initial_dir, initial_backup, &entry.rel_path, &target)?;
        push_tx_snapshot(rollback_stack, &target)?;

        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("create dir `{}`: {e}", parent.display()))?;
        }
        write_atomic(&target, &bytes)?;
        let verified_sha = file_sha256(&target)?;
        if verified_sha != entry.sha256 {
            return Err(format!("post-write hash verification failed for `{}`", entry.rel_path));
        }

        state_entries.push(InstalledRecordEntry {
            rel_path: entry.rel_path.clone(),
            sha256: verified_sha,
            bytes: bytes.len() as u64,
        });
    }

    let sys_cfg_path = install_dir.join(SYSTEM_CONFIG_FILE);
    record_initial_backup_if_new(install_dir, initial_dir, initial_backup, SYSTEM_CONFIG_FILE, &sys_cfg_path)?;
    push_tx_snapshot(rollback_stack, &sys_cfg_path)?;
    let sys_cfg = serde_json::json!({
        "schemaVersion": 1,
        "extensionsSystemVersion": bundle.manifest.extensions_system_version,
        "installedAt": timestamp_str(),
        "bundledRegistryDir": "extensions-registry",
        "marketplaceCatalogUrl": "https://filmcraft.app/api/marketplace/catalog.json"
    });
    write_atomic(&sys_cfg_path, &serde_json::to_vec_pretty(&sys_cfg).map_err(|e| e.to_string())?)?;

    let state_path = install_dir.join(INSTALL_STATE_FILE);
    push_tx_snapshot(rollback_stack, &state_path)?;
    let record = InstallStateRecord {
        extensions_system_version: bundle.manifest.extensions_system_version.clone(),
        installed_at: timestamp_str(),
        filmcraft_version: detected
            .filmcraft_version
            .clone()
            .unwrap_or_else(|| "unknown".into()),
        files: state_entries,
    };
    write_atomic(&state_path, &serde_json::to_vec_pretty(&record).map_err(|e| e.to_string())?)?;
    Ok(())
}

pub fn verify_installation(install_dir: &Path, manifest: &PayloadManifest) -> VerifyReport {
    let mut missing_or_corrupt = Vec::new();
    let mut checked = 0usize;

    for entry in &manifest.entries {
        checked += 1;
        let p = install_dir.join(&entry.rel_path);
        match file_sha256(&p) {
            Ok(actual) if actual == entry.sha256 => {}
            _ => missing_or_corrupt.push(entry.rel_path.clone()),
        }
    }
    for req in [SYSTEM_CONFIG_FILE, INSTALL_STATE_FILE] {
        checked += 1;
        if !install_dir.join(req).is_file() {
            missing_or_corrupt.push(req.to_string());
        }
    }

    VerifyReport {
        valid: missing_or_corrupt.is_empty(),
        install_dir: install_dir.to_path_buf(),
        checked_files: checked,
        missing_or_corrupt,
    }
}

pub fn uninstall(detected: &DetectedInstallation, opts: OpOptions) -> Result<OperationReport, String> {
    if !detected.found {
        return Err("FilmCraft installation not found. Please install FilmCraft first.".into());
    }
    if detected.filmcraft_running && !opts.ignore_running_check {
        return Err("FilmCraft is currently running. Please close FilmCraft before uninstalling Extensions.".into());
    }
    if detected.needs_admin {
        return Err(format!(
            "Administrator permission is required to modify `{}`.",
            detected.install_dir.display()
        ));
    }

    let install_dir = &detected.install_dir;
    let initial_dir = install_dir.join(BACKUP_DIR_NAME).join(INITIAL_BACKUP_DIR);
    let initial_manifest_path = initial_dir.join(BACKUP_MANIFEST_FILE);

    let mut restored_count = 0usize;
    if initial_manifest_path.is_file() {
        let raw = std::fs::read(&initial_manifest_path).map_err(|e| format!("read backup manifest: {e}"))?;
        let backup: InitialBackupManifest = serde_json::from_slice(&raw).map_err(|e| format!("parse backup manifest: {e}"))?;
        for entry in backup.entries.iter().rev() {
            let target = confined_join(install_dir, &entry.rel_path)?;
            if entry.existed {
                let saved = confined_join(&initial_dir, &entry.rel_path)?;
                if saved.is_file() {
                    let bytes = std::fs::read(&saved).map_err(|e| format!("read backup file `{}`: {e}", saved.display()))?;
                    write_atomic(&target, &bytes)?;
                    restored_count += 1;
                }
            } else if target.is_file() {
                let _ = std::fs::remove_file(&target);
                prune_empty_parents(install_dir, target.parent());
                restored_count += 1;
            }
        }
    }

    for meta in [INSTALL_STATE_FILE, SYSTEM_CONFIG_FILE] {
        let p = install_dir.join(meta);
        if p.is_file() {
            let _ = std::fs::remove_file(p);
        }
    }
    let reg_dir = install_dir.join("extensions-registry");
    if reg_dir.is_dir() && std::fs::read_dir(&reg_dir).is_ok_and(|mut rd| rd.next().is_none()) {
        let _ = std::fs::remove_dir(reg_dir);
    }
    let backup_root = install_dir.join(BACKUP_DIR_NAME);
    if backup_root.is_dir() {
        let _ = std::fs::remove_dir_all(backup_root);
    }

    Ok(OperationReport {
        action: "uninstall".into(),
        success: true,
        install_dir: install_dir.clone(),
        data_dir: detected.data_dir.clone(),
        extensions_system_version: String::new(),
        files_processed: restored_count,
        verified: true,
        rolled_back: false,
        message: "FilmCraft Extensions System removed safely; user extensions and settings were preserved.".into(),
    })
}

fn record_initial_backup_if_new(
    _install_dir: &Path,
    initial_dir: &Path,
    manifest: &mut InitialBackupManifest,
    rel_path: &str,
    target: &Path,
) -> Result<(), String> {
    if manifest.entries.iter().any(|e| e.rel_path == rel_path) {
        return Ok(());
    }
    if target.is_file() {
        let bytes = std::fs::read(target).map_err(|e| format!("backup read `{}`: {e}", target.display()))?;
        let sha = sha256_hex(&bytes);
        let dest = confined_join(initial_dir, rel_path)?;
        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("create backup dir: {e}"))?;
        }
        write_atomic(&dest, &bytes)?;
        manifest.entries.push(BackupFileEntry {
            rel_path: rel_path.to_string(),
            existed: true,
            original_sha256: Some(sha),
        });
    } else {
        manifest.entries.push(BackupFileEntry {
            rel_path: rel_path.to_string(),
            existed: false,
            original_sha256: None,
        });
    }
    Ok(())
}

fn push_tx_snapshot(stack: &mut Vec<RollbackItem>, target: &Path) -> Result<(), String> {
    if target.is_file() {
        let original_bytes = std::fs::read(target).map_err(|e| format!("snapshot `{}`: {e}", target.display()))?;
        stack.push(RollbackItem {
            target_path: target.to_path_buf(),
            existed_before: true,
            original_bytes,
        });
    } else {
        stack.push(RollbackItem {
            target_path: target.to_path_buf(),
            existed_before: false,
            original_bytes: Vec::new(),
        });
    }
    Ok(())
}

fn perform_rollback(stack: &[RollbackItem]) {
    for item in stack.iter().rev() {
        if item.existed_before {
            let _ = write_atomic(&item.target_path, &item.original_bytes);
        } else if item.target_path.is_file() {
            let _ = std::fs::remove_file(&item.target_path);
        }
    }
}

fn prune_empty_parents(stop_at: &Path, start: Option<&Path>) {
    let mut cur = start.map(Path::to_path_buf);
    while let Some(dir) = cur {
        if dir == stop_at {
            break;
        }
        if std::fs::read_dir(&dir).is_ok_and(|mut rd| rd.next().is_none()) {
            let parent = dir.parent().map(Path::to_path_buf);
            let _ = std::fs::remove_dir(&dir);
            cur = parent;
        } else {
            break;
        }
    }
}

fn confined_join(root: &Path, rel: &str) -> Result<PathBuf, String> {
    if rel.is_empty() || rel.starts_with('/') || rel.starts_with('\\') || rel.contains(':') {
        return Err(format!("unsafe relative path `{rel}`"));
    }
    let mut out = root.to_path_buf();
    for seg in rel.split(['/', '\\']) {
        if seg.is_empty() || seg == "." || seg == ".." {
            return Err(format!("invalid path segment `{seg}` in `{rel}`"));
        }
        out.push(seg);
    }
    Ok(out)
}

fn write_atomic(dest: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("create dir `{}`: {e}", parent.display()))?;
    }
    let tmp = dest.with_extension("fcsetup.tmp");
    std::fs::write(&tmp, bytes).map_err(|e| format!("write `{}`: {e}", tmp.display()))?;
    std::fs::rename(&tmp, dest).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        format!("replace `{}`: {e}", dest.display())
    })
}

fn timestamp_str() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    format!("unix:{secs}")
}

#[cfg(test)]
mod tests {
    use std::io::Write;
    use zip::write::SimpleFileOptions;
    use zip::{CompressionMethod, ZipWriter};

    use super::*;
    use crate::detect::{InstallStatus, detect_at_dir};
    use crate::payload::{PayloadEntry, PayloadManifest};

    fn make_payload(sys_ver: &str, files: &[(&str, &[u8])]) -> PayloadBundle {
        let mut cursor = std::io::Cursor::new(Vec::new());
        let mut entries = Vec::new();
        {
            let mut zw = ZipWriter::new(&mut cursor);
            let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
            for (rel, data) in files {
                zw.start_file(*rel, opts).unwrap();
                zw.write_all(data).unwrap();
                entries.push(PayloadEntry {
                    rel_path: (*rel).to_string(),
                    sha256: sha256_hex(data),
                    bytes: data.len() as u64,
                });
            }
            zw.finish().unwrap();
        }
        let manifest = PayloadManifest {
            extensions_system_version: sys_ver.into(),
            min_filmcraft_version: "0.21.0".into(),
            entries,
        };
        PayloadBundle::from_zip_and_manifest(manifest, cursor.into_inner())
    }

    #[test]
    fn install_verify_repair_update_rollback_and_uninstall_preserve_user_data() {
        let tmp = tempfile::tempdir().unwrap();
        let install_dir = tmp.path().join("FilmCraft");
        let data_dir = install_dir.join("data");
        std::fs::create_dir_all(data_dir.join("extensions/installed")).unwrap();
        std::fs::write(install_dir.join("portable.txt"), b"portable").unwrap();
        std::fs::write(install_dir.join("filmcraft.exe"), b"original-filmcraft-exe").unwrap();
        std::fs::write(install_dir.join("filmcraft-version.txt"), b"0.21.1").unwrap();
        let user_state = br#"{"extensions":{"com.user.custom":{"enabled":true}}}"#;
        std::fs::write(data_dir.join("extensions/extensions-state.json"), user_state).unwrap();

        let p1 = make_payload("1.0.0", &[
            ("filmcraft.exe", b"upgraded-filmcraft-v1"),
            ("libunwind.dll", b"libunwind-binary"),
            ("extensions-registry/caption.fcex", b"fcex-v1"),
        ]);

        // Missing folder reports not found
        assert!(!detect_at_dir(&tmp.path().join("missing"), &p1.manifest, "test").found);

        let det = detect_at_dir(&install_dir, &p1.manifest, "test");
        assert!(det.found);
        assert!(det.compatible);
        assert_eq!(det.status, InstallStatus::NotInstalled);

        let report = install_or_update(&p1, &det, "install", OpOptions { ignore_running_check: true, inject_fail_after_files: None }).unwrap();
        assert!(report.verified);
        assert_eq!(std::fs::read(install_dir.join("filmcraft.exe")).unwrap(), b"upgraded-filmcraft-v1");
        assert!(install_dir.join("libunwind.dll").is_file());
        assert!(matches!(detect_at_dir(&install_dir, &p1.manifest, "test").status, InstallStatus::Installed { .. }));

        // Corrupt a file -> detected Incomplete -> Repair restores it
        std::fs::write(install_dir.join("libunwind.dll"), b"corrupted").unwrap();
        let broken = detect_at_dir(&install_dir, &p1.manifest, "test");
        assert!(matches!(broken.status, InstallStatus::Incomplete { .. }));
        install_or_update(&p1, &broken, "repair", OpOptions { ignore_running_check: true, inject_fail_after_files: None }).unwrap();
        assert_eq!(std::fs::read(install_dir.join("libunwind.dll")).unwrap(), b"libunwind-binary");

        // Update with injected failure rolls back cleanly without corrupting v1
        let p2 = make_payload("1.1.0", &[
            ("filmcraft.exe", b"upgraded-filmcraft-v2"),
            ("libunwind.dll", b"libunwind-v2"),
            ("extensions-registry/caption.fcex", b"fcex-v2"),
        ]);
        let det_upd = detect_at_dir(&install_dir, &p2.manifest, "test");
        assert!(matches!(det_upd.status, InstallStatus::UpdateAvailable { .. }));
        assert!(install_or_update(&p2, &det_upd, "update", OpOptions { ignore_running_check: true, inject_fail_after_files: Some(1) }).is_err());
        assert_eq!(std::fs::read(install_dir.join("filmcraft.exe")).unwrap(), b"upgraded-filmcraft-v1");

        // Real Update succeeds and preserves user extensions-state.json
        install_or_update(&p2, &det_upd, "update", OpOptions { ignore_running_check: true, inject_fail_after_files: None }).unwrap();
        assert_eq!(std::fs::read(install_dir.join("filmcraft.exe")).unwrap(), b"upgraded-filmcraft-v2");
        assert_eq!(std::fs::read(data_dir.join("extensions/extensions-state.json")).unwrap(), user_state);

        // Uninstall restores original filmcraft.exe and preserves user extensions
        let det_uninst = detect_at_dir(&install_dir, &p2.manifest, "test");
        uninstall(&det_uninst, OpOptions { ignore_running_check: true, inject_fail_after_files: None }).unwrap();
        assert_eq!(std::fs::read(install_dir.join("filmcraft.exe")).unwrap(), b"original-filmcraft-exe");
        assert!(!install_dir.join("extensions-system.json").exists());
        assert_eq!(std::fs::read(data_dir.join("extensions/extensions-state.json")).unwrap(), user_state);
    }
}
