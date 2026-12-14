//! JSON-RPC 2.0 wire protocol and strongly typed host/extension method payloads.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::permissions::Permission;

/// JSON-RPC 2.0 request.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RpcRequest {
    pub jsonrpc: String,
    pub id: u64,
    pub method: String,
    #[serde(default)]
    pub params: Value,
}

impl RpcRequest {
    pub fn new(id: u64, method: impl Into<String>, params: Value) -> Self {
        Self { jsonrpc: "2.0".into(), id, method: method.into(), params }
    }
}

/// JSON-RPC 2.0 notification (no id, no reply expected).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RpcNotification {
    pub jsonrpc: String,
    pub method: String,
    #[serde(default)]
    pub params: Value,
}

impl RpcNotification {
    pub fn new(method: impl Into<String>, params: Value) -> Self {
        Self { jsonrpc: "2.0".into(), method: method.into(), params }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RpcError {
    pub code: i64,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
}

/// JSON-RPC 2.0 response.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RpcResponse {
    pub jsonrpc: String,
    pub id: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<RpcError>,
}

impl RpcResponse {
    pub fn ok(id: u64, result: Value) -> Self {
        Self { jsonrpc: "2.0".into(), id, result: Some(result), error: None }
    }

    pub fn err(id: u64, code: i64, message: impl Into<String>) -> Self {
        Self { jsonrpc: "2.0".into(), id, result: None, error: Some(RpcError { code, message: message.into(), data: None }) }
    }
}

/// Multiplexed JSON-RPC line envelope (both host and extension can issue requests and replies).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum RpcEnvelope {
    Request(RpcRequest),
    Response(RpcResponse),
    Notification(RpcNotification),
}

// ---------------------------------------------------------------------------------------------
// Handshake & lifecycle
// ---------------------------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InitializeParams {
    pub host_version: String,
    pub api_version: String,
    pub extension_id: String,
    pub data_dir: String,
    pub work_dir: String,
    pub granted_permissions: Vec<Permission>,
    pub settings: Value,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InitializeResult {
    pub api_version: String,
    pub ready: bool,
}

// ---------------------------------------------------------------------------------------------
// Timeline, media & captions DTOs
// ---------------------------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SequenceSummary {
    pub id: u64,
    pub name: String,
    pub active: bool,
    pub frame_rate_num: i64,
    pub frame_rate_den: i64,
    pub drop_frame: bool,
    pub sample_rate: u32,
    pub width: u32,
    pub height: u32,
    pub duration_ticks: i64,
    pub duration_seconds: f64,
    pub playhead_ticks: i64,
    pub playhead_seconds: f64,
    pub mark_in_ticks: Option<i64>,
    pub mark_out_ticks: Option<i64>,
    pub video_tracks: usize,
    pub audio_tracks: usize,
    pub caption_tracks: usize,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClipSummary {
    pub clip_id: u64,
    pub item_id: u64,
    pub name: String,
    pub track_id: u64,
    pub track_name: String,
    pub track_kind: String,
    pub start_ticks: i64,
    pub duration_ticks: i64,
    pub source_in_ticks: i64,
    pub start_seconds: f64,
    pub duration_seconds: f64,
    pub source_in_seconds: f64,
    pub speed: f64,
    pub enabled: bool,
    pub selected: bool,
    pub has_audio: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MediaItemSummary {
    pub item_id: u64,
    pub name: String,
    pub kind: String,
    pub path: Option<String>,
    pub duration_ticks: i64,
    pub duration_seconds: f64,
    pub has_audio: bool,
    pub has_video: bool,
    pub sample_rate: Option<u32>,
    pub channels: Option<u32>,
    pub offline: bool,
    pub selected: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TimelineInfo {
    pub project_open: bool,
    pub project_name: String,
    pub project_path: Option<String>,
    pub active_sequence: Option<SequenceSummary>,
    pub selected_clips: Vec<ClipSummary>,
    pub audio_clips: Vec<ClipSummary>,
    pub selected_media_items: Vec<MediaItemSummary>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum AudioSelectionKind {
    SelectedClips,
    ActiveSequence,
    SequenceInOut,
    ProjectItems { item_ids: Vec<u64> },
    Clips { clip_ids: Vec<u64> },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExtractAudioParams {
    pub source: AudioSelectionKind,
    #[serde(default = "default_sample_rate")]
    pub sample_rate: u32,
    #[serde(default = "default_mono")]
    pub mono: bool,
    #[serde(default)]
    pub normalize_dbfs: Option<f32>,
    /// File name or relative path inside the extension's sandboxed `work_dir`.
    pub output_name: String,
}

fn default_sample_rate() -> u32 {
    16_000
}

fn default_mono() -> bool {
    true
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioClipSpan {
    pub clip_id: Option<u64>,
    pub item_id: Option<u64>,
    pub name: String,
    pub timeline_start_ticks: i64,
    pub timeline_start_seconds: f64,
    pub duration_seconds: f64,
    pub source_in_seconds: f64,
    pub wav_offset_seconds: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExtractAudioResult {
    pub wav_path: String,
    pub sample_rate: u32,
    pub channels: u32,
    pub offset_ticks: i64,
    pub offset_seconds: f64,
    pub duration_seconds: f64,
    pub frame_rate_num: i64,
    pub frame_rate_den: i64,
    pub peak: f32,
    pub spans: Vec<AudioClipSpan>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CaptionStyleDto {
    pub font: String,
    pub font_style: String,
    pub size: f32,
    pub color: [u8; 4],
    pub background: bool,
    pub background_color: [u8; 4],
    pub align: String,
    pub anchor: String,
    pub margin: f32,
    pub line_spacing: f32,
    pub outline: f32,
    pub outline_color: [u8; 4],
    #[serde(default)]
    pub shadow: f32,
    #[serde(default = "default_shadow_color")]
    pub shadow_color: [u8; 4],
    #[serde(default = "default_shadow_offset")]
    pub shadow_offset: [f32; 2],
    #[serde(default = "default_highlight_color")]
    pub highlight_color: [u8; 4],
}

fn default_shadow_color() -> [u8; 4] {
    [0, 0, 0, 180]
}

fn default_shadow_offset() -> [f32; 2] {
    [2.0, 2.0]
}

fn default_highlight_color() -> [u8; 4] {
    [255, 224, 64, 255]
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CaptionCueDto {
    pub id: u64,
    pub start_ticks: i64,
    pub end_ticks: i64,
    pub start_seconds: f64,
    pub end_seconds: f64,
    pub text: String,
    pub speaker: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CaptionCueInput {
    pub start_seconds: f64,
    pub end_seconds: f64,
    #[serde(default)]
    pub start_ticks: Option<i64>,
    #[serde(default)]
    pub end_ticks: Option<i64>,
    pub text: String,
    #[serde(default)]
    pub speaker: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InsertCaptionsParams {
    #[serde(default)]
    pub track_name: Option<String>,
    #[serde(default)]
    pub track_id: Option<u64>,
    #[serde(default = "default_lang")]
    pub language: String,
    #[serde(default = "default_format")]
    pub format: String,
    #[serde(default)]
    pub replace_track: bool,
    #[serde(default)]
    pub style: Option<CaptionStyleDto>,
    pub cues: Vec<CaptionCueInput>,
    #[serde(default)]
    pub undo_label: Option<String>,
}

fn default_lang() -> String {
    "en".into()
}

fn default_format() -> String {
    "Subtitle".into()
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InsertCaptionsResult {
    pub sequence_id: u64,
    pub track_id: u64,
    pub inserted_count: usize,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportCaptionsParams {
    #[serde(default)]
    pub track_id: Option<u64>,
    pub format: String,
    pub path: String,
    #[serde(default)]
    pub cues: Option<Vec<CaptionCueInput>>,
    #[serde(default)]
    pub language: Option<String>,
    #[serde(default)]
    pub bom: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportCaptionsResult {
    pub path: String,
    pub format: String,
    pub captions: usize,
    pub bytes: usize,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CaptionTrackDto {
    pub id: u64,
    pub name: String,
    pub language: String,
    pub format: String,
    pub enabled: bool,
    pub style: CaptionStyleDto,
    pub cues: Vec<CaptionCueDto>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExecuteCommandParams {
    pub command_id: String,
    #[serde(default)]
    pub args: Value,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NotifyParams {
    pub level: String,
    pub title: String,
    pub message: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RenderPanelParams {
    pub panel_id: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PanelEventParams {
    pub panel_id: String,
    pub event: crate::ui::UiEvent,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InvokeCommandParams {
    pub command_id: String,
    #[serde(default)]
    pub args: Value,
}

/// Events pushed from FilmCraft to subscribed extensions.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum HostEvent {
    ProjectChanged { project_name: String },
    ActiveSequenceChanged { sequence_id: Option<u64> },
    SelectionChanged { clip_count: usize },
    PlayheadMoved { ticks: i64 },
}
