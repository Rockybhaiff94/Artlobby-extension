//! Capability-based extension permissions and host enforcement.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Risk classification displayed to users before granting an extension permission.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PermissionRisk {
    Low,
    Medium,
    High,
}

impl PermissionRisk {
    pub fn label(self) -> &'static str {
        match self {
            Self::Low => "Low",
            Self::Medium => "Medium",
            Self::High => "High",
        }
    }
}

/// Capabilities an extension can request in its manifest.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Permission {
    /// Read sequence metadata, tracks, clips, selection, and in/out points.
    TimelineRead,
    /// Read project media items and technical audio/video stream metadata.
    MediaMetadataRead,
    /// Decode or mix PCM audio from selected clips, sequences, or timeline ranges.
    AudioExtract,
    /// Read existing caption tracks and cues.
    CaptionsRead,
    /// Create caption tracks and insert, modify, or style captions (via undoable commands).
    CaptionsWrite,
    /// Receive project, sequence, selection, and playhead change notifications.
    EventsSubscribe,
    /// Execute allowlisted non-destructive FilmCraft commands.
    CommandsExecute,
    /// Export supported caption files (SRT, WebVTT, etc.) via FilmCraft's caption writer.
    ExportRead,
    /// Register custom panels rendered natively inside FilmCraft.
    UiPanel,
    /// Persist and read extension-specific settings in its scoped data folder.
    SettingsReadWrite,
    /// Show status notifications and progress bars in FilmCraft.
    Notifications,
    /// Perform HTTPS requests only to the listed hostnames (e.g. model downloads).
    NetworkAccess { hosts: Vec<String> },
    /// Spawn approved local helper executables (e.g. `whisper-cli`, `nvidia-smi`).
    ProcessSpawn { binaries: Vec<String> },
    /// Read/write files inside the extension's sandboxed data directory or user-picked paths.
    FilesystemScoped,
}

impl Permission {
    /// Stable identifier for serialization/UI keys.
    pub fn key(&self) -> &'static str {
        match self {
            Self::TimelineRead => "timelineRead",
            Self::MediaMetadataRead => "mediaMetadataRead",
            Self::AudioExtract => "audioExtract",
            Self::CaptionsRead => "captionsRead",
            Self::CaptionsWrite => "captionsWrite",
            Self::EventsSubscribe => "eventsSubscribe",
            Self::CommandsExecute => "commandsExecute",
            Self::ExportRead => "exportRead",
            Self::UiPanel => "uiPanel",
            Self::SettingsReadWrite => "settingsReadWrite",
            Self::Notifications => "notifications",
            Self::NetworkAccess { .. } => "networkAccess",
            Self::ProcessSpawn { .. } => "processSpawn",
            Self::FilesystemScoped => "filesystemScoped",
        }
    }

    pub fn title(&self) -> &'static str {
        match self {
            Self::TimelineRead => "Read Timeline & Sequences",
            Self::MediaMetadataRead => "Read Media Metadata",
            Self::AudioExtract => "Extract Audio from Clips & Sequences",
            Self::CaptionsRead => "Read Caption Tracks",
            Self::CaptionsWrite => "Create & Edit Caption Tracks",
            Self::EventsSubscribe => "Subscribe to Project Events",
            Self::CommandsExecute => "Run Approved Editing Commands",
            Self::ExportRead => "Export Caption Formats",
            Self::UiPanel => "Display Custom Panel UI",
            Self::SettingsReadWrite => "Store Extension Settings",
            Self::Notifications => "Show Notifications & Progress",
            Self::NetworkAccess { .. } => "Network Access (Allowlisted Hosts)",
            Self::ProcessSpawn { .. } => "Run Local Helper Binaries",
            Self::FilesystemScoped => "Scoped Extension Storage",
        }
    }

    pub fn description(&self) -> String {
        match self {
            Self::TimelineRead => "Read active sequence frame rate, duration, tracks, clips, selection, and In/Out points.".into(),
            Self::MediaMetadataRead => "Read project item names, paths, durations, and audio stream info.".into(),
            Self::AudioExtract => "Access decoded audio samples from selected clips or sequence ranges.".into(),
            Self::CaptionsRead => "Read existing caption tracks, cues, and styles.".into(),
            Self::CaptionsWrite => "Add caption tracks and insert or edit captions using FilmCraft's undoable edits.".into(),
            Self::EventsSubscribe => "Listen for sequence switches, selection updates, and playhead changes.".into(),
            Self::CommandsExecute => "Invoke safe, allowlisted FilmCraft editing commands.".into(),
            Self::ExportRead => "Write SRT, WebVTT, and other FilmCraft-supported caption exports.".into(),
            Self::UiPanel => "Render native panels inside FilmCraft's workspace.".into(),
            Self::SettingsReadWrite => "Save and load this extension's own configuration.".into(),
            Self::Notifications => "Post toast messages, warnings, and progress updates.".into(),
            Self::NetworkAccess { hosts } => format!("Connect only to: {}", if hosts.is_empty() { "(none)".into() } else { hosts.join(", ") }),
            Self::ProcessSpawn { binaries } => format!("Launch local tools: {}", if binaries.is_empty() { "(none)".into() } else { binaries.join(", ") }),
            Self::FilesystemScoped => "Read and write files only inside this extension's isolated data folder and explicit user file picks.".into(),
        }
    }

    pub fn risk(&self) -> PermissionRisk {
        match self {
            Self::TimelineRead
            | Self::MediaMetadataRead
            | Self::CaptionsRead
            | Self::EventsSubscribe
            | Self::UiPanel
            | Self::SettingsReadWrite
            | Self::Notifications => PermissionRisk::Low,
            Self::AudioExtract | Self::CaptionsWrite | Self::ExportRead | Self::FilesystemScoped => PermissionRisk::Medium,
            Self::CommandsExecute | Self::NetworkAccess { .. } | Self::ProcessSpawn { .. } => PermissionRisk::High,
        }
    }

    /// Whether `self` (as a granted permission) satisfies `required`.
    pub fn grants(&self, required: &Permission) -> bool {
        match (self, required) {
            (Self::NetworkAccess { hosts: granted }, Self::NetworkAccess { hosts: needed }) => {
                needed.iter().all(|h| granted.iter().any(|g| host_matches(g, h)))
            }
            (Self::ProcessSpawn { binaries: granted }, Self::ProcessSpawn { binaries: needed }) => {
                needed.iter().all(|b| granted.iter().any(|g| g.eq_ignore_ascii_case(b)))
            }
            _ => std::mem::discriminant(self) == std::mem::discriminant(required),
        }
    }
}

/// Matches a declared allowlist entry (exact host or `*.domain`) against a requested host.
pub fn host_matches(pattern: &str, host: &str) -> bool {
    let p = pattern.trim().to_ascii_lowercase();
    let h = host.trim().to_ascii_lowercase();
    if p.is_empty() || h.is_empty() {
        return false;
    }
    if let Some(suffix) = p.strip_prefix("*.") {
        h == suffix || h.ends_with(&format!(".{suffix}"))
    } else {
        p == h
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("permission denied: extension lacks `{permission}` ({detail})")]
pub struct PermissionDenied {
    pub permission: &'static str,
    pub detail: String,
}

/// Set of permissions currently granted by the user to an extension.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PermissionSet {
    pub granted: Vec<Permission>,
}

impl PermissionSet {
    pub fn new(granted: Vec<Permission>) -> Self {
        Self { granted }
    }

    /// Returns `Ok(())` if `required` is covered by the granted permissions.
    pub fn require(&self, required: &Permission) -> Result<(), PermissionDenied> {
        if self.granted.iter().any(|g| g.grants(required)) {
            Ok(())
        } else {
            Err(PermissionDenied { permission: required.key(), detail: required.description() })
        }
    }

    /// Returns whether a simple capability key is granted.
    pub fn has_key(&self, key: &str) -> bool {
        self.granted.iter().any(|p| p.key() == key)
    }

    /// Granted keys as a deduplicated set.
    pub fn keys(&self) -> BTreeSet<&'static str> {
        self.granted.iter().map(Permission::key).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn network_and_process_permissions_enforce_allowlists() {
        let granted = PermissionSet::new(vec![
            Permission::TimelineRead,
            Permission::NetworkAccess { hosts: vec!["huggingface.co".into(), "*.github.com".into()] },
            Permission::ProcessSpawn { binaries: vec!["whisper-cli".into()] },
        ]);
        assert!(granted.require(&Permission::TimelineRead).is_ok());
        assert!(granted.require(&Permission::CaptionsWrite).is_err());
        assert!(granted.require(&Permission::NetworkAccess { hosts: vec!["huggingface.co".into()] }).is_ok());
        assert!(granted.require(&Permission::NetworkAccess { hosts: vec!["api.github.com".into()] }).is_ok());
        assert!(granted.require(&Permission::NetworkAccess { hosts: vec!["evil.example".into()] }).is_err());
        assert!(granted.require(&Permission::ProcessSpawn { binaries: vec!["whisper-cli".into()] }).is_ok());
        assert!(granted.require(&Permission::ProcessSpawn { binaries: vec!["powershell".into()] }).is_err());
    }
}
