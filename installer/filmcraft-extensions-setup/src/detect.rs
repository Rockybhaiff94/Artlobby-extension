//! Auto-detection of FilmCraft installation, version compatibility, running state, and status.

use std::fs::OpenOptions;
use std::path::{Path, PathBuf};
use std::process::Command;

use semver::Version;
use serde::{Deserialize, Serialize};

use crate::payload::{PayloadManifest, file_sha256};
use crate::pe_version::read_filmcraft_version;

pub const INSTALL_STATE_FILE: &str = ".filmcraft-extensions-install.json";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InstalledRecordEntry {
    pub rel_path: String,
    pub sha256: String,
    pub bytes: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InstallStateRecord {
    pub extensions_system_version: String,
    pub installed_at: String,
    pub filmcraft_version: String,
    pub files: Vec<InstalledRecordEntry>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum InstallStatus {
    NotInstalled,
    Installed { version: String },
    UpdateAvailable { installed_version: String, available_version: String },
    Incomplete { version: String, missing_or_corrupt: Vec<String> },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DetectedInstallation {
    pub found: bool,
    pub install_dir: PathBuf,
    pub data_dir: PathBuf,
    pub filmcraft_exe: PathBuf,
    pub filmcraft_version: Option<String>,
    pub compatible: bool,
    pub compatibility_reason: String,
    pub status: InstallStatus,
    pub filmcraft_running: bool,
    pub needs_admin: bool,
    pub detection_source: String,
}

pub fn auto_detect(explicit_dir: Option<&Path>, payload: &PayloadManifest) -> DetectedInstallation {
    if let Some(dir) = explicit_dir {
        return detect_at_dir(dir, payload, "manual");
    }
    if let Ok(env_dir) = std::env::var("FILMCRAFT_INSTALL_DIR") {
        let p = PathBuf::from(env_dir);
        if p.join("filmcraft.exe").is_file() {
            return detect_at_dir(&p, payload, "environment");
        }
    }
    for (source, cand) in candidate_directories() {
        if cand.join("filmcraft.exe").is_file() {
            return detect_at_dir(&cand, payload, &source);
        }
    }
    DetectedInstallation {
        found: false,
        install_dir: PathBuf::new(),
        data_dir: resolve_default_data_dir(),
        filmcraft_exe: PathBuf::new(),
        filmcraft_version: None,
        compatible: false,
        compatibility_reason: "FilmCraft installation not found. Please install FilmCraft first.".into(),
        status: InstallStatus::NotInstalled,
        filmcraft_running: is_filmcraft_process_running(),
        needs_admin: false,
        detection_source: "none".into(),
    }
}

pub fn detect_at_dir(dir: &Path, payload: &PayloadManifest, source: &str) -> DetectedInstallation {
    let exe = dir.join("filmcraft.exe");
    let found = exe.is_file();
    let data_dir = if dir.join("portable.txt").is_file() {
        dir.join("data")
    } else {
        resolve_default_data_dir()
    };

    if !found {
        return DetectedInstallation {
            found: false,
            install_dir: dir.to_path_buf(),
            data_dir,
            filmcraft_exe: exe,
            filmcraft_version: None,
            compatible: false,
            compatibility_reason: "FilmCraft installation not found. Please install FilmCraft first.".into(),
            status: InstallStatus::NotInstalled,
            filmcraft_running: is_filmcraft_process_running(),
            needs_admin: false,
            detection_source: source.to_string(),
        };
    }

    let version = read_filmcraft_version(dir, &exe);
    let (compatible, compatibility_reason) = check_version_compat(version.as_deref(), &payload.min_filmcraft_version);
    let status = inspect_existing_install(dir, payload);
    let needs_admin = !is_dir_writable(dir);
    let running = is_filmcraft_process_running() || is_exe_locked(&exe);

    DetectedInstallation {
        found: true,
        install_dir: dir.to_path_buf(),
        data_dir,
        filmcraft_exe: exe,
        filmcraft_version: version,
        compatible,
        compatibility_reason,
        status,
        filmcraft_running: running,
        needs_admin,
        detection_source: source.to_string(),
    }
}

pub fn check_version_compat(found: Option<&str>, min_ver: &str) -> (bool, String) {
    let Some(ver_str) = found else {
        return (true, "Version metadata unavailable; proceeding with compatibility check.".into());
    };
    let clean_found = ver_str.split(['-', '+']).next().unwrap_or(ver_str);
    let clean_min = min_ver.split(['-', '+']).next().unwrap_or(min_ver);
    match (Version::parse(clean_found), Version::parse(clean_min)) {
        (Ok(cur), Ok(min)) if cur >= min => (true, format!("Compatible (FilmCraft v{ver_str} >= v{min_ver})")),
        (Ok(_), Ok(_)) => (
            false,
            format!("FilmCraft v{ver_str} is older than required v{min_ver}; update FilmCraft first."),
        ),
        _ => (true, format!("Detected FilmCraft version `{ver_str}`")),
    }
}

pub fn inspect_existing_install(install_dir: &Path, payload: &PayloadManifest) -> InstallStatus {
    let state_path = install_dir.join(INSTALL_STATE_FILE);
    let Ok(raw) = std::fs::read(&state_path) else {
        return InstallStatus::NotInstalled;
    };
    let Ok(record) = serde_json::from_slice::<InstallStateRecord>(&raw) else {
        return InstallStatus::Incomplete {
            version: "unknown".into(),
            missing_or_corrupt: vec![INSTALL_STATE_FILE.into()],
        };
    };

    let mut missing_or_corrupt = Vec::new();
    for entry in &payload.entries {
        let target = install_dir.join(&entry.rel_path);
        if !target.is_file() {
            missing_or_corrupt.push(entry.rel_path.clone());
        } else if record.extensions_system_version == payload.extensions_system_version {
            match file_sha256(&target) {
                Ok(actual) if actual == entry.sha256 => {}
                _ => missing_or_corrupt.push(entry.rel_path.clone()),
            }
        }
    }

    if !install_dir.join("extensions-system.json").is_file() {
        missing_or_corrupt.push("extensions-system.json".into());
    }

    if !missing_or_corrupt.is_empty() {
        return InstallStatus::Incomplete {
            version: record.extensions_system_version,
            missing_or_corrupt,
        };
    }

    if record.extensions_system_version != payload.extensions_system_version {
        return InstallStatus::UpdateAvailable {
            installed_version: record.extensions_system_version,
            available_version: payload.extensions_system_version.clone(),
        };
    }

    InstallStatus::Installed {
        version: record.extensions_system_version,
    }
}

pub fn candidate_directories() -> Vec<(String, PathBuf)> {
    let mut cands = Vec::new();
    #[cfg(windows)]
    {
        for (label, hive, subkey, val) in [
            ("registry-hkcu", reg_hive::HKCU, "Software\\FilmCraft", "InstallDir"),
            ("registry-hklm", reg_hive::HKLM, "Software\\FilmCraft", "InstallDir"),
            (
                "registry-app-paths-hkcu",
                reg_hive::HKCU,
                "Software\\Microsoft\\Windows\\CurrentVersion\\App Paths\\filmcraft.exe",
                "Path",
            ),
            (
                "registry-app-paths-hklm",
                reg_hive::HKLM,
                "Software\\Microsoft\\Windows\\CurrentVersion\\App Paths\\filmcraft.exe",
                "Path",
            ),
        ] {
            if let Some(p) = reg_query_string(hive, subkey, val) {
                cands.push((label.to_string(), PathBuf::from(p)));
            }
        }
        if let Some(local_app) = std::env::var_os("LOCALAPPDATA") {
            let base = PathBuf::from(local_app).join("Programs");
            cands.push(("local-appdata-artcraft".into(), base.join("ArtCraft\\FilmCraft")));
            cands.push(("local-appdata".into(), base.join("FilmCraft")));
        }
        if let Some(pf) = std::env::var_os("ProgramFiles") {
            let base = PathBuf::from(pf);
            cands.push(("program-files-artcraft".into(), base.join("ArtCraft\\FilmCraft")));
            cands.push(("program-files".into(), base.join("FilmCraft")));
        }
    }
    cands
}

pub fn resolve_default_data_dir() -> PathBuf {
    if let Some(app_data) = std::env::var_os("APPDATA") {
        return PathBuf::from(app_data).join("FilmCraft");
    }
    std::env::temp_dir().join("FilmCraft")
}

fn is_dir_writable(dir: &Path) -> bool {
    let probe = dir.join(".filmcraft_write_probe.tmp");
    match std::fs::write(&probe, b"ok") {
        Ok(()) => {
            let _ = std::fs::remove_file(&probe);
            true
        }
        Err(_) => false,
    }
}

fn is_exe_locked(exe: &Path) -> bool {
    if !exe.is_file() {
        return false;
    }
    OpenOptions::new().write(true).open(exe).is_err() && is_dir_writable(exe.parent().unwrap_or(Path::new(".")))
}

pub fn is_filmcraft_process_running() -> bool {
    #[cfg(windows)]
    {
        if let Ok(out) = Command::new("tasklist")
            .args(["/FO", "CSV", "/NH", "/FI", "IMAGENAME eq filmcraft.exe"])
            .output()
        {
            let text = String::from_utf8_lossy(&out.stdout).to_ascii_lowercase();
            return text.contains("\"filmcraft.exe\"");
        }
    }
    false
}

#[cfg(windows)]
mod reg_hive {
    pub const HKCU: windows_sys::Win32::System::Registry::HKEY =
        windows_sys::Win32::System::Registry::HKEY_CURRENT_USER;
    pub const HKLM: windows_sys::Win32::System::Registry::HKEY =
        windows_sys::Win32::System::Registry::HKEY_LOCAL_MACHINE;
}

#[cfg(windows)]
fn reg_query_string(
    root: windows_sys::Win32::System::Registry::HKEY,
    subkey: &str,
    value_name: &str,
) -> Option<String> {
    use windows_sys::Win32::System::Registry::{
        HKEY, KEY_READ, RRF_RT_REG_EXPAND_SZ, RRF_RT_REG_SZ, RegCloseKey, RegGetValueW, RegOpenKeyExW,
    };

    let sub_w: Vec<u16> = subkey.encode_utf16().chain(std::iter::once(0)).collect();
    let val_w: Vec<u16> = value_name.encode_utf16().chain(std::iter::once(0)).collect();
    let mut hkey: HKEY = std::ptr::null_mut();
    // SAFETY: valid null-terminated UTF-16 registry subkey strings passed to RegOpenKeyExW.
    let rc = unsafe { RegOpenKeyExW(root, sub_w.as_ptr(), 0, KEY_READ, &mut hkey) };
    if rc != 0 || hkey.is_null() {
        return None;
    }

    let mut byte_len: u32 = 0;
    let flags = RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ;
    // SAFETY: querying required buffer size for value; key handle is valid and closed before return.
    let size_rc = unsafe { RegGetValueW(hkey, std::ptr::null(), val_w.as_ptr(), flags, std::ptr::null_mut(), std::ptr::null_mut(), &mut byte_len) };
    if size_rc != 0 || byte_len < 2 {
        unsafe { RegCloseKey(hkey) };
        return None;
    }

    let mut buf = vec![0u16; (byte_len as usize).div_ceil(2)];
    let mut out_bytes = (buf.len() * 2) as u32;
    // SAFETY: buffer is properly sized for UTF-16 string output.
    let read_rc = unsafe { RegGetValueW(hkey, std::ptr::null(), val_w.as_ptr(), flags, std::ptr::null_mut(), buf.as_mut_ptr().cast(), &mut out_bytes) };
    unsafe { RegCloseKey(hkey) };
    if read_rc != 0 {
        return None;
    }
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    let s = String::from_utf16_lossy(&buf[..end]).trim().to_string();
    (!s.is_empty()).then_some(s)
}
