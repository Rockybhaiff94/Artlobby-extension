//! Bidirectional JSON-RPC 2.0 runtime and capability client for out-of-process extensions.

use std::collections::HashMap;
use std::io::{self, BufRead, BufReader, BufWriter, Stdout, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::Duration;

use filmcraft_extension_api::{
    CaptionTrackDto, ExecuteCommandParams, ExportCaptionsParams, ExportCaptionsResult,
    ExtractAudioParams, ExtractAudioResult, HostEvent, InitializeParams, InitializeResult,
    InsertCaptionsParams, InsertCaptionsResult, InvokeCommandParams, MediaItemSummary,
    NotifyParams, PanelEventParams, Permission, RenderPanelParams, RpcEnvelope, RpcNotification,
    RpcRequest, RpcResponse, TimelineInfo, UiEvent, UiTree, EXTENSION_API_VERSION,
};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use thiserror::Error;

pub type SdkResult<T> = Result<T, SdkError>;

#[derive(Debug, Error)]
pub enum SdkError {
    #[error("host RPC error {code}: {message}")]
    Rpc { code: i64, message: String },
    #[error("SDK runtime error: {0}")]
    Runtime(String),
    #[error("serialization error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("I/O error: {0}")]
    Io(#[from] io::Error),
}

/// Trait implemented by third-party FilmCraft extensions.
pub trait Extension: Send + 'static {
    fn init(&mut self, _ctx: &HostContext, _settings: Value) -> SdkResult<()> {
        Ok(())
    }

    fn render_panel(&mut self, panel_id: &str, ctx: &HostContext) -> SdkResult<UiTree>;

    fn on_panel_event(
        &mut self,
        _panel_id: &str,
        _event: UiEvent,
        _ctx: &HostContext,
    ) -> SdkResult<Option<UiTree>> {
        Ok(None)
    }

    fn on_command(&mut self, command_id: &str, _args: Value, _ctx: &HostContext) -> SdkResult<Value> {
        Err(SdkError::Runtime(format!("unknown extension command `{command_id}`")))
    }

    fn on_host_event(&mut self, _event: HostEvent, _ctx: &HostContext) {}

    fn on_shutdown(&mut self) {}
}

struct SharedIo {
    writer: Mutex<BufWriter<Stdout>>,
    next_id: AtomicU64,
    pending: Mutex<HashMap<u64, mpsc::Sender<RpcResponse>>>,
}

impl SharedIo {
    fn write_json<T: Serialize>(&self, payload: &T) -> SdkResult<()> {
        let line = serde_json::to_string(payload)?;
        let mut guard = self
            .writer
            .lock()
            .map_err(|_| SdkError::Runtime("stdout lock poisoned".into()))?;
        guard.write_all(line.as_bytes())?;
        guard.write_all(b"\n")?;
        guard.flush()?;
        Ok(())
    }
}

/// Thread-safe handle allowing any extension thread to call back into FilmCraft's sandboxed host API.
#[derive(Clone)]
pub struct HostContext {
    pub extension_id: String,
    pub data_dir: PathBuf,
    pub work_dir: PathBuf,
    pub granted_permissions: Vec<Permission>,
    io: Arc<SharedIo>,
}

impl HostContext {
    pub fn has_permission(&self, perm: &Permission) -> bool {
        self.granted_permissions.iter().any(|g| g.grants(perm))
    }

    pub fn request<P: Serialize, R: DeserializeOwned>(&self, method: &str, params: &P) -> SdkResult<R> {
        let id = self.io.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = mpsc::channel();
        {
            let mut map = self
                .io
                .pending
                .lock()
                .map_err(|_| SdkError::Runtime("pending map lock poisoned".into()))?;
            map.insert(id, tx);
        }
        let req = RpcRequest::new(id, method, serde_json::to_value(params)?);
        if let Err(err) = self.io.write_json(&req) {
            if let Ok(mut map) = self.io.pending.lock() {
                map.remove(&id);
            }
            return Err(err);
        }
        let resp = rx
            .recv_timeout(Duration::from_secs(120))
            .map_err(|_| SdkError::Runtime(format!("host call `{method}` timed out")))?;
        if let Some(err) = resp.error {
            return Err(SdkError::Rpc { code: err.code, message: err.message });
        }
        Ok(serde_json::from_value(resp.result.unwrap_or(Value::Null))?)
    }

    pub fn notify_host(&self, method: &str, params: Value) -> SdkResult<()> {
        self.io.write_json(&RpcNotification::new(method, params))
    }

    pub fn invalidate_panel(&self, panel_id: &str) -> SdkResult<()> {
        self.notify_host("ext.ui.invalidate", json!({ "panelId": panel_id }))
    }

    pub fn log(&self, message: impl AsRef<str>) {
        let _ = self.notify_host("ext.log", json!({ "message": message.as_ref() }));
    }

    pub fn timeline_info(&self) -> SdkResult<TimelineInfo> {
        self.request("host.timeline.getInfo", &Value::Null)
    }

    pub fn media_list(&self) -> SdkResult<Vec<MediaItemSummary>> {
        self.request("host.media.list", &Value::Null)
    }

    pub fn extract_audio(&self, params: &ExtractAudioParams) -> SdkResult<ExtractAudioResult> {
        self.request("host.media.extractAudio", params)
    }

    pub fn captions_list_tracks(&self) -> SdkResult<Vec<CaptionTrackDto>> {
        self.request("host.captions.listTracks", &Value::Null)
    }

    pub fn insert_captions(&self, params: &InsertCaptionsParams) -> SdkResult<InsertCaptionsResult> {
        self.request("host.captions.insertCaptions", params)
    }

    pub fn export_captions(&self, params: &ExportCaptionsParams) -> SdkResult<ExportCaptionsResult> {
        self.request("host.captions.exportFile", params)
    }

    pub fn execute_command(&self, command_id: &str, args: Value) -> SdkResult<Value> {
        self.request("host.commands.execute", &ExecuteCommandParams { command_id: command_id.into(), args })
    }

    pub fn toast(&self, level: &str, title: &str, message: &str) -> SdkResult<()> {
        let _: Value = self.request(
            "host.notify",
            &NotifyParams { level: level.into(), title: title.into(), message: message.into() },
        )?;
        Ok(())
    }
}

enum DispatchMsg {
    Request(RpcRequest),
    Notification(RpcNotification),
    Eof,
}

/// Runs the extension event loop over stdin/stdout until FilmCraft requests shutdown or closes pipes.
pub fn serve_stdio<E: Extension>(mut ext: E) -> SdkResult<()> {
    let io = Arc::new(SharedIo {
        writer: Mutex::new(BufWriter::new(io::stdout())),
        next_id: AtomicU64::new(1000),
        pending: Mutex::new(HashMap::new()),
    });

    let (tx, rx) = mpsc::channel::<DispatchMsg>();
    let io_reader = Arc::clone(&io);
    thread::spawn(move || {
        let stdin = io::stdin();
        let reader = BufReader::new(stdin.lock());
        for line_res in reader.lines() {
            let Ok(line) = line_res else { break };
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            if let Ok(env) = serde_json::from_str::<RpcEnvelope>(trimmed) {
                match env {
                    RpcEnvelope::Request(req) => {
                        if tx.send(DispatchMsg::Request(req)).is_err() {
                            break;
                        }
                    }
                    RpcEnvelope::Notification(note) => {
                        if tx.send(DispatchMsg::Notification(note)).is_err() {
                            break;
                        }
                    }
                    RpcEnvelope::Response(resp) => {
                        if let Ok(mut map) = io_reader.pending.lock()
                            && let Some(waiter) = map.remove(&resp.id)
                        {
                            let _ = waiter.send(resp);
                        }
                    }
                }
            }
        }
        let _ = tx.send(DispatchMsg::Eof);
    });

    let mut ctx: Option<HostContext> = None;

    while let Ok(msg) = rx.recv() {
        match msg {
            DispatchMsg::Eof => break,
            DispatchMsg::Notification(note) => {
                if note.method == "ext.shutdown" {
                    ext.on_shutdown();
                    break;
                }
                if note.method == "ext.event"
                    && let Some(c) = &ctx
                    && let Ok(ev) = serde_json::from_value::<HostEvent>(note.params)
                {
                    ext.on_host_event(ev, c);
                }
            }
            DispatchMsg::Request(req) => {
                let id = req.id;
                let resp = handle_request(&mut ext, &mut ctx, &io, req);
                let _ = io.write_json(&resp);
                let _ = id;
            }
        }
    }

    Ok(())
}

fn handle_request<E: Extension>(
    ext: &mut E,
    ctx_slot: &mut Option<HostContext>,
    io: &Arc<SharedIo>,
    req: RpcRequest,
) -> RpcResponse {
    let id = req.id;
    match req.method.as_str() {
        "ext.initialize" => match serde_json::from_value::<InitializeParams>(req.params) {
            Ok(init) => {
                let ctx = HostContext {
                    extension_id: init.extension_id,
                    data_dir: PathBuf::from(init.data_dir),
                    work_dir: PathBuf::from(init.work_dir),
                    granted_permissions: init.granted_permissions,
                    io: Arc::clone(io),
                };
                match ext.init(&ctx, init.settings) {
                    Ok(()) => {
                        *ctx_slot = Some(ctx);
                        let res = InitializeResult { api_version: EXTENSION_API_VERSION.into(), ready: true };
                        match serde_json::to_value(res) {
                            Ok(v) => RpcResponse::ok(id, v),
                            Err(e) => RpcResponse::err(id, -32000, e.to_string()),
                        }
                    }
                    Err(e) => RpcResponse::err(id, -32000, e.to_string()),
                }
            }
            Err(e) => RpcResponse::err(id, -32602, e.to_string()),
        },
        "ext.panel.render" => {
            let Some(ctx) = ctx_slot.as_ref() else {
                return RpcResponse::err(id, -32002, "extension not initialized");
            };
            match serde_json::from_value::<RenderPanelParams>(req.params) {
                Ok(p) => match ext.render_panel(&p.panel_id, ctx) {
                    Ok(tree) => RpcResponse::ok(id, serde_json::to_value(tree).unwrap_or(Value::Null)),
                    Err(e) => RpcResponse::err(id, -32000, e.to_string()),
                },
                Err(e) => RpcResponse::err(id, -32602, e.to_string()),
            }
        }
        "ext.panel.event" => {
            let Some(ctx) = ctx_slot.as_ref() else {
                return RpcResponse::err(id, -32002, "extension not initialized");
            };
            match serde_json::from_value::<PanelEventParams>(req.params) {
                Ok(p) => match ext.on_panel_event(&p.panel_id, p.event, ctx) {
                    Ok(tree) => RpcResponse::ok(id, serde_json::to_value(tree).unwrap_or(Value::Null)),
                    Err(e) => RpcResponse::err(id, -32000, e.to_string()),
                },
                Err(e) => RpcResponse::err(id, -32602, e.to_string()),
            }
        }
        "ext.command.invoke" => {
            let Some(ctx) = ctx_slot.as_ref() else {
                return RpcResponse::err(id, -32002, "extension not initialized");
            };
            match serde_json::from_value::<InvokeCommandParams>(req.params) {
                Ok(p) => match ext.on_command(&p.command_id, p.args, ctx) {
                    Ok(val) => RpcResponse::ok(id, val),
                    Err(e) => RpcResponse::err(id, -32000, e.to_string()),
                },
                Err(e) => RpcResponse::err(id, -32602, e.to_string()),
            }
        }
        other => RpcResponse::err(id, -32601, format!("unknown extension method `{other}`")),
    }
}
