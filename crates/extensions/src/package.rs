//! `.fcex` extension package creation, inspection, checksum verification, and safe extraction.

use std::collections::BTreeMap;
use std::path::Path;

use filmcraft_extension_api::ExtensionManifest;
use serde::{Deserialize, Serialize};

use crate::error::{ExtensionError, Result};

/// Maximum files allowed inside a `.fcex` archive.
pub const MAX_PACKAGE_ENTRIES: usize = 1024;
/// Maximum uncompressed bytes allowed inside a `.fcex` archive (512 MiB).
pub const MAX_PACKAGE_UNCOMPRESSED_BYTES: u64 = 512 * 1024 * 1024;
/// Maximum single manifest file size (1 MiB).
pub const MAX_MANIFEST_BYTES: u64 = 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PackageChecksums {
    pub algorithm: String,
    pub files: BTreeMap<String, String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PackageReport {
    pub id: String,
    pub version: String,
    pub file_count: usize,
    pub total_bytes: u64,
    pub package_sha256: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InspectedPackage {
    pub manifest: ExtensionManifest,
    pub checksums_verified: bool,
    pub file_count: usize,
    pub total_bytes: u64,
    pub package_sha256: String,
}

/// Loads and validates `manifest.json` or `extension.toml` from an extension directory.
pub fn load_manifest_from_dir(dir: &Path) -> Result<ExtensionManifest> {
    let json_path = dir.join("manifest.json");
    let toml_path = dir.join("extension.toml");
    let manifest = if json_path.is_file() {
        let raw = std::fs::read_to_string(&json_path)?;
        ExtensionManifest::from_json_str(&raw)?
    } else if toml_path.is_file() {
        let raw = std::fs::read_to_string(&toml_path)?;
        ExtensionManifest::from_toml_str(&raw)?
    } else {
        return Err(ExtensionError::Package(format!("missing `manifest.json` or `extension.toml` in {}", dir.display())));
    };
    manifest.validate()?;
    Ok(manifest)
}

#[cfg(not(target_arch = "wasm32"))]
mod native {
    use std::collections::BTreeMap;
    use std::fs::File;
    use std::io::{Read, Write};
    use std::path::{Path, PathBuf};

    use filmcraft_extension_api::{ExtensionManifest, manifest::is_safe_relative_path};
    use sha2::{Digest, Sha256};
    use zip::write::SimpleFileOptions;
    use zip::{CompressionMethod, ZipArchive, ZipWriter};

    use super::{
        InspectedPackage, MAX_MANIFEST_BYTES, MAX_PACKAGE_ENTRIES, MAX_PACKAGE_UNCOMPRESSED_BYTES,
        PackageChecksums, PackageReport, load_manifest_from_dir,
    };
    use crate::error::{ExtensionError, Result};

    fn sha256_hex(bytes: &[u8]) -> String {
        let digest = Sha256::digest(bytes);
        let mut out = String::with_capacity(digest.len() * 2);
        for b in digest {
            out.push_str(&format!("{b:02x}"));
        }
        out
    }

    fn collect_files(root: &Path, cur: &Path, out: &mut Vec<(String, PathBuf)>) -> Result<()> {
        for entry in std::fs::read_dir(cur)? {
            let entry = entry?;
            let path = entry.path();
            let meta = std::fs::symlink_metadata(&path)?;
            if meta.file_type().is_symlink() {
                return Err(ExtensionError::Security(format!("symlinks are not permitted inside extension packages: {}", path.display())));
            }
            let rel = path
                .strip_prefix(root)
                .map_err(|e| ExtensionError::Package(e.to_string()))?
                .to_string_lossy()
                .replace('\\', "/");
            if meta.is_dir() {
                if rel == "target" || rel.starts_with("target/") || rel.starts_with('.') {
                    continue;
                }
                collect_files(root, &path, out)?;
            } else if meta.is_file() {
                if rel == "checksums.json" || rel.ends_with(".fcex") {
                    continue;
                }
                if !is_safe_relative_path(&rel) {
                    return Err(ExtensionError::Security(format!("unsafe package entry `{rel}`")));
                }
                out.push((rel, path));
            }
        }
        Ok(())
    }

    pub fn pack_extension(source_dir: &Path, output_fcex: &Path) -> Result<PackageReport> {
        let manifest = load_manifest_from_dir(source_dir)?;
        for (target, ep) in &manifest.entrypoints {
            let full = source_dir.join(ep);
            if !full.is_file() {
                return Err(ExtensionError::Package(format!("missing entrypoint `{ep}` for target `{target}`")));
            }
        }
        if let Some(icon) = &manifest.icon
            && !icon.starts_with("icon:")
            && !source_dir.join(icon).is_file()
        {
            return Err(ExtensionError::Package(format!("missing icon file `{icon}`")));
        }

        let mut files = Vec::new();
        collect_files(source_dir, source_dir, &mut files)?;
        files.sort_by(|a, b| a.0.cmp(&b.0));
        if files.len() > MAX_PACKAGE_ENTRIES {
            return Err(ExtensionError::Package(format!("package exceeds {MAX_PACKAGE_ENTRIES} files")));
        }

        let mut checksums = BTreeMap::new();
        let mut total_bytes: u64 = 0;
        let mut buffered: Vec<(String, Vec<u8>)> = Vec::with_capacity(files.len() + 2);

        // Always normalize to canonical manifest.json inside .fcex.
        let manifest_bytes = serde_json::to_vec_pretty(&manifest)?;
        checksums.insert("manifest.json".to_string(), sha256_hex(&manifest_bytes));
        total_bytes = total_bytes.saturating_add(manifest_bytes.len() as u64);
        buffered.push(("manifest.json".to_string(), manifest_bytes));

        for (rel, path) in files {
            if rel == "manifest.json" || rel == "extension.toml" {
                continue;
            }
            let data = std::fs::read(&path)?;
            total_bytes = total_bytes.saturating_add(data.len() as u64);
            if total_bytes > MAX_PACKAGE_UNCOMPRESSED_BYTES {
                return Err(ExtensionError::Package("package exceeds maximum uncompressed size".into()));
            }
            checksums.insert(rel.clone(), sha256_hex(&data));
            buffered.push((rel, data));
        }

        let checksum_bytes = serde_json::to_vec_pretty(&PackageChecksums { algorithm: "sha256".into(), files: checksums })?;
        buffered.push(("checksums.json".into(), checksum_bytes));

        if let Some(parent) = output_fcex.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut zip_buf = std::io::Cursor::new(Vec::new());
        {
            let mut writer = ZipWriter::new(&mut zip_buf);
            let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
            for (rel, data) in &buffered {
                writer.start_file(rel, opts).map_err(|e| ExtensionError::Package(e.to_string()))?;
                writer.write_all(data)?;
            }
            writer.finish().map_err(|e| ExtensionError::Package(e.to_string()))?;
        }
        let archive_bytes = zip_buf.into_inner();
        let package_sha256 = sha256_hex(&archive_bytes);
        filmcraft_format::atomic_write(output_fcex, &archive_bytes)?;

        Ok(PackageReport {
            id: manifest.id,
            version: manifest.version,
            file_count: buffered.len(),
            total_bytes,
            package_sha256,
        })
    }

    fn read_zip_entry_bounded(file: &mut zip::read::ZipFile<'_, File>, max_bytes: u64) -> Result<Vec<u8>> {
        let mut out = Vec::new();
        let entry_name = file.name().map(|n| n.into_owned()).unwrap_or_else(|_| "<entry>".into());
        let mut limited = file.take(max_bytes.saturating_add(1));
        limited.read_to_end(&mut out)?;
        if out.len() as u64 > max_bytes {
            return Err(ExtensionError::Package(format!("zip entry `{entry_name}` exceeds {max_bytes} byte limit")));
        }
        Ok(out)
    }

    pub fn inspect_package(fcex_path: &Path) -> Result<InspectedPackage> {
        let raw_pkg = std::fs::read(fcex_path)?;
        let package_sha256 = sha256_hex(&raw_pkg);
        let file = File::open(fcex_path)?;
        let mut archive = ZipArchive::new(file).map_err(|e| ExtensionError::Package(e.to_string()))?;
        if archive.len() > MAX_PACKAGE_ENTRIES {
            return Err(ExtensionError::Package(format!("archive exceeds {MAX_PACKAGE_ENTRIES} entries")));
        }

        let manifest: ExtensionManifest = {
            let mut mf = archive
                .by_name("manifest.json")
                .map_err(|_| ExtensionError::Package("missing `manifest.json` in package".into()))?;
            let bytes = read_zip_entry_bounded(&mut mf, MAX_MANIFEST_BYTES)?;
            let parsed: ExtensionManifest = serde_json::from_slice(&bytes)?;
            parsed.validate()?;
            parsed
        };

        let checksums: Option<PackageChecksums> = match archive.by_name("checksums.json") {
            Ok(mut cf) => {
                let bytes = read_zip_entry_bounded(&mut cf, MAX_MANIFEST_BYTES)?;
                Some(serde_json::from_slice(&bytes)?)
            }
            Err(_) => None,
        };

        let mut total_bytes: u64 = 0;
        let mut file_count: usize = 0;
        for i in 0..archive.len() {
            let mut entry = archive.by_index(i).map_err(|e| ExtensionError::Package(e.to_string()))?;
            let name = entry.name().map(|n| n.to_string()).map_err(|e| ExtensionError::Package(e.to_string()))?;
            if entry.is_dir() {
                continue;
            }
            if !is_safe_relative_path(&name) {
                return Err(ExtensionError::Security(format!("zip-slip entry `{name}` rejected")));
            }
            let remaining = MAX_PACKAGE_UNCOMPRESSED_BYTES.saturating_sub(total_bytes);
            let bytes = read_zip_entry_bounded(&mut entry, remaining)?;
            total_bytes = total_bytes.saturating_add(bytes.len() as u64);
            file_count += 1;
            if let Some(cs) = &checksums
                && name != "checksums.json"
            {
                let expected = cs
                    .files
                    .get(&name)
                    .ok_or_else(|| ExtensionError::Security(format!("package entry `{name}` missing from checksums.json")))?;
                let actual = sha256_hex(&bytes);
                if &actual != expected {
                    return Err(ExtensionError::Security(format!("checksum mismatch for `{name}`")));
                }
            }
        }

        Ok(InspectedPackage { manifest, checksums_verified: checksums.is_some(), file_count, total_bytes, package_sha256 })
    }

    pub fn extract_package(fcex_path: &Path, dest_dir: &Path) -> Result<ExtensionManifest> {
        let inspected = inspect_package(fcex_path)?;
        if dest_dir.exists() {
            std::fs::remove_dir_all(dest_dir)?;
        }
        std::fs::create_dir_all(dest_dir)?;

        let file = File::open(fcex_path)?;
        let mut archive = ZipArchive::new(file).map_err(|e| ExtensionError::Package(e.to_string()))?;
        for i in 0..archive.len() {
            let mut entry = archive.by_index(i).map_err(|e| ExtensionError::Package(e.to_string()))?;
            let name = entry.name().map(|n| n.to_string()).map_err(|e| ExtensionError::Package(e.to_string()))?;
            if entry.is_dir() || !is_safe_relative_path(&name) {
                continue;
            }
            let target = crate::policy::confine_path(dest_dir, &name)?;
            if let Some(parent) = target.parent() {
                std::fs::create_dir_all(parent)?;
            }
            let bytes = read_zip_entry_bounded(&mut entry, MAX_PACKAGE_UNCOMPRESSED_BYTES)?;
            std::fs::write(&target, &bytes)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                if inspected.manifest.entrypoints.values().any(|ep| ep == &name) {
                    let _ = std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o755));
                }
            }
        }
        Ok(inspected.manifest)
    }

    pub fn sha256_bytes(bytes: &[u8]) -> String {
        sha256_hex(bytes)
    }

    pub fn list_package_entries(fcex_path: &Path) -> Result<Vec<(String, u64)>> {
        let file = File::open(fcex_path)?;
        let mut archive = ZipArchive::new(file).map_err(|e| ExtensionError::Package(e.to_string()))?;
        let mut out = Vec::with_capacity(archive.len());
        for i in 0..archive.len() {
            let entry = archive.by_index(i).map_err(|e| ExtensionError::Package(e.to_string()))?;
            if entry.is_dir() {
                continue;
            }
            let name = entry.name().map(|n| n.to_string()).map_err(|e| ExtensionError::Package(e.to_string()))?;
            out.push((name, entry.size()));
        }
        Ok(out)
    }

    pub fn read_package_entry(fcex_path: &Path, rel_path: &str, max_bytes: u64) -> Result<Vec<u8>> {
        if !is_safe_relative_path(rel_path) {
            return Err(ExtensionError::Security(format!("unsafe package entry `{rel_path}`")));
        }
        let file = File::open(fcex_path)?;
        let mut archive = ZipArchive::new(file).map_err(|e| ExtensionError::Package(e.to_string()))?;
        let mut entry = archive
            .by_name(rel_path)
            .map_err(|_| ExtensionError::Package(format!("entry `{rel_path}` not found in package")))?;
        read_zip_entry_bounded(&mut entry, max_bytes)
    }

    pub fn file_sha256(path: &Path) -> Result<String> {
        let bytes = std::fs::read(path)?;
        Ok(sha256_hex(&bytes))
    }
}

#[cfg(target_arch = "wasm32")]
mod native {
    use std::path::Path;

    use filmcraft_extension_api::ExtensionManifest;

    use super::{InspectedPackage, PackageReport};
    use crate::error::{ExtensionError, Result};

    pub fn sha256_bytes(_: &[u8]) -> String {
        String::new()
    }

    pub fn list_package_entries(_: &Path) -> Result<Vec<(String, u64)>> {
        Err(ExtensionError::Package("extension package inspection is not supported on wasm32".into()))
    }

    pub fn read_package_entry(_: &Path, _: &str, _: u64) -> Result<Vec<u8>> {
        Err(ExtensionError::Package("extension package reading is not supported on wasm32".into()))
    }

    pub fn pack_extension(_: &Path, _: &Path) -> Result<PackageReport> {
        Err(ExtensionError::Package("extension packaging is not supported on wasm32".into()))
    }

    pub fn inspect_package(_: &Path) -> Result<InspectedPackage> {
        Err(ExtensionError::Package("extension package inspection is not supported on wasm32".into()))
    }

    pub fn extract_package(_: &Path, _: &Path) -> Result<ExtensionManifest> {
        Err(ExtensionError::Package("extension extraction is not supported on wasm32".into()))
    }

    pub fn file_sha256(_: &Path) -> Result<String> {
        Err(ExtensionError::Package("sha256 is not supported on wasm32".into()))
    }
}

pub use native::{
    extract_package, file_sha256, inspect_package, list_package_entries, pack_extension,
    read_package_entry, sha256_bytes,
};

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use std::collections::BTreeMap;

    use filmcraft_extension_api::{ApiRange, DeveloperInfo, ExtensionCategory, Permission};

    use super::*;

    #[test]
    fn pack_inspect_and_extract_round_trip() {
        let src = tempfile::tempdir().unwrap();
        let pkg_dir = tempfile::tempdir().unwrap();
        let out_dir = tempfile::tempdir().unwrap();

        std::fs::create_dir_all(src.path().join("bin")).unwrap();
        std::fs::write(src.path().join("bin/hello.exe"), b"dummy-binary").unwrap();

        let manifest = ExtensionManifest {
            schema_version: 1,
            id: "org.example.roundtrip".into(),
            name: "Roundtrip".into(),
            version: "1.2.3".into(),
            description: "Roundtrip test".into(),
            developer: DeveloperInfo { name: "Test".into(), url: None, email: None, verified: false },
            categories: vec![ExtensionCategory::Utility],
            api_version: ApiRange::default(),
            icon: None,
            screenshots: vec![],
            entrypoints: BTreeMap::from([("default".into(), "bin/hello.exe".into())]),
            args: vec![],
            permissions: vec![Permission::TimelineRead],
            panels: vec![],
            commands: vec![],
            settings: vec![],
            features: vec![],
            license: "MIT".into(),
            homepage: None,
            repository: None,
        };
        std::fs::write(src.path().join("manifest.json"), serde_json::to_vec_pretty(&manifest).unwrap()).unwrap();

        let fcex = pkg_dir.path().join("roundtrip.fcex");
        let report = pack_extension(src.path(), &fcex).unwrap();
        assert_eq!(report.id, "org.example.roundtrip");

        let inspected = inspect_package(&fcex).unwrap();
        assert!(inspected.checksums_verified);
        assert_eq!(inspected.manifest.version, "1.2.3");

        let extracted = extract_package(&fcex, &out_dir.path().join("ext")).unwrap();
        assert_eq!(extracted.id, "org.example.roundtrip");
        assert_eq!(std::fs::read(out_dir.path().join("ext/bin/hello.exe")).unwrap(), b"dummy-binary");
    }
}
