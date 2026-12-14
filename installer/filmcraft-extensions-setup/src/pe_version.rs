//! Safe PE version reader (extracts `VS_FIXEDFILEINFO` from Windows executables without unsafe FFI).

use std::path::Path;
use std::process::Command;

/// Reads `"major.minor.patch"` from `VS_FIXEDFILEINFO` inside a Windows PE binary, falling back to
/// CLI `--version` if resource metadata is absent (for lightweight test stubs).
pub fn read_filmcraft_version(install_dir: &Path, filmcraft_exe: &Path) -> Option<String> {
    if let Ok(bytes) = std::fs::read(filmcraft_exe)
        && let Some(ver) = parse_pe_file_version(&bytes)
    {
        return Some(ver);
    }
    let cli = install_dir.join("filmcraft-cli.exe");
    if cli.is_file()
        && let Ok(out) = Command::new(&cli).arg("--version").output()
        && out.status.success()
    {
        let stdout = String::from_utf8_lossy(&out.stdout);
        for tok in stdout.split_whitespace() {
            let trimmed = tok.trim_start_matches('v');
            if trimmed.split('.').count() >= 2 && trimmed.chars().next().is_some_and(|c| c.is_ascii_digit()) {
                return Some(trimmed.to_string());
            }
        }
    }
    let marker = install_dir.join("filmcraft-version.txt");
    if let Ok(text) = std::fs::read_to_string(marker) {
        let t = text.trim();
        if !t.is_empty() {
            return Some(t.to_string());
        }
    }
    None
}

pub fn parse_pe_file_version(bytes: &[u8]) -> Option<String> {
    if bytes.len() < 0x40 || &bytes[0..2] != b"MZ" {
        return None;
    }
    let pe_off = u32::from_le_bytes(bytes.get(0x3C..0x40)?.try_into().ok()?) as usize;
    if bytes.get(pe_off..pe_off + 4)? != b"PE\0\0" {
        return None;
    }
    // Search for UTF-16LE "VS_VERSION_INFO\0" followed closely by VS_FIXEDFILEINFO magic 0xFEEF04BD.
    const NEEDLE: &[u8] = b"V\0S\0_\0V\0E\0R\0S\0I\0O\0N\0_\0I\0N\0F\0O\0\0\0";
    let pos = bytes.windows(NEEDLE.len()).position(|w| w == NEEDLE)?;
    let window = bytes.get(pos + NEEDLE.len()..pos + NEEDLE.len() + 64)?;
    let sig_pos = window.windows(4).position(|w| w == [0xBD, 0x04, 0xEF, 0xFE])?;
    let info = window.get(sig_pos..sig_pos + 20)?;
    let file_ver_ms = u32::from_le_bytes(info.get(8..12)?.try_into().ok()?);
    let file_ver_ls = u32::from_le_bytes(info.get(12..16)?.try_into().ok()?);
    let major = file_ver_ms >> 16;
    let minor = file_ver_ms & 0xFFFF;
    let patch = file_ver_ls >> 16;
    Some(format!("{major}.{minor}.{patch}"))
}

#[cfg(test)]
mod tests {
    use super::parse_pe_file_version;

    #[test]
    fn parses_synthetic_pe_fixed_file_info() {
        let mut blob = vec![0u8; 256];
        blob[0..2].copy_from_slice(b"MZ");
        blob[0x3C..0x40].copy_from_slice(&(0x40u32).to_le_bytes());
        blob[0x40..0x44].copy_from_slice(b"PE\0\0");
        let needle = b"V\0S\0_\0V\0E\0R\0S\0I\0O\0N\0_\0I\0N\0F\0O\0\0\0";
        blob[0x60..0x60 + needle.len()].copy_from_slice(needle);
        let ffi_start = 0x60 + needle.len() + 2;
        blob[ffi_start..ffi_start + 4].copy_from_slice(&0xFEEF04BDu32.to_le_bytes());
        let ms = 21u32;
        let ls = 1u32 << 16;
        blob[ffi_start + 8..ffi_start + 12].copy_from_slice(&ms.to_le_bytes());
        blob[ffi_start + 12..ffi_start + 16].copy_from_slice(&ls.to_le_bytes());

        assert_eq!(parse_pe_file_version(&blob).as_deref(), Some("0.21.1"));
    }
}
