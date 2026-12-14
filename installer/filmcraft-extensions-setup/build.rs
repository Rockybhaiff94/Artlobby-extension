use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};

use serde::Serialize;
use sha2::{Digest, Sha256};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct PayloadEntry {
    rel_path: String,
    sha256: String,
    bytes: u64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct PayloadManifest {
    extensions_system_version: String,
    min_filmcraft_version: String,
    entries: Vec<PayloadEntry>,
}

fn sha256_hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(64);
    for b in Sha256::digest(bytes) {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

fn collect_payload(root: &Path, cur: &Path, out: &mut Vec<(String, PathBuf)>) {
    let Ok(rd) = std::fs::read_dir(cur) else {
        return;
    };
    for entry in rd.flatten() {
        let p = entry.path();
        if p.is_dir() {
            collect_payload(root, &p, out);
        } else if p.is_file()
            && let Ok(rel) = p.strip_prefix(root)
        {
            out.push((rel.to_string_lossy().replace('\\', "/"), p));
        }
    }
}

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=FILMCRAFT_INSTALLER_PAYLOAD_DIR");
    println!("cargo:rerun-if-env-changed=FILMCRAFT_EXTENSIONS_SYSTEM_VERSION");
    println!("cargo:rerun-if-changed=../../assets/app-icon/filmcraft.ico");

    let out_dir = PathBuf::from(std::env::var_os("OUT_DIR").expect("OUT_DIR"));
    let manifest_dir = PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let payload_dir = std::env::var_os("FILMCRAFT_INSTALLER_PAYLOAD_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| manifest_dir.join("../../dist/installer-payload"));

    if payload_dir.is_dir() {
        println!("cargo:rerun-if-changed={}", payload_dir.display());
    }

    let mut files = Vec::new();
    if payload_dir.is_dir() {
        collect_payload(&payload_dir, &payload_dir, &mut files);
    }
    files.sort_by(|a, b| a.0.cmp(&b.0));

    let zip_path = out_dir.join("payload.zip");
    let manifest_path = out_dir.join("payload-manifest.json");
    let file = File::create(&zip_path).expect("create payload.zip");
    let mut writer = ZipWriter::new(file);
    let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);

    let mut entries = Vec::with_capacity(files.len());
    for (rel, abs) in &files {
        println!("cargo:rerun-if-changed={}", abs.display());
        let data = std::fs::read(abs).expect("read payload file");
        let sha256 = sha256_hex(&data);
        entries.push(PayloadEntry {
            rel_path: rel.clone(),
            sha256,
            bytes: data.len() as u64,
        });
        writer.start_file(rel, opts).expect("start zip entry");
        writer.write_all(&data).expect("write zip entry");
    }
    writer.finish().expect("finish payload zip");

    let sys_ver = std::env::var("FILMCRAFT_EXTENSIONS_SYSTEM_VERSION")
        .unwrap_or_else(|_| "0.21.1-ext.2".to_string());
    let manifest = PayloadManifest {
        extensions_system_version: sys_ver,
        min_filmcraft_version: "0.21.0".to_string(),
        entries,
    };
    let manifest_bytes = serde_json::to_vec_pretty(&manifest).expect("serialize payload manifest");
    std::fs::write(&manifest_path, manifest_bytes).expect("write payload manifest");

    #[cfg(windows)]
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let icon = manifest_dir.join("../../assets/app-icon/filmcraft.ico");
        let mut res = winresource::WindowsResource::new();
        if icon.is_file() {
            res.set_icon(&icon.to_string_lossy());
        }
        res.set("ProductName", "FilmCraft Extensions Setup")
            .set("FileDescription", "Standalone installer for FilmCraft Extensions System")
            .set("OriginalFilename", "FilmCraft-Extensions-Setup.exe")
            .set("InternalName", "filmcraft-extensions-setup");
        if let Err(e) = res.compile() {
            println!("cargo:warning=installer resources skipped: {e}");
        }
    }
}
