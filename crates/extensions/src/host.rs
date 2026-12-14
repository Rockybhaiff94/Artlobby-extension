//! Out-of-process JSON-RPC 2.0 extension host with crash isolation and permission enforcement.

use std::collections::BTreeMap;

use filmcraft_extension_api::{
    CaptionTrackDto, ExecuteCommandParams, ExportCaptionsParams, ExportCaptionsResult,
    ExtractAudioParams, ExtractAudioResult, HostEvent, InsertCaptionsParams, InsertCaptionsResult,
    MediaItemSummary, NotifyParams, RpcNotification, TimelineInfo, UiEvent, UiTree,
};
use serde_json::Value;

use crate::error::Result;
use crate::policy::PermissionGate;
use crate::store::{ExtensionStore, RuntimeStatus};

/// Host-side capability backend invoked when an isolated extension makes a JSON-RPC request.
pub trait HostBridge {
    fn timeline_info(&mut self, gate: &PermissionGate) -> Result<TimelineInfo>;
    fn media_list(&mut self, gate: &PermissionGate) -> Result<Vec<MediaItemSummary>>;
    fn media_extract_audio(&mut self, gate: &PermissionGate, params: ExtractAudioParams) -> Result<ExtractAudioResult>;
    fn captions_list_tracks(&mut self, gate: &PermissionGate) -> Result<Vec<CaptionTrackDto>>;
    fn captions_insert(&mut self, gate: &PermissionGate, params: InsertCaptionsParams) -> Result<InsertCaptionsResult>;
    fn captions_export(&mut self, gate: &PermissionGate, params: ExportCaptionsParams) -> Result<ExportCaptionsResult>;
    fn command_execute(&mut self, gate: &PermissionGate, params: ExecuteCommandParams) -> Result<Value>;
    fn notify(&mut self, gate: &PermissionGate, params: NotifyParams) -> Result<()>;
    fn settings_get(&mut self, extension_id: &str) -> Result<Value>;
    fn settings_set(&mut self, extension_id: &str, settings: Value) -> Result<()>;
}

#[cfg(not(target_arch = "wasm32"))]
mod native {
    use std::collections::{BTreeMap, VecDeque};
    use std::io::{BufRead, BufReader, BufWriter, Write};
    use std::process::{Child, ChildStdin, Command, Stdio};
    use std::sync::{Arc, Mutex, mpsc};
    use std::thread;
    use std::time::{Duration, Instant};

    use filmcraft_extension_api::{
        EXTENSION_API_VERSION, InitializeParams, InitializeResult, InvokeCommandParams,
        PanelEventParams, Permission, RenderPanelParams, RpcEnvelope, RpcNotification, RpcRequest,
        RpcResponse, UiEvent, UiTree, check_compatibility,
    };
    use serde_json::Value;

    use super::{HostBridge, sanitize_env};
    use crate::error::{ExtensionError, Result};
    use crate::policy::{PermissionGate, confine_path};
    use crate::store::{ExtensionStore, InstalledExtension};

    const RPC_TIMEOUT: Duration = Duration::from_secs(30);

    enum ReaderEvent {
        Envelope(RpcEnvelope),
        Eof,
        ReadError(String),
    }

    pub struct HostSession {
        pub extension_id: String,
        child: Child,
        stdin: BufWriter<ChildStdin>,
        rx: mpsc::Receiver<ReaderEvent>,
        stderr_tail: Arc<Mutex<VecDeque<String>>>,
        next_id: u64,
        initialized: bool,
        pending_notifications: Vec<RpcNotification>,
    }

    impl HostSession {
        pub fn spawn(ext: &InstalledExtension, gate: &PermissionGate, settings: Value) -> Result<Self> {
            ext.manifest.validate()?;
            check_compatibility(
                EXTENSION_API_VERSION,
                &ext.manifest.api_version.min,
                ext.manifest.api_version.max.as_deref(),
            )?;

            let rel_entry = ext
                .manifest
                .resolve_entrypoint(std::env::consts::OS, std::env::consts::ARCH)
                .ok_or_else(|| {
                    ExtensionError::Runtime(
                        ext.manifest.id.clone(),
                        format!("no entrypoint declared for `{}/{}`", std::env::consts::OS, std::env::consts::ARCH),
                    )
                })?;
            let bin_path = confine_path(&ext.install_dir, rel_entry)?;
            if !bin_path.is_file() {
                return Err(ExtensionError::Runtime(
                    ext.manifest.id.clone(),
                    format!("extension entrypoint missing at {}", bin_path.display()),
                ));
            }

            std::fs::create_dir_all(&gate.data_dir)?;
            std::fs::create_dir_all(&gate.work_dir)?;

            let mut cmd = Command::new(&bin_path);
            cmd.current_dir(&ext.install_dir)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());
            sanitize_env(&mut cmd, &ext.manifest.id, &gate.data_dir, &gate.work_dir);

            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                const CREATE_NO_WINDOW: u32 = 0x0800_0000;
                cmd.creation_flags(CREATE_NO_WINDOW);
            }

            let mut child = cmd.spawn().map_err(|e| {
                ExtensionError::Runtime(ext.manifest.id.clone(), format!("failed to spawn extension: {e}"))
            })?;

            let stdin = child
                .stdin
                .take()
                .ok_or_else(|| ExtensionError::Runtime(ext.manifest.id.clone(), "missing stdin pipe".into()))?;
            let stdout = child
                .stdout
                .take()
                .ok_or_else(|| ExtensionError::Runtime(ext.manifest.id.clone(), "missing stdout pipe".into()))?;
            let stderr = child.stderr.take();

            let (tx, rx) = mpsc::channel();
            thread::Builder::new()
                .name(format!("ext-stdout-{}", ext.manifest.id))
                .spawn(move || {
                    let reader = BufReader::new(stdout);
                    for line_res in reader.lines() {
                        match line_res {
                            Ok(line) => {
                                let trimmed = line.trim();
                                if trimmed.is_empty() {
                                    continue;
                                }
                                match serde_json::from_str::<RpcEnvelope>(trimmed) {
                                    Ok(env) => {
                                        if tx.send(ReaderEvent::Envelope(env)).is_err() {
                                            break;
                                        }
                                    }
                                    Err(err) => {
                                        let _ = tx.send(ReaderEvent::ReadError(format!(
                                            "invalid JSON-RPC line from extension: {err}"
                                        )));
                                        break;
                                    }
                                }
                            }
                            Err(err) => {
                                let _ = tx.send(ReaderEvent::ReadError(err.to_string()));
                                break;
                            }
                        }
                    }
                    let _ = tx.send(ReaderEvent::Eof);
                })
                .map_err(|e| ExtensionError::Runtime(ext.manifest.id.clone(), e.to_string()))?;

            let stderr_tail = Arc::new(Mutex::new(VecDeque::with_capacity(64)));
            if let Some(err_pipe) = stderr {
                let tail_ref = Arc::clone(&stderr_tail);
                let ext_id = ext.manifest.id.clone();
                let _ = thread::Builder::new().name(format!("ext-stderr-{ext_id}")).spawn(move || {
                    let reader = BufReader::new(err_pipe);
                    for line in reader.lines().map_while(std::result::Result::ok) {
                        log::debug!("[ext:{ext_id}] {line}");
                        if let Ok(mut guard) = tail_ref.lock() {
                            if guard.len() >= 64 {
                                guard.pop_front();
                            }
                            guard.push_back(line);
                        }
                    }
                });
            }

            let mut session = Self {
                extension_id: ext.manifest.id.clone(),
                child,
                stdin: BufWriter::new(stdin),
                rx,
                stderr_tail,
                next_id: 1,
                initialized: false,
                pending_notifications: Vec::new(),
            };

            let init_params = InitializeParams {
                host_version: env!("CARGO_PKG_VERSION").to_string(),
                api_version: EXTENSION_API_VERSION.to_string(),
                extension_id: ext.manifest.id.clone(),
                data_dir: gate.data_dir.to_string_lossy().into_owned(),
                work_dir: gate.work_dir.to_string_lossy().into_owned(),
                granted_permissions: gate.permissions.granted.clone(),
                settings,
            };
            let init_res: InitializeResult = session.request_raw("ext.initialize", &init_params, None)?;
            if !init_res.ready {
                return Err(ExtensionError::Runtime(
                    ext.manifest.id.clone(),
                    "extension reported ready=false during initialize".into(),
                ));
            }
            session.initialized = true;
            Ok(session)
        }

        pub fn is_alive(&mut self) -> bool {
            matches!(self.child.try_wait(), Ok(None))
        }

        pub fn last_stderr(&self) -> String {
            self.stderr_tail
                .lock()
                .map(|g| g.iter().cloned().collect::<Vec<_>>().join(" | "))
                .unwrap_or_default()
        }

        pub fn drain_notifications(&mut self) -> Vec<RpcNotification> {
            while let Ok(ev) = self.rx.try_recv() {
                if let ReaderEvent::Envelope(RpcEnvelope::Notification(n)) = ev {
                    self.pending_notifications.push(n);
                }
            }
            std::mem::take(&mut self.pending_notifications)
        }

        pub fn notify(&mut self, method: &str, params: Value) -> Result<()> {
            let note = RpcNotification::new(method, params);
            self.write_json(&note)
        }

        pub fn render_panel(
            &mut self,
            panel_id: &str,
            gate: &PermissionGate,
            bridge: &mut dyn HostBridge,
        ) -> Result<UiTree> {
            let params = RenderPanelParams { panel_id: panel_id.to_string() };
            self.request_raw("ext.panel.render", &params, Some((gate, bridge)))
        }

        pub fn send_panel_event(
            &mut self,
            panel_id: &str,
            event: UiEvent,
            gate: &PermissionGate,
            bridge: &mut dyn HostBridge,
        ) -> Result<Option<UiTree>> {
            let params = PanelEventParams { panel_id: panel_id.to_string(), event };
            self.request_raw("ext.panel.event", &params, Some((gate, bridge)))
        }

        pub fn invoke_command(
            &mut self,
            command_id: &str,
            args: Value,
            gate: &PermissionGate,
            bridge: &mut dyn HostBridge,
        ) -> Result<Value> {
            let params = InvokeCommandParams { command_id: command_id.to_string(), args };
            self.request_raw("ext.command.invoke", &params, Some((gate, bridge)))
        }

        fn request_raw<P: serde::Serialize, R: serde::de::DeserializeOwned>(
            &mut self,
            method: &str,
            params: &P,
            mut host_ctx: Option<(&PermissionGate, &mut dyn HostBridge)>,
        ) -> Result<R> {
            let id = self.next_id;
            self.next_id = self.next_id.saturating_add(1);
            let req = RpcRequest::new(id, method, serde_json::to_value(params)?);
            self.write_json(&req)?;

            let deadline = Instant::now() + RPC_TIMEOUT;
            loop {
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    return Err(ExtensionError::Runtime(
                        self.extension_id.clone(),
                        format!("timed out waiting for `{method}` reply"),
                    ));
                }
                let ev = self.rx.recv_timeout(remaining).map_err(|_| {
                    ExtensionError::Runtime(
                        self.extension_id.clone(),
                        format!("timed out waiting for `{method}` reply"),
                    )
                })?;

                match ev {
                    ReaderEvent::Envelope(RpcEnvelope::Response(resp)) if resp.id == id => {
                        if let Some(err) = resp.error {
                            return Err(ExtensionError::Runtime(
                                self.extension_id.clone(),
                                format!("RPC error {}: {}", err.code, err.message),
                            ));
                        }
                        let val = resp.result.unwrap_or(Value::Null);
                        return serde_json::from_value(val).map_err(|e| {
                            ExtensionError::Runtime(
                                self.extension_id.clone(),
                                format!("invalid response payload for `{method}`: {e}"),
                            )
                        });
                    }
                    ReaderEvent::Envelope(RpcEnvelope::Response(_)) => {
                        // Ignore stale responses.
                    }
                    ReaderEvent::Envelope(RpcEnvelope::Notification(note)) => {
                        self.pending_notifications.push(note);
                    }
                    ReaderEvent::Envelope(RpcEnvelope::Request(ext_req)) => {
                        let reply = if let Some((gate, bridge)) = host_ctx.as_mut() {
                            dispatch_host_request(&self.extension_id, gate, *bridge, ext_req)
                        } else {
                            RpcResponse::err(
                                ext_req.id,
                                -32001,
                                "host RPC callbacks are not permitted during initialize",
                            )
                        };
                        self.write_json(&reply)?;
                    }
                    ReaderEvent::Eof => {
                        let exit_desc = match self.child.try_wait() {
                            Ok(Some(status)) => format!("process exited with status {status}"),
                            _ => "extension disconnected".into(),
                        };
                        let tail = self.last_stderr();
                        let msg = if tail.is_empty() { exit_desc } else { format!("{exit_desc}: {tail}") };
                        return Err(ExtensionError::Runtime(self.extension_id.clone(), msg));
                    }
                    ReaderEvent::ReadError(err) => {
                        let tail = self.last_stderr();
                        let msg = if tail.is_empty() { err } else { format!("{err}: {tail}") };
                        return Err(ExtensionError::Runtime(self.extension_id.clone(), msg));
                    }
                }
            }
        }

        fn write_json<T: serde::Serialize>(&mut self, payload: &T) -> Result<()> {
            let line = serde_json::to_string(payload)?;
            self.stdin
                .write_all(line.as_bytes())
                .and_then(|()| self.stdin.write_all(b"\n"))
                .and_then(|()| self.stdin.flush())
                .map_err(|e| {
                    ExtensionError::Runtime(self.extension_id.clone(), format!("stdin write failed: {e}"))
                })
        }

        pub fn shutdown(mut self) {
            let _ = self.notify("ext.shutdown", Value::Null);
            let deadline = Instant::now() + Duration::from_millis(250);
            while Instant::now() < deadline {
                if let Ok(Some(_)) = self.child.try_wait() {
                    return;
                }
                thread::sleep(Duration::from_millis(20));
            }
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }

    fn dispatch_host_request(
        ext_id: &str,
        gate: &PermissionGate,
        bridge: &mut dyn HostBridge,
        req: RpcRequest,
    ) -> RpcResponse {
        let id = req.id;
        let outcome: Result<Value> = (|| match req.method.as_str() {
            "host.timeline.getInfo" => {
                gate.require(&Permission::TimelineRead)?;
                Ok(serde_json::to_value(bridge.timeline_info(gate)?)?)
            }
            "host.media.list" => {
                gate.require(&Permission::MediaMetadataRead)?;
                Ok(serde_json::to_value(bridge.media_list(gate)?)?)
            }
            "host.media.extractAudio" => {
                gate.require(&Permission::AudioExtract)?;
                let params = serde_json::from_value(req.params)?;
                Ok(serde_json::to_value(bridge.media_extract_audio(gate, params)?)?)
            }
            "host.captions.listTracks" => {
                gate.require(&Permission::CaptionsRead)?;
                Ok(serde_json::to_value(bridge.captions_list_tracks(gate)?)?)
            }
            "host.captions.insertCaptions" => {
                gate.require(&Permission::CaptionsWrite)?;
                let params = serde_json::from_value(req.params)?;
                Ok(serde_json::to_value(bridge.captions_insert(gate, params)?)?)
            }
            "host.captions.exportFile" => {
                gate.require(&Permission::CaptionsRead)?;
                let params = serde_json::from_value(req.params)?;
                Ok(serde_json::to_value(bridge.captions_export(gate, params)?)?)
            }
            "host.commands.execute" => {
                let params = serde_json::from_value(req.params)?;
                bridge.command_execute(gate, params)
            }
            "host.notify" => {
                gate.require(&Permission::Notifications)?;
                let params = serde_json::from_value(req.params)?;
                bridge.notify(gate, params)?;
                Ok(Value::Null)
            }
            "host.settings.get" => {
                gate.require(&Permission::SettingsReadWrite)?;
                bridge.settings_get(ext_id)
            }
            "host.settings.set" => {
                gate.require(&Permission::SettingsReadWrite)?;
                bridge.settings_set(ext_id, req.params)?;
                Ok(Value::Null)
            }
            other => Err(ExtensionError::Runtime(ext_id.into(), format!("unknown host RPC method `{other}`"))),
        })();

        match outcome {
            Ok(v) => RpcResponse::ok(id, v),
            Err(ExtensionError::Permission(denied)) => RpcResponse::err(id, -32010, denied.to_string()),
            Err(ExtensionError::Security(msg)) => RpcResponse::err(id, -32011, msg),
            Err(err) => RpcResponse::err(id, -32000, err.to_string()),
        }
    }

    pub fn ensure_session_running<'a>(
        sessions: &'a mut BTreeMap<String, HostSession>,
        store: &mut ExtensionStore,
        id: &str,
    ) -> Result<&'a mut HostSession> {
        let already_alive = sessions.get_mut(id).is_some_and(HostSession::is_alive);
        if !already_alive {
            if let Some(dead) = sessions.remove(id) {
                dead.shutdown();
            }
            let ext = store.get(id).ok_or_else(|| ExtensionError::NotInstalled(id.into()))?.clone();
            if !ext.enabled {
                return Err(ExtensionError::Disabled(id.into()));
            }
            if !ext.is_compatible() {
                return Err(ExtensionError::Incompatible(id.into(), "API version mismatch".into()));
            }
            let gate = store.gate_for(id)?;
            let settings = store.load_settings(id)?;
            match HostSession::spawn(&ext, &gate, settings) {
                Ok(sess) => {
                    store.set_runtime_status(id, super::RuntimeStatus::Running);
                    sessions.insert(id.to_string(), sess);
                }
                Err(err) => {
                    store.set_runtime_status(id, super::RuntimeStatus::Faulted { reason: err.to_string() });
                    return Err(err);
                }
            }
        }
        sessions.get_mut(id).ok_or_else(|| ExtensionError::Runtime(id.into(), "session missing after spawn".into()))
    }
}

#[cfg(target_arch = "wasm32")]
mod native {
    use std::collections::BTreeMap;

    use filmcraft_extension_api::{RpcNotification, UiEvent, UiTree};
    use serde_json::Value;

    use super::HostBridge;
    use crate::error::{ExtensionError, Result};
    use crate::policy::PermissionGate;
    use crate::store::ExtensionStore;

    pub struct HostSession;

    impl HostSession {
        pub fn drain_notifications(&mut self) -> Vec<RpcNotification> {
            Vec::new()
        }
        pub fn notify(&mut self, _: &str, _: Value) -> Result<()> {
            Err(ExtensionError::Runtime("wasm32".into(), "out-of-process extensions require desktop target".into()))
        }
        pub fn render_panel(&mut self, _: &str, _: &PermissionGate, _: &mut dyn HostBridge) -> Result<UiTree> {
            Err(ExtensionError::Runtime("wasm32".into(), "out-of-process extensions require desktop target".into()))
        }
        pub fn send_panel_event(
            &mut self,
            _: &str,
            _: UiEvent,
            _: &PermissionGate,
            _: &mut dyn HostBridge,
        ) -> Result<Option<UiTree>> {
            Err(ExtensionError::Runtime("wasm32".into(), "out-of-process extensions require desktop target".into()))
        }
        pub fn invoke_command(
            &mut self,
            _: &str,
            _: Value,
            _: &PermissionGate,
            _: &mut dyn HostBridge,
        ) -> Result<Value> {
            Err(ExtensionError::Runtime("wasm32".into(), "out-of-process extensions require desktop target".into()))
        }
        pub fn shutdown(self) {}
    }

    pub fn ensure_session_running<'a>(
        _: &'a mut BTreeMap<String, HostSession>,
        _: &mut ExtensionStore,
        id: &str,
    ) -> Result<&'a mut HostSession> {
        Err(ExtensionError::Runtime(id.into(), "out-of-process extensions are unsupported on wasm32".into()))
    }
}

pub use native::HostSession;

/// Coordinates running extension child processes with automatic crash containment.
#[derive(Default)]
pub struct ExtensionHostManager {
    sessions: BTreeMap<String, HostSession>,
}

impl ExtensionHostManager {
    pub fn ensure_started(&mut self, store: &mut ExtensionStore, id: &str) -> Result<()> {
        let _ = native::ensure_session_running(&mut self.sessions, store, id)?;
        Ok(())
    }

    pub fn render_panel(
        &mut self,
        store: &mut ExtensionStore,
        id: &str,
        panel_id: &str,
        bridge: &mut dyn HostBridge,
    ) -> Result<UiTree> {
        let gate = store.gate_for(id)?;
        let res = {
            let sess = native::ensure_session_running(&mut self.sessions, store, id)?;
            sess.render_panel(panel_id, &gate, bridge)
        };
        if let Err(err) = &res {
            self.mark_faulted_if_dead(store, id, err.to_string());
        }
        res
    }

    pub fn send_panel_event(
        &mut self,
        store: &mut ExtensionStore,
        id: &str,
        panel_id: &str,
        event: UiEvent,
        bridge: &mut dyn HostBridge,
    ) -> Result<Option<UiTree>> {
        let gate = store.gate_for(id)?;
        let res = {
            let sess = native::ensure_session_running(&mut self.sessions, store, id)?;
            sess.send_panel_event(panel_id, event, &gate, bridge)
        };
        if let Err(err) = &res {
            self.mark_faulted_if_dead(store, id, err.to_string());
        }
        res
    }

    pub fn invoke_command(
        &mut self,
        store: &mut ExtensionStore,
        id: &str,
        command_id: &str,
        args: Value,
        bridge: &mut dyn HostBridge,
    ) -> Result<Value> {
        let gate = store.gate_for(id)?;
        let res = {
            let sess = native::ensure_session_running(&mut self.sessions, store, id)?;
            sess.invoke_command(command_id, args, &gate, bridge)
        };
        if let Err(err) = &res {
            self.mark_faulted_if_dead(store, id, err.to_string());
        }
        res
    }

    pub fn dispatch_host_event(&mut self, store: &mut ExtensionStore, event: &HostEvent) {
        let payload = serde_json::to_value(event).unwrap_or(Value::Null);
        let ids: Vec<String> = self.sessions.keys().cloned().collect();
        for id in ids {
            let allowed = store
                .gate_for(&id)
                .is_ok_and(|g| g.require(&filmcraft_extension_api::Permission::EventsSubscribe).is_ok());
            if !allowed {
                continue;
            }
            if let Some(sess) = self.sessions.get_mut(&id)
                && let Err(err) = sess.notify("ext.event", payload.clone())
            {
                self.mark_faulted_if_dead(store, &id, err.to_string());
            }
        }
    }

    pub fn poll_notifications(&mut self) -> Vec<(String, RpcNotification)> {
        let mut out = Vec::new();
        for (id, sess) in &mut self.sessions {
            for note in sess.drain_notifications() {
                out.push((id.clone(), note));
            }
        }
        out
    }

    pub fn stop(&mut self, store: &mut ExtensionStore, id: &str) {
        if let Some(sess) = self.sessions.remove(id) {
            sess.shutdown();
        }
        store.set_runtime_status(id, RuntimeStatus::Stopped);
    }

    pub fn restart(&mut self, store: &mut ExtensionStore, id: &str) -> Result<()> {
        self.stop(store, id);
        self.ensure_started(store, id)
    }

    pub fn stop_all(&mut self, store: &mut ExtensionStore) {
        let ids: Vec<String> = self.sessions.keys().cloned().collect();
        for id in ids {
            self.stop(store, &id);
        }
    }

    fn mark_faulted_if_dead(&mut self, store: &mut ExtensionStore, id: &str, reason: String) {
        if let Some(sess) = self.sessions.remove(id) {
            sess.shutdown();
        }
        store.set_runtime_status(id, RuntimeStatus::Faulted { reason });
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[cfg(not(target_arch = "wasm32"))]
fn sanitize_env(cmd: &mut std::process::Command, id: &str, data_dir: &std::path::Path, work_dir: &std::path::Path) {
    const SAFE_VARS: &[&str] = &[
        "PATH",
        "SYSTEMROOT",
        "COMSPEC",
        "TEMP",
        "TMP",
        "HOME",
        "USERPROFILE",
        "LOCALAPPDATA",
        "APPDATA",
        "XDG_CONFIG_HOME",
        "XDG_DATA_HOME",
        "XDG_CACHE_HOME",
        "SSL_CERT_FILE",
        "CUDA_PATH",
    ];
    let preserved: Vec<(String, std::ffi::OsString)> =
        SAFE_VARS.iter().filter_map(|&k| std::env::var_os(k).map(|v| (k.to_string(), v))).collect();
    cmd.env_clear();
    for (k, v) in preserved {
        cmd.env(k, v);
    }
    cmd.env("FILMCRAFT_EXT_ID", id);
    cmd.env("FILMCRAFT_EXT_DATA_DIR", data_dir);
    cmd.env("FILMCRAFT_EXT_WORK_DIR", work_dir);
    cmd.env("FILMCRAFT_API_VERSION", filmcraft_extension_api::EXTENSION_API_VERSION);
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;

    #[test]
    fn host_manager_starts_and_isolates_missing_entrypoint() {
        let tmp = tempfile::tempdir().unwrap();
        let mut store = ExtensionStore::default();
        store.set_dir(tmp.path());
        let mut host = ExtensionHostManager::default();
        let err = host.ensure_started(&mut store, "com.missing.ext");
        assert!(err.is_err());
    }
}
