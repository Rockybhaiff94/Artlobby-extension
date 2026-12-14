//! Embedded extension system payload manifest, SHA-256 verification, and extraction helpers.

use std::io::{Cursor, Read};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use zip::ZipArchive;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PayloadEntry {
    pub rel_path: String,
    pub sha256: String,
    pub bytes: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PayloadManifest {
    pub extensions_system_version: String,
    pub min_filmcraft_version: String,
    pub entries: Vec<PayloadEntry>,
}

pub struct PayloadBundle {
    pub manifest: PayloadManifest,
    zip_bytes: Vec<u8>,
}

const EMBEDDED_MANIFEST_JSON: &str = include_str!(concat!(env!("OUT_DIR"), "/payload-manifest.json"));
const EMBEDDED_PAYLOAD_ZIP: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/payload.zip"));

impl PayloadBundle {
    pub fn embedded() -> Result<Self, String> {
        let manifest: PayloadManifest = serde_json::from_str(EMBEDDED_MANIFEST_JSON)
            .map_err(|e| format!("corrupt embedded payload manifest: {e}"))?;
        Ok(Self {
            manifest,
            zip_bytes: EMBEDDED_PAYLOAD_ZIP.to_vec(),
        })
    }

    #[cfg(test)]
    pub fn from_zip_and_manifest(manifest: PayloadManifest, zip_bytes: Vec<u8>) -> Self {
        Self { manifest, zip_bytes }
    }

    pub fn read_verified_entry(&self, entry: &PayloadEntry) -> Result<Vec<u8>, String> {
        let mut archive = ZipArchive::new(Cursor::new(&self.zip_bytes))
            .map_err(|e| format!("failed to open installer payload zip: {e}"))?;
        let mut zf = archive
            .by_name(&entry.rel_path)
            .map_err(|e| format!("payload entry `{}` missing: {e}", entry.rel_path))?;
        let mut out = Vec::with_capacity(entry.bytes as usize);
        zf.read_to_end(&mut out)
            .map_err(|e| format!("failed reading `{}` from payload: {e}", entry.rel_path))?;
        let actual = sha256_hex(&out);
        if actual != entry.sha256 {
            return Err(format!(
                "payload integrity check failed for `{}` (expected {}, got {actual})",
                entry.rel_path, entry.sha256
            ));
        }
        Ok(out)
    }
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(64);
    for b in Sha256::digest(bytes) {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

pub fn file_sha256(path: &std::path::Path) -> Result<String, String> {
    let bytes = std::fs::read(path).map_err(|e| format!("read `{}`: {e}", path.display()))?;
    Ok(sha256_hex(&bytes))
}
