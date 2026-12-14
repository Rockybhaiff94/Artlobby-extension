//! Versioned extension API, manifest schema, permissions, declarative native UI, and JSON-RPC
//! wire types shared by FilmCraft and third-party extensions.
//!
//! This crate sits at layer L0 with zero UI or OS dependencies and compiles for `wasm32`.

#![cfg_attr(not(test), deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable))]

pub mod manifest;
pub mod permissions;
pub mod protocol;
pub mod ui;
pub mod version;

pub use manifest::{
    ApiRange, CommandContribution, DeveloperInfo, ExtensionCategory, ExtensionManifest,
    ManifestError, PanelContribution, SettingDef, SettingKind,
};
pub use permissions::{Permission, PermissionDenied, PermissionRisk, PermissionSet};
pub use protocol::{
    AudioClipSpan, AudioSelectionKind, CaptionCueDto, CaptionCueInput, CaptionStyleDto,
    CaptionTrackDto, ClipSummary, ExecuteCommandParams, ExportCaptionsParams, ExportCaptionsResult,
    ExtractAudioParams, ExtractAudioResult, HostEvent, InitializeParams, InitializeResult,
    InsertCaptionsParams, InsertCaptionsResult, InvokeCommandParams, MediaItemSummary,
    NotifyParams, PanelEventParams, RenderPanelParams, RpcEnvelope, RpcError, RpcNotification,
    RpcRequest, RpcResponse, SequenceSummary, TimelineInfo,
};
pub use ui::{CueItemAction, CueReviewItem, SelectOption, StatusTone, TabItem, UiEvent, UiNode, UiTree};
pub use version::{CompatibilityError, EXTENSION_API_VERSION, MANIFEST_SCHEMA_VERSION, check_compatibility};
