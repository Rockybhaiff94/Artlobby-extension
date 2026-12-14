//! Extension installation store: installed extensions, enable/disable, permissions, updates, and settings.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use chrono::Utc;
use filmcraft_extension_api::{
    EXTENSION_API_VERSION, ExtensionManifest, Permission, check_compatibility,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::error::{ExtensionError, Result};
use crate::package::{extract_package, inspect_package, load_manifest_from_dir};
use crate::policy::PermissionGate;

const STATE_FILE: &str = "extensions-state.json";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum InstallSource {
    Package { file_name: String },
    LocalDev { source_path: String },
    Registry { registry_id: String },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum CompatibilityState {
    Compatible,
    Incompatible { reason: String },
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum RuntimeStatus {
    #[default]
    Stopped,
    Running,
    Faulted { reason: String },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InstalledExtension {
    pub manifest: ExtensionManifest,
    pub install_dir: PathBuf,
    pub source: InstallSource,
    pub enabled: bool,
    pub granted_permissions: Vec<Permission>,
    pub installed_at: String,
    pub updated_at: String,
    pub compatibility: CompatibilityState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub package_sha256: Option<String>,
    #[serde(skip)]
    pub runtime_status: RuntimeStatus,
}

impl InstalledExtension {
    pub fn is_compatible(&self) -> bool {
        matches!(self.compatibility, CompatibilityState::Compatible)
    }

    pub fn has_pending_permissions(&self) -> bool {
        self.manifest
            .permissions
            .iter()
            .any(|req| !self.granted_permissions.iter().any(|g| g.grants(req)))
    }
}

#[derive(Default, Serialize, Deserialize)]
struct StoreStateFile {
    version: u32,
    extensions: BTreeMap<String, InstalledExtension>,
}

/// Persistent manager for all installed extensions under `<data_dir>/extensions/`.
#[derive(Default)]
pub struct ExtensionStore {
    root_dir: Option<PathBuf>,
    extensions: BTreeMap<String, InstalledExtension>,
    settings_cache: BTreeMap<String, Value>,
}

impl ExtensionStore {
    pub fn set_dir(&mut self, data_dir: &Path) {
        self.root_dir = Some(data_dir.to_path_buf());
        self.extensions.clear();
        self.settings_cache.clear();
        let state_path = self.state_file();
        if let Some(path) = state_path
            && let Ok(bytes) = std::fs::read(&path)
            && let Ok(parsed) = serde_json::from_slice::<StoreStateFile>(&bytes)
        {
            for (id, mut ext) in parsed.extensions {
                ext.compatibility = check_manifest_compat(&ext.manifest);
                self.extensions.insert(id, ext);
            }
        }
    }

    pub fn root_dir(&self) -> Option<&Path> {
        self.root_dir.as_deref()
    }

    pub fn extensions_dir(&self) -> Option<PathBuf> {
        self.root_dir.as_ref().map(|r| r.join("extensions"))
    }

    pub fn data_dir_for(&self, id: &str) -> Option<PathBuf> {
        self.root_dir.as_ref().map(|r| r.join("extensions-data").join(id))
    }

    pub fn work_dir_for(&self, id: &str) -> Option<PathBuf> {
        self.data_dir_for(id).map(|d| d.join("work"))
    }

    fn state_file(&self) -> Option<PathBuf> {
        self.extensions_dir().map(|d| d.join(STATE_FILE))
    }

    fn settings_file(&self, id: &str) -> Option<PathBuf> {
        self.data_dir_for(id).map(|d| d.join("settings.json"))
    }

    pub fn list(&self) -> Vec<&InstalledExtension> {
        self.extensions.values().collect()
    }

    pub fn get(&self, id: &str) -> Option<&InstalledExtension> {
        self.extensions.get(id)
    }

    pub fn get_mut(&mut self, id: &str) -> Option<&mut InstalledExtension> {
        self.extensions.get_mut(id)
    }

    pub fn set_runtime_status(&mut self, id: &str, status: RuntimeStatus) {
        if let Some(ext) = self.extensions.get_mut(id) {
            ext.runtime_status = status;
        }
    }

    /// Builds a sandboxed [`PermissionGate`] for an installed, enabled extension.
    pub fn gate_for(&self, id: &str) -> Result<PermissionGate> {
        let ext = self.extensions.get(id).ok_or_else(|| ExtensionError::NotInstalled(id.into()))?;
        let data_dir = self.data_dir_for(id).ok_or_else(|| ExtensionError::Package("extension store not configured".into()))?;
        let work_dir = data_dir.join("work");
        Ok(PermissionGate::new(id, data_dir, work_dir, ext.granted_permissions.clone()))
    }

    /// Installs or updates an extension from a `.fcex` package archive.
    /// When `grant_requested_permissions` is true, the user has explicitly approved the manifest's permissions.
    pub fn install_fcex(&mut self, fcex_path: &Path, source: InstallSource, grant_requested_permissions: bool) -> Result<&InstalledExtension> {
        let ext_root = self.extensions_dir().ok_or_else(|| ExtensionError::Package("extension store directory not configured".into()))?;
        let inspected = inspect_package(fcex_path)?;
        let id = inspected.manifest.id.clone();
        let compat = check_manifest_compat(&inspected.manifest);
        if let CompatibilityState::Incompatible { reason } = &compat {
            return Err(ExtensionError::Incompatible(id, reason.clone()));
        }
        let dest = ext_root.join(&id);
        let manifest = extract_package(fcex_path, &dest)?;
        self.record_install(manifest, dest, source, Some(inspected.package_sha256), grant_requested_permissions)
    }

    /// Installs or links a local extension folder (Developer Mode).
    pub fn install_dev_dir(&mut self, source_dir: &Path, grant_requested_permissions: bool) -> Result<&InstalledExtension> {
        let manifest = load_manifest_from_dir(source_dir)?;
        let compat = check_manifest_compat(&manifest);
        if let CompatibilityState::Incompatible { reason } = &compat {
            return Err(ExtensionError::Incompatible(manifest.id.clone(), reason.clone()));
        }
        let canonical = std::fs::canonicalize(source_dir).unwrap_or_else(|_| source_dir.to_path_buf());
        let source = InstallSource::LocalDev { source_path: canonical.to_string_lossy().into_owned() };
        self.record_install(manifest, canonical, source, None, grant_requested_permissions)
    }

    fn record_install(
        &mut self,
        manifest: ExtensionManifest,
        install_dir: PathBuf,
        source: InstallSource,
        package_sha256: Option<String>,
        grant_requested_permissions: bool,
    ) -> Result<&InstalledExtension> {
        let id = manifest.id.clone();
        if let Some(data_dir) = self.data_dir_for(&id) {
            std::fs::create_dir_all(data_dir.join("work"))?;
        }
        let now = Utc::now().to_rfc3339();
        let existing = self.extensions.get(&id).cloned();
        let granted_permissions = if grant_requested_permissions {
            manifest.permissions.clone()
        } else if let Some(prev) = &existing {
            // Preserve only previously granted permissions that are still valid/declared.
            prev.granted_permissions
                .iter()
                .filter(|g| manifest.permissions.iter().any(|req| g.grants(req)))
                .cloned()
                .collect()
        } else {
            Vec::new()
        };
        let installed_at = existing.as_ref().map(|e| e.installed_at.clone()).unwrap_or_else(|| now.clone());
        let enabled = existing.as_ref().map(|e| e.enabled).unwrap_or(true);
        let record = InstalledExtension {
            manifest,
            install_dir,
            source,
            enabled,
            granted_permissions,
            installed_at,
            updated_at: now,
            compatibility: CompatibilityState::Compatible,
            package_sha256,
            runtime_status: RuntimeStatus::Stopped,
        };
        self.extensions.insert(id.clone(), record);
        self.persist()?;
        self.extensions.get(&id).ok_or(ExtensionError::NotInstalled(id))
    }

    pub fn uninstall(&mut self, id: &str, remove_data: bool) -> Result<()> {
        let Some(ext) = self.extensions.remove(id) else {
            return Err(ExtensionError::NotInstalled(id.into()));
        };
        if !matches!(ext.source, InstallSource::LocalDev { .. }) && ext.install_dir.exists() {
            std::fs::remove_dir_all(&ext.install_dir)?;
        }
        if remove_data && let Some(data_dir) = self.data_dir_for(id) && data_dir.exists() {
            std::fs::remove_dir_all(data_dir)?;
        }
        self.settings_cache.remove(id);
        self.persist()?;
        Ok(())
    }

    pub fn set_enabled(&mut self, id: &str, enabled: bool) -> Result<()> {
        let compat = self.extensions.get(id).ok_or_else(|| ExtensionError::NotInstalled(id.into()))?.compatibility.clone();
        if enabled && let CompatibilityState::Incompatible { reason } = compat {
            return Err(ExtensionError::Incompatible(id.into(), reason));
        }
        let ext = self.extensions.get_mut(id).ok_or_else(|| ExtensionError::NotInstalled(id.into()))?;
        ext.enabled = enabled;
        if !enabled {
            ext.runtime_status = RuntimeStatus::Stopped;
        }
        self.persist()
    }

    /// Grants or revokes a single declared permission on an installed extension.
    pub fn set_permission(&mut self, id: &str, permission: Permission, granted: bool) -> Result<()> {
        let ext = self.extensions.get_mut(id).ok_or_else(|| ExtensionError::NotInstalled(id.into()))?;
        if granted {
            if !ext.manifest.permissions.iter().any(|req| permission.grants(req) || req.grants(&permission)) {
                return Err(ExtensionError::Security(format!(
                    "permission `{}` was not requested in `{id}` manifest",
                    permission.key()
                )));
            }
            ext.granted_permissions.retain(|p| !p.grants(&permission));
            ext.granted_permissions.push(permission);
        } else {
            ext.granted_permissions.retain(|p| !p.grants(&permission));
        }
        self.persist()
    }

    pub fn grant_all_requested(&mut self, id: &str) -> Result<()> {
        let ext = self.extensions.get_mut(id).ok_or_else(|| ExtensionError::NotInstalled(id.into()))?;
        ext.granted_permissions = ext.manifest.permissions.clone();
        self.persist()
    }

    /// Loads settings for `id`, merging manifest defaults with persisted overrides.
    pub fn load_settings(&mut self, id: &str) -> Result<Value> {
        let ext = self.extensions.get(id).ok_or_else(|| ExtensionError::NotInstalled(id.into()))?;
        let mut defaults = Map::new();
        for def in &ext.manifest.settings {
            defaults.insert(def.key.clone(), def.default.clone());
        }
        if let Some(path) = self.settings_file(id)
            && let Ok(bytes) = std::fs::read(path)
            && let Ok(Value::Object(saved)) = serde_json::from_slice::<Value>(&bytes)
        {
            for (k, v) in saved {
                defaults.insert(k, v);
            }
        }
        let value = Value::Object(defaults);
        self.settings_cache.insert(id.into(), value.clone());
        Ok(value)
    }

    pub fn save_settings(&mut self, id: &str, settings: Value) -> Result<()> {
        if !self.extensions.contains_key(id) {
            return Err(ExtensionError::NotInstalled(id.into()));
        }
        let path = self.settings_file(id).ok_or_else(|| ExtensionError::Package("extension store not configured".into()))?;
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let bytes = serde_json::to_vec_pretty(&settings)?;
        filmcraft_format::atomic_write(&path, &bytes)?;
        self.settings_cache.insert(id.into(), settings);
        Ok(())
    }

    fn persist(&self) -> Result<()> {
        let Some(path) = self.state_file() else {
            return Ok(());
        };
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let state = StoreStateFile { version: 1, extensions: self.extensions.clone() };
        let bytes = serde_json::to_vec_pretty(&state)?;
        filmcraft_format::atomic_write(&path, &bytes)?;
        Ok(())
    }
}

pub fn check_manifest_compat(manifest: &ExtensionManifest) -> CompatibilityState {
    match check_compatibility(EXTENSION_API_VERSION, &manifest.api_version.min, manifest.api_version.max.as_deref()) {
        Ok(()) => CompatibilityState::Compatible,
        Err(e) => CompatibilityState::Incompatible { reason: e.to_string() },
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use std::collections::BTreeMap;

    use filmcraft_extension_api::{ApiRange, DeveloperInfo, ExtensionCategory};

    use super::*;
    use crate::package::pack_extension;

    fn make_pkg(dir: &Path, id: &str, version: &str) -> PathBuf {
        let src = dir.join(format!("src_{id}_{version}"));
        std::fs::create_dir_all(src.join("bin")).unwrap();
        std::fs::write(src.join("bin/ext.exe"), b"bin").unwrap();
        let manifest = ExtensionManifest {
            schema_version: 1,
            id: id.into(),
            name: "Sample Ext".into(),
            version: version.into(),
            description: "Sample".into(),
            developer: DeveloperInfo { name: "Dev".into(), url: None, email: None, verified: false },
            categories: vec![ExtensionCategory::AiCaptioning],
            api_version: ApiRange::default(),
            icon: None,
            screenshots: vec![],
            entrypoints: BTreeMap::from([("default".into(), "bin/ext.exe".into())]),
            args: vec![],
            permissions: vec![Permission::TimelineRead, Permission::CaptionsWrite],
            panels: vec![],
            commands: vec![],
            settings: vec![],
            features: vec![],
            license: "MIT".into(),
            homepage: None,
            repository: None,
        };
        std::fs::write(src.join("manifest.json"), serde_json::to_vec_pretty(&manifest).unwrap()).unwrap();
        let out = dir.join(format!("{id}-{version}.fcex"));
        pack_extension(&src, &out).unwrap();
        out
    }

    #[test]
    fn install_permissions_enable_disable_update_and_uninstall() {
        let tmp = tempfile::tempdir().unwrap();
        let fcex1 = make_pkg(tmp.path(), "org.example.sample", "1.0.0");
        let fcex2 = make_pkg(tmp.path(), "org.example.sample", "1.1.0");

        let mut store = ExtensionStore::default();
        store.set_dir(tmp.path());

        let ext = store.install_fcex(&fcex1, InstallSource::Package { file_name: "sample.fcex".into() }, false).unwrap();
        assert!(ext.has_pending_permissions());
        assert!(store.gate_for("org.example.sample").unwrap().require(&Permission::TimelineRead).is_err());

        store.set_permission("org.example.sample", Permission::TimelineRead, true).unwrap();
        assert!(store.gate_for("org.example.sample").unwrap().require(&Permission::TimelineRead).is_ok());

        store.set_enabled("org.example.sample", false).unwrap();
        assert!(!store.get("org.example.sample").unwrap().enabled);
        store.set_enabled("org.example.sample", true).unwrap();

        let updated = store.install_fcex(&fcex2, InstallSource::Package { file_name: "sample2.fcex".into() }, false).unwrap();
        assert_eq!(updated.manifest.version, "1.1.0");
        assert_eq!(updated.granted_permissions, vec![Permission::TimelineRead]);

        store.uninstall("org.example.sample", true).unwrap();
        assert!(store.get("org.example.sample").is_none());
    }
}
