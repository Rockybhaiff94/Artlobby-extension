//! HTTP/1.1 router and REST endpoints for the FilmCraft Developer Portal.

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::sync::{Arc, Mutex};

use filmcraft_extension_api::manifest::ScreenshotEntry;
use filmcraft_extensions::error::ExtensionError;
use filmcraft_extensions::portal::{DraftMetadata, PortalStore, RegisterDeveloperRequest};
use filmcraft_extensions::registry::LocalRegistry;
use serde::Deserialize;
use serde_json::{Value, json};

const MAX_HTTP_BODY_BYTES: usize = 32 * 1024 * 1024;
const PORTAL_HTML: &str = include_str!("portal.html");

pub struct PortalState {
    pub portal: PortalStore,
    pub registry: LocalRegistry,
}

impl PortalState {
    pub fn open(data_dir: &Path, admin_pass: Option<&str>) -> std::io::Result<Self> {
        std::fs::create_dir_all(data_dir)?;
        let mut portal = PortalStore::default();
        portal.set_dir(data_dir);
        if let Some(pass) = admin_pass {
            let _ = portal.ensure_bootstrap_admin("portal-admin", "admin@filmcraft.app", pass);
        }
        let mut registry = LocalRegistry::default();
        registry.set_dir(data_dir);
        Ok(Self { portal, registry })
    }
}

struct HttpRequest {
    method: String,
    path: String,
    headers: BTreeMap<String, String>,
    body: Vec<u8>,
}

struct HttpResponse {
    status: u16,
    reason: &'static str,
    content_type: &'static str,
    body: Vec<u8>,
}

impl HttpResponse {
    fn json_val(status: u16, reason: &'static str, val: &Value) -> Self {
        Self {
            status,
            reason,
            content_type: "application/json; charset=utf-8",
            body: serde_json::to_vec(val).unwrap_or_else(|_| b"{}".to_vec()),
        }
    }

    fn json_raw(raw: String) -> Self {
        Self {
            status: 200,
            reason: "OK",
            content_type: "application/json; charset=utf-8",
            body: raw.into_bytes(),
        }
    }

    fn html(html: &'static str) -> Self {
        Self {
            status: 200,
            reason: "OK",
            content_type: "text/html; charset=utf-8",
            body: html.as_bytes().to_vec(),
        }
    }

    fn err(status: u16, reason: &'static str, msg: impl Into<String>) -> Self {
        Self::json_val(status, reason, &json!({ "error": msg.into() }))
    }

    fn map_ext_err(err: ExtensionError) -> Self {
        match err {
            ExtensionError::Security(msg) => Self::err(403, "Forbidden", msg),
            ExtensionError::Permission(msg) => Self::err(403, "Forbidden", msg.to_string()),
            ExtensionError::Package(msg) | ExtensionError::Registry(msg) => {
                Self::err(400, "Bad Request", msg)
            }
            ExtensionError::Manifest(e) => Self::err(400, "Bad Request", e.to_string()),
            ExtensionError::Compatibility(e) => Self::err(400, "Bad Request", e.to_string()),
            other => Self::err(500, "Internal Server Error", other.to_string()),
        }
    }
}

pub fn serve(listener: TcpListener, state: Arc<Mutex<PortalState>>) -> std::io::Result<()> {
    for stream in listener.incoming() {
        let Ok(stream) = stream else {
            continue;
        };
        let st = Arc::clone(&state);
        std::thread::spawn(move || {
            let _ = handle_connection(stream, &st);
        });
    }
    Ok(())
}

pub fn handle_connection(mut stream: TcpStream, state: &Arc<Mutex<PortalState>>) -> std::io::Result<()> {
    let req = match read_request(&stream) {
        Ok(r) => r,
        Err(resp) => return write_response(&mut stream, &resp),
    };
    let resp = dispatch(state, &req);
    write_response(&mut stream, &resp)
}

fn read_request(stream: &TcpStream) -> Result<HttpRequest, HttpResponse> {
    let mut reader = BufReader::new(stream);
    let mut first_line = String::new();
    let n = reader
        .read_line(&mut first_line)
        .map_err(|e| HttpResponse::err(400, "Bad Request", e.to_string()))?;
    if n == 0 {
        return Err(HttpResponse::err(400, "Bad Request", "empty request"));
    }
    let mut parts = first_line.split_whitespace();
    let method = parts.next().unwrap_or("").to_ascii_uppercase();
    let raw_target = parts.next().unwrap_or("/");
    let path = raw_target.split('?').next().unwrap_or("/").to_string();

    let mut headers = BTreeMap::new();
    loop {
        let mut line = String::new();
        reader
            .read_line(&mut line)
            .map_err(|e| HttpResponse::err(400, "Bad Request", e.to_string()))?;
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed.is_empty() {
            break;
        }
        if let Some((k, v)) = trimmed.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        }
    }

    let len: usize = headers
        .get("content-length")
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    if len > MAX_HTTP_BODY_BYTES {
        return Err(HttpResponse::err(413, "Payload Too Large", "request body exceeds 32 MiB limit"));
    }
    let mut body = vec![0u8; len];
    if len > 0 {
        reader
            .read_exact(&mut body)
            .map_err(|e| HttpResponse::err(400, "Bad Request", e.to_string()))?;
    }
    Ok(HttpRequest { method, path, headers, body })
}

fn write_response(stream: &mut TcpStream, resp: &HttpResponse) -> std::io::Result<()> {
    let header = format!(
        "HTTP/1.1 {} {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\nX-Content-Type-Options: nosniff\r\n\r\n",
        resp.status,
        resp.reason,
        resp.content_type,
        resp.body.len()
    );
    stream.write_all(header.as_bytes())?;
    stream.write_all(&resp.body)?;
    stream.flush()
}

fn bearer_token(req: &HttpRequest) -> Option<&str> {
    let raw = req.headers.get("authorization")?;
    raw.strip_prefix("Bearer ").or_else(|| raw.strip_prefix("bearer "))
}

fn parse_json_body<T: for<'de> Deserialize<'de>>(req: &HttpRequest) -> Result<T, HttpResponse> {
    serde_json::from_slice(&req.body).map_err(|e| HttpResponse::err(400, "Bad Request", format!("invalid JSON: {e}")))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct LoginPayload {
    username_or_email: String,
    password: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DraftUploadPayload {
    fcex_base64: String,
    #[serde(default)]
    submission_id: Option<String>,
    #[serde(default)]
    description_override: Option<String>,
    #[serde(default)]
    features: Vec<String>,
    #[serde(default)]
    changelog: String,
    #[serde(default)]
    screenshots: Vec<ScreenshotEntry>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ApprovePayload {
    #[serde(default)]
    verified_developer: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RejectPayload {
    reason: String,
}

fn dispatch(state: &Arc<Mutex<PortalState>>, req: &HttpRequest) -> HttpResponse {
    match (req.method.as_str(), req.path.as_str()) {
        ("GET", "/") => HttpResponse::html(PORTAL_HTML),
        ("GET", "/api/health") => HttpResponse::json_val(200, "OK", &json!({ "status": "ok", "service": "filmcraft-ext-portal" })),
        ("GET", "/api/marketplace/catalog.json") => handle_public_catalog(state),
        ("POST", "/api/auth/register") => handle_register(state, req),
        ("POST", "/api/auth/login") => handle_login(state, req),
        ("GET", "/api/auth/me") => handle_me(state, req),
        ("POST", "/api/submissions/draft") => handle_upload_draft(state, req),
        ("GET", "/api/submissions/mine") => handle_my_submissions(state, req),
        ("GET", "/api/admin/queue") => handle_admin_queue(state, req),
        _ => dispatch_dynamic(state, req),
    }
}

fn dispatch_dynamic(state: &Arc<Mutex<PortalState>>, req: &HttpRequest) -> HttpResponse {
    if req.method == "POST"
        && let Some(rest) = req.path.strip_prefix("/api/submissions/")
    {
        if let Some(id) = rest.strip_suffix("/submit") {
            return handle_submit_review(state, req, id);
        }
        if let Some(id) = rest.strip_suffix("/publish") {
            return handle_publish(state, req, id);
        }
    }
    if req.method == "POST"
        && let Some(rest) = req.path.strip_prefix("/api/admin/submissions/")
    {
        if let Some(id) = rest.strip_suffix("/review") {
            return handle_admin_review(state, req, id);
        }
        if let Some(id) = rest.strip_suffix("/approve") {
            return handle_admin_approve(state, req, id);
        }
        if let Some(id) = rest.strip_suffix("/reject") {
            return handle_admin_reject(state, req, id);
        }
    }
    HttpResponse::err(404, "Not Found", format!("unknown route {} {}", req.method, req.path))
}

fn lock_state(state: &Arc<Mutex<PortalState>>) -> Result<std::sync::MutexGuard<'_, PortalState>, HttpResponse> {
    state
        .lock()
        .map_err(|_| HttpResponse::err(500, "Internal Server Error", "portal state lock poisoned"))
}

fn handle_public_catalog(state: &Arc<Mutex<PortalState>>) -> HttpResponse {
    let Ok(st) = lock_state(state) else {
        return HttpResponse::err(500, "Internal Server Error", "lock failed");
    };
    match st.registry.export_public_catalog_json() {
        Ok(raw) => HttpResponse::json_raw(raw),
        Err(e) => HttpResponse::map_ext_err(e),
    }
}

fn handle_register(state: &Arc<Mutex<PortalState>>, req: &HttpRequest) -> HttpResponse {
    let payload: RegisterDeveloperRequest = match parse_json_body(req) {
        Ok(p) => p,
        Err(e) => return e,
    };
    let mut st = match lock_state(state) {
        Ok(s) => s,
        Err(e) => return e,
    };
    match st.portal.register_developer(payload) {
        Ok(acc) => HttpResponse::json_val(201, "Created", &serde_json::to_value(acc).unwrap_or_default()),
        Err(e) => HttpResponse::map_ext_err(e),
    }
}

fn handle_login(state: &Arc<Mutex<PortalState>>, req: &HttpRequest) -> HttpResponse {
    let payload: LoginPayload = match parse_json_body(req) {
        Ok(p) => p,
        Err(e) => return e,
    };
    let mut st = match lock_state(state) {
        Ok(s) => s,
        Err(e) => return e,
    };
    match st.portal.login(&payload.username_or_email, &payload.password) {
        Ok(sess) => HttpResponse::json_val(200, "OK", &serde_json::to_value(sess).unwrap_or_default()),
        Err(_) => HttpResponse::err(401, "Unauthorized", "invalid username or password"),
    }
}

fn handle_me(state: &Arc<Mutex<PortalState>>, req: &HttpRequest) -> HttpResponse {
    let Some(tok) = bearer_token(req) else {
        return HttpResponse::err(401, "Unauthorized", "missing Bearer token");
    };
    let st = match lock_state(state) {
        Ok(s) => s,
        Err(e) => return e,
    };
    match st.portal.authenticate(tok) {
        Ok(acc) => HttpResponse::json_val(200, "OK", &serde_json::to_value(acc).unwrap_or_default()),
        Err(e) => HttpResponse::err(401, "Unauthorized", e.to_string()),
    }
}

fn handle_upload_draft(state: &Arc<Mutex<PortalState>>, req: &HttpRequest) -> HttpResponse {
    let Some(tok) = bearer_token(req) else {
        return HttpResponse::err(401, "Unauthorized", "authentication required");
    };
    let payload: DraftUploadPayload = match parse_json_body(req) {
        Ok(p) => p,
        Err(e) => return e,
    };
    let bytes = match decode_base64(&payload.fcex_base64) {
        Ok(b) => b,
        Err(msg) => return HttpResponse::err(400, "Bad Request", msg),
    };
    let meta = DraftMetadata {
        submission_id: payload.submission_id,
        description_override: payload.description_override,
        features: payload.features,
        changelog: payload.changelog,
        screenshots: payload.screenshots,
    };
    let mut st = match lock_state(state) {
        Ok(s) => s,
        Err(e) => return e,
    };
    let PortalState { portal, registry } = &mut *st;
    match portal.create_or_update_draft(tok, &bytes, meta, registry) {
        Ok(sub) => HttpResponse::json_val(201, "Created", &serde_json::to_value(sub).unwrap_or_default()),
        Err(e) => HttpResponse::map_ext_err(e),
    }
}

fn handle_my_submissions(state: &Arc<Mutex<PortalState>>, req: &HttpRequest) -> HttpResponse {
    let Some(tok) = bearer_token(req) else {
        return HttpResponse::err(401, "Unauthorized", "authentication required");
    };
    let st = match lock_state(state) {
        Ok(s) => s,
        Err(e) => return e,
    };
    match st.portal.list_submissions_for_developer(tok) {
        Ok(list) => HttpResponse::json_val(200, "OK", &serde_json::to_value(list).unwrap_or_default()),
        Err(e) => HttpResponse::map_ext_err(e),
    }
}

fn handle_submit_review(state: &Arc<Mutex<PortalState>>, req: &HttpRequest, id: &str) -> HttpResponse {
    let Some(tok) = bearer_token(req) else {
        return HttpResponse::err(401, "Unauthorized", "authentication required");
    };
    let mut st = match lock_state(state) {
        Ok(s) => s,
        Err(e) => return e,
    };
    let PortalState { portal, registry } = &mut *st;
    match portal.submit_for_review(tok, id, registry) {
        Ok(sub) => HttpResponse::json_val(200, "OK", &serde_json::to_value(sub).unwrap_or_default()),
        Err(e) => HttpResponse::map_ext_err(e),
    }
}

fn handle_admin_queue(state: &Arc<Mutex<PortalState>>, req: &HttpRequest) -> HttpResponse {
    let Some(tok) = bearer_token(req) else {
        return HttpResponse::err(401, "Unauthorized", "authentication required");
    };
    let st = match lock_state(state) {
        Ok(s) => s,
        Err(e) => return e,
    };
    match st.portal.list_review_queue(tok) {
        Ok(list) => HttpResponse::json_val(200, "OK", &serde_json::to_value(list).unwrap_or_default()),
        Err(e) => HttpResponse::map_ext_err(e),
    }
}

fn handle_admin_review(state: &Arc<Mutex<PortalState>>, req: &HttpRequest, id: &str) -> HttpResponse {
    let Some(tok) = bearer_token(req) else {
        return HttpResponse::err(401, "Unauthorized", "authentication required");
    };
    let mut st = match lock_state(state) {
        Ok(s) => s,
        Err(e) => return e,
    };
    match st.portal.begin_review(tok, id) {
        Ok(sub) => HttpResponse::json_val(200, "OK", &serde_json::to_value(sub).unwrap_or_default()),
        Err(e) => HttpResponse::map_ext_err(e),
    }
}

fn handle_admin_approve(state: &Arc<Mutex<PortalState>>, req: &HttpRequest, id: &str) -> HttpResponse {
    let Some(tok) = bearer_token(req) else {
        return HttpResponse::err(401, "Unauthorized", "authentication required");
    };
    let payload: ApprovePayload = if req.body.is_empty() {
        ApprovePayload { verified_developer: true }
    } else {
        match parse_json_body(req) {
            Ok(p) => p,
            Err(e) => return e,
        }
    };
    let mut st = match lock_state(state) {
        Ok(s) => s,
        Err(e) => return e,
    };
    let PortalState { portal, registry } = &mut *st;
    match portal.approve_submission(tok, id, payload.verified_developer, registry) {
        Ok(sub) => HttpResponse::json_val(200, "OK", &serde_json::to_value(sub).unwrap_or_default()),
        Err(e) => HttpResponse::map_ext_err(e),
    }
}

fn handle_admin_reject(state: &Arc<Mutex<PortalState>>, req: &HttpRequest, id: &str) -> HttpResponse {
    let Some(tok) = bearer_token(req) else {
        return HttpResponse::err(401, "Unauthorized", "authentication required");
    };
    let payload: RejectPayload = match parse_json_body(req) {
        Ok(p) => p,
        Err(e) => return e,
    };
    let mut st = match lock_state(state) {
        Ok(s) => s,
        Err(e) => return e,
    };
    match st.portal.reject_submission(tok, id, &payload.reason) {
        Ok(sub) => HttpResponse::json_val(200, "OK", &serde_json::to_value(sub).unwrap_or_default()),
        Err(e) => HttpResponse::map_ext_err(e),
    }
}

fn handle_publish(state: &Arc<Mutex<PortalState>>, req: &HttpRequest, id: &str) -> HttpResponse {
    let Some(tok) = bearer_token(req) else {
        return HttpResponse::err(401, "Unauthorized", "authentication required");
    };
    let mut st = match lock_state(state) {
        Ok(s) => s,
        Err(e) => return e,
    };
    let PortalState { portal, registry } = &mut *st;
    match portal.publish_submission(tok, id, registry) {
        Ok(published) => HttpResponse::json_val(200, "OK", &serde_json::to_value(published).unwrap_or_default()),
        Err(e) => HttpResponse::map_ext_err(e),
    }
}

pub fn decode_base64(input: &str) -> Result<Vec<u8>, String> {
    let cleaned: Vec<u8> = input.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    if !cleaned.len().is_multiple_of(4) {
        return Err("invalid base64 length".into());
    }
    let mut out = Vec::with_capacity((cleaned.len() / 4) * 3);
    for chunk in cleaned.chunks_exact(4) {
        let mut vals = [0u8; 4];
        let mut pad = 0;
        for (i, &b) in chunk.iter().enumerate() {
            vals[i] = match b {
                b'A'..=b'Z' => b - b'A',
                b'a'..=b'z' => b - b'a' + 26,
                b'0'..=b'9' => b - b'0' + 52,
                b'+' => 62,
                b'/' => 63,
                b'=' if i >= 2 => {
                    pad += 1;
                    0
                }
                _ => return Err("invalid base64 character".into()),
            };
        }
        out.push((vals[0] << 2) | (vals[1] >> 4));
        if pad < 2 && chunk[2] != b'=' {
            out.push((vals[1] << 4) | (vals[2] >> 2));
        }
        if pad == 0 && chunk[3] != b'=' {
            out.push((vals[2] << 6) | vals[3]);
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::net::{TcpListener, TcpStream};

    use filmcraft_extension_api::{
        ApiRange, DeveloperInfo, ExtensionCategory, ExtensionManifest, Permission,
    };
    use filmcraft_extensions::package::pack_extension;

    use super::*;

    fn b64(bytes: &[u8]) -> String {
        const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut out = String::new();
        for c in bytes.chunks(3) {
            let b0 = c[0];
            let b1 = if c.len() > 1 { c[1] } else { 0 };
            let b2 = if c.len() > 2 { c[2] } else { 0 };
            out.push(TABLE[(b0 >> 2) as usize] as char);
            out.push(TABLE[(((b0 & 0x03) << 4) | (b1 >> 4)) as usize] as char);
            out.push(if c.len() > 1 { TABLE[(((b1 & 0x0f) << 2) | (b2 >> 6)) as usize] as char } else { '=' });
            out.push(if c.len() > 2 { TABLE[(b2 & 0x3f) as usize] as char } else { '=' });
        }
        out
    }

    fn http_call(addr: std::net::SocketAddr, method: &str, path: &str, token: Option<&str>, body: Option<&Value>) -> (u16, Value) {
        let mut stream = TcpStream::connect(addr).unwrap();
        let body_bytes = body.map(|v| serde_json::to_vec(v).unwrap()).unwrap_or_default();
        let auth = token.map(|t| format!("Authorization: Bearer {t}\r\n")).unwrap_or_default();
        let req = format!(
            "{method} {path} HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nContent-Length: {}\r\n{auth}Connection: close\r\n\r\n",
            body_bytes.len()
        );
        stream.write_all(req.as_bytes()).unwrap();
        stream.write_all(&body_bytes).unwrap();
        let mut raw = String::new();
        stream.read_to_string(&mut raw).unwrap();
        let (head, tail) = raw.split_once("\r\n\r\n").unwrap();
        let code: u16 = head.lines().next().unwrap().split_whitespace().nth(1).unwrap().parse().unwrap();
        let parsed = serde_json::from_str(tail).unwrap_or(Value::Null);
        (code, parsed)
    }

    fn sample_fcex_bytes(dir: &Path) -> Vec<u8> {
        let src = dir.join("sample_src");
        std::fs::create_dir_all(&src).unwrap();
        let ep = if cfg!(windows) { "ext.exe" } else { "ext" };
        std::fs::write(src.join(ep), b"MZstub").unwrap();
        let m = ExtensionManifest {
            schema_version: 1,
            id: "com.portal.test".into(),
            name: "Portal Verified Ext".into(),
            version: "1.0.0".into(),
            description: "Published through the portal HTTP server".into(),
            features: vec!["Server tested".into()],
            developer: DeveloperInfo { name: "Portal Dev".into(), url: None, email: None, verified: false },
            categories: vec![ExtensionCategory::Utility],
            api_version: ApiRange { min: "1.0.0".into(), max: None },
            icon: None,
            screenshots: Vec::new(),
            entrypoints: [(std::env::consts::OS.into(), ep.into())].into_iter().collect(),
            args: Vec::new(),
            permissions: vec![Permission::UiPanel],
            panels: Vec::new(),
            commands: Vec::new(),
            settings: Vec::new(),
            license: "MIT".into(),
            homepage: Some("https://example.com".into()),
            repository: None,
        };
        std::fs::write(src.join("manifest.json"), serde_json::to_vec_pretty(&m).unwrap()).unwrap();
        let out = dir.join("sample.fcex");
        pack_extension(&src, &out).unwrap();
        std::fs::read(out).unwrap()
    }

    #[test]
    fn http_portal_auth_review_rejection_and_approval_flow() {
        let tmp = tempfile::tempdir().unwrap();
        let state = Arc::new(Mutex::new(PortalState::open(tmp.path(), Some("adminpass123")).unwrap()));
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let st_bg = Arc::clone(&state);
        std::thread::spawn(move || { let _ = serve(listener, st_bg); });

        // Register & login developer
        let (c, _) = http_call(addr, "POST", "/api/auth/register", None, Some(&json!({
            "username": "webdev",
            "displayName": "Web Dev",
            "email": "webdev@example.com",
            "password": "devpassword123"
        })));
        assert_eq!(c, 201);
        let (c, login) = http_call(addr, "POST", "/api/auth/login", None, Some(&json!({
            "usernameOrEmail": "webdev",
            "password": "devpassword123"
        })));
        assert_eq!(c, 200);
        let dev_tok = login["token"].as_str().unwrap();

        let (c, admin_login) = http_call(addr, "POST", "/api/auth/login", None, Some(&json!({
            "usernameOrEmail": "portal-admin",
            "password": "adminpass123"
        })));
        assert_eq!(c, 200);
        let admin_tok = admin_login["token"].as_str().unwrap();

        let fcex = b64(&sample_fcex_bytes(tmp.path()));

        // Unauthenticated draft fails with 401
        let (c, _) = http_call(addr, "POST", "/api/submissions/draft", None, Some(&json!({ "fcexBase64": fcex })));
        assert_eq!(c, 401);

        // Authenticated draft upload succeeds
        let (c, draft) = http_call(addr, "POST", "/api/submissions/draft", Some(dev_tok), Some(&json!({
            "fcexBase64": fcex,
            "changelog": "HTTP portal test"
        })));
        assert_eq!(c, 201);
        let sub_id = draft["id"].as_str().unwrap();

        // Bypass publish before approval -> 403 Forbidden
        let (c, _) = http_call(addr, "POST", &format!("/api/submissions/{sub_id}/publish"), Some(dev_tok), None);
        assert_eq!(c, 403);

        // Developer submits -> non-admin cannot review/approve -> public catalog stays empty
        let (c, _) = http_call(addr, "POST", &format!("/api/submissions/{sub_id}/submit"), Some(dev_tok), None);
        assert_eq!(c, 200);
        let (c, _) = http_call(addr, "POST", &format!("/api/admin/submissions/{sub_id}/approve"), Some(dev_tok), None);
        assert_eq!(c, 403);
        let (_, cat) = http_call(addr, "GET", "/api/marketplace/catalog.json", None, None);
        assert_eq!(cat["listings"].as_array().unwrap().len(), 0);

        // Admin rejects first -> still hidden
        let (c, rej) = http_call(addr, "POST", &format!("/api/admin/submissions/{sub_id}/reject"), Some(admin_tok), Some(&json!({
            "reason": "Need demo clip"
        })));
        assert_eq!(c, 200);
        assert_eq!(rej["status"], "rejected");
        assert_eq!(rej["rejectionReason"], "Need demo clip");

        // Resubmit -> Admin approves -> Publish -> Public catalog now lists it!
        assert_eq!(http_call(addr, "POST", &format!("/api/submissions/{sub_id}/submit"), Some(dev_tok), None).0, 200);
        assert_eq!(http_call(addr, "POST", &format!("/api/admin/submissions/{sub_id}/approve"), Some(admin_tok), None).0, 200);
        assert_eq!(http_call(addr, "POST", &format!("/api/submissions/{sub_id}/publish"), Some(dev_tok), None).0, 200);

        let (c, cat) = http_call(addr, "GET", "/api/marketplace/catalog.json", None, None);
        assert_eq!(c, 200);
        let list = cat["listings"].as_array().unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0]["manifest"]["id"], "com.portal.test");
    }
}
