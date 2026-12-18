//! Android/Desktop encrypted remote client, candidate IPv4 prober, QR luma decoder,
//! and local loopback HTTP/SSE/WebSocket route proxy for accessing remote PC SillyTavern
//! instances directly inside the app WebView without launching an external browser.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream, ToSocketAddrs};
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use std::thread;
use std::time::{Duration, Instant};

use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use base64::Engine;
use ed25519_dalek::SigningKey;
use rand_core::OsRng;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::error::{CoreError, ErrorCode};
use crate::pairing::{
    create_pairing_claim_with_fingerprint, pubkey_fingerprint,
    sign_auth_challenge_with_fingerprint, ActiveSession, AuthChallenge, PairingInvitation,
};
use crate::tunnel::EncryptedStream;

const MAX_UPLOAD_BYTES: usize = 100 * 1024 * 1024; // 100 MB for character cards / media

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeviceIdentity {
    pub device_id: String,
    pub public_key_base64: String,
    pub secret_key_base64: String,
    pub fingerprint: String,
}

pub fn generate_device_identity() -> DeviceIdentity {
    let signing = SigningKey::generate(&mut OsRng);
    let pub_b64 = BASE64_STANDARD.encode(signing.verifying_key().to_bytes());
    let sec_b64 = BASE64_STANDARD.encode(signing.to_bytes());
    let fp = pubkey_fingerprint(&pub_b64);
    DeviceIdentity {
        device_id: format!("dev-{fp}"),
        public_key_base64: pub_b64,
        secret_key_base64: sec_b64,
        fingerprint: fp,
    }
}

/// Decodes the first QR code found in an 8-bit grayscale (Y-plane) image buffer.
pub fn decode_qr_luma(width: usize, height: usize, luma: &[u8]) -> Option<String> {
    if width == 0 || height == 0 || luma.len() < width.saturating_mul(height) {
        return None;
    }
    let mut img =
        rqrr::PreparedImage::prepare_from_greyscale(width, height, |x, y| luma[y * width + x]);
    let grids = img.detect_grids();
    for grid in grids {
        if let Ok((_meta, content)) = grid.decode() {
            if !content.is_empty() {
                return Some(content);
            }
        }
    }
    None
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProbeResult {
    pub addr: String,
    pub rtt_ms: u64,
    pub host_id: String,
    pub host_name: String,
    pub public_key_base64: String,
    pub fingerprint: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RemoteRouteTarget {
    pub host_id: String,
    pub addr: String,
    pub host_public_key_base64: String,
    pub env_id: String,
    pub device_id: String,
    pub device_secret_base64: String,
    pub machine_fingerprint: String,
}

#[derive(Debug, Clone)]
struct CachedSession {
    token: String,
    expires_at_unix: u64,
}

static SESSION_CACHE: OnceLock<Mutex<HashMap<String, CachedSession>>> = OnceLock::new();
static LOCAL_PROXY: OnceLock<Arc<LocalRouteProxy>> = OnceLock::new();

fn session_cache() -> &'static Mutex<HashMap<String, CachedSession>> {
    SESSION_CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn cache_key(host_pubkey: &str, device_id: &str) -> String {
    format!("{host_pubkey}::{device_id}")
}

fn now_unix() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn connect_tcp_timeout(addr: &str, timeout: Duration) -> Result<TcpStream, CoreError> {
    let sock_addr: SocketAddr = addr
        .to_socket_addrs()
        .map_err(|e| CoreError::new(ErrorCode::IoError, format!("地址格式无效 ({addr}): {e}")))?
        .next()
        .ok_or_else(|| CoreError::new(ErrorCode::IoError, format!("无法解析地址: {addr}")))?;
    let stream = TcpStream::connect_timeout(&sock_addr, timeout)
        .map_err(|e| CoreError::new(ErrorCode::IoError, format!("无法连接电脑 ({addr}): {e}")))?;
    let _ = stream.set_nodelay(true);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(20)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(15)));
    Ok(stream)
}

/// Sends a single JSON HTTP/1.1 request over a 1-RTT encrypted tunnel and returns `(status, json)`.
#[allow(clippy::too_many_arguments)]
pub fn encrypted_json_request(
    addr: &str,
    expected_host_pubkey: Option<&str>,
    method: &str,
    path: &str,
    session_token: Option<&str>,
    body: Option<&str>,
    connect_timeout: Duration,
    read_timeout: Duration,
) -> Result<(u16, Value), CoreError> {
    let sock = connect_tcp_timeout(addr, connect_timeout)?;
    let _ = sock.set_read_timeout(Some(read_timeout));
    let mut tun = EncryptedStream::client_handshake(sock, expected_host_pubkey)?;

    let body_bytes = body.unwrap_or("").as_bytes();
    let mut req = format!(
        "{method} {path} HTTP/1.1\r\nHost: {addr}\r\nX-Tavern-Client: android-apk\r\nConnection: close\r\n"
    );
    if let Some(tok) = session_token {
        if !tok.is_empty() {
            req.push_str(&format!("X-Tavern-Session: {tok}\r\n"));
        }
    }
    if method == "POST" || !body_bytes.is_empty() {
        req.push_str("Content-Type: application/json; charset=utf-8\r\n");
        req.push_str(&format!("Content-Length: {}\r\n", body_bytes.len()));
    }
    req.push_str("\r\n");

    tun.write_all(req.as_bytes())
        .and_then(|_| {
            if !body_bytes.is_empty() {
                tun.write_all(body_bytes)?;
            }
            tun.flush()
        })
        .map_err(|e| CoreError::new(ErrorCode::IoError, format!("发送加密请求失败: {e}")))?;

    let mut resp_bytes = Vec::new();
    tun.read_to_end(&mut resp_bytes)
        .map_err(|e| CoreError::new(ErrorCode::IoError, format!("读取加密响应失败: {e}")))?;

    let (status, resp_body) = parse_http_response_bytes(&resp_bytes)?;
    let val: Value = serde_json::from_slice(resp_body).unwrap_or_else(|_| {
        json!({
            "ok": false,
            "error": { "code": "INVALID_JSON", "message": String::from_utf8_lossy(resp_body) }
        })
    });
    Ok((status, val))
}

fn parse_http_response_bytes(raw: &[u8]) -> Result<(u16, &[u8]), CoreError> {
    let sep = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or_else(|| CoreError::new(ErrorCode::IoError, "远程响应缺少 HTTP 头结束标记"))?;
    let head_str = String::from_utf8_lossy(&raw[..sep]);
    let status = head_str
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|s| s.parse::<u16>().ok())
        .ok_or_else(|| CoreError::new(ErrorCode::IoError, "远程响应状态行无效"))?;
    Ok((status, &raw[sep + 4..]))
}

fn unwrap_api_json(status: u16, val: Value) -> Result<Value, CoreError> {
    if val.get("ok").and_then(Value::as_bool) == Some(true) {
        return Ok(val.get("data").cloned().unwrap_or(Value::Null));
    }
    let code_str = val
        .pointer("/error/code")
        .and_then(Value::as_str)
        .unwrap_or("IO_ERROR");
    let code: ErrorCode =
        serde_json::from_value(Value::String(code_str.to_string())).unwrap_or(ErrorCode::IoError);
    let msg = val
        .pointer("/error/message")
        .and_then(Value::as_str)
        .map(str::to_string)
        .unwrap_or_else(|| format!("远程请求失败（HTTP {status}）"));
    Err(CoreError::new(code, msg))
}

/// Concurrently probes all candidate IPv4:port endpoints over the encrypted tunnel,
/// pinning the host public key if provided, and returns reachable addresses sorted by RTT.
pub fn probe_candidate_addrs(
    candidates: &[String],
    expected_host_pubkey: Option<&str>,
) -> Vec<ProbeResult> {
    let mut unique = Vec::new();
    for c in candidates {
        let trimmed = c.trim();
        if !trimmed.is_empty() && !unique.iter().any(|u: &String| u == trimmed) {
            unique.push(trimmed.to_string());
        }
    }
    let expected = expected_host_pubkey.map(str::to_string);
    let mut handles = Vec::new();
    for addr in unique {
        let exp = expected.clone();
        handles.push(thread::spawn(move || -> Option<ProbeResult> {
            let start = Instant::now();
            let (status, val) = encrypted_json_request(
                &addr,
                exp.as_deref(),
                "GET",
                "/lan/v1/host-identity",
                None,
                None,
                Duration::from_millis(1800),
                Duration::from_millis(2500),
            )
            .ok()?;
            let data = unwrap_api_json(status, val).ok()?;
            Some(ProbeResult {
                addr,
                rtt_ms: start.elapsed().as_millis() as u64,
                host_id: data.get("host_id")?.as_str()?.to_string(),
                host_name: data.get("host_name")?.as_str()?.to_string(),
                public_key_base64: data.get("public_key_base64")?.as_str()?.to_string(),
                fingerprint: data.get("fingerprint")?.as_str()?.to_string(),
            })
        }));
    }
    let mut results = Vec::new();
    for h in handles {
        if let Ok(Some(item)) = h.join() {
            results.push(item);
        }
    }
    results.sort_by_key(|r| r.rtt_ms);
    results
}

/// Step 1 of two-step QR pairing over encrypted tunnel: probes candidates and submits signed claim.
pub fn submit_qr_pairing(
    invite: &PairingInvitation,
    device_id: &str,
    device_name: &str,
    device_secret_b64: &str,
    machine_fingerprint: &str,
) -> Result<Value, CoreError> {
    let mut candidates = invite.candidate_addrs.clone();
    if !invite.lan_addr.is_empty() && !candidates.iter().any(|c| c == &invite.lan_addr) {
        candidates.insert(0, invite.lan_addr.clone());
    }
    let reachable = probe_candidate_addrs(&candidates, Some(&invite.host_public_key_base64));
    let chosen = reachable.first().ok_or_else(|| {
        CoreError::new(
            ErrorCode::IoError,
            "无法连接到电脑，请确认手机与电脑在同一热点或局域网，且 Windows 防火墙已放行",
        )
    })?;

    let claim = create_pairing_claim_with_fingerprint(
        invite,
        device_id,
        device_name,
        machine_fingerprint,
        device_secret_b64,
    )?;
    let body = serde_json::to_string(&claim)
        .map_err(|e| CoreError::new(ErrorCode::InvalidJson, e.to_string()))?;
    let (status, val) = encrypted_json_request(
        &chosen.addr,
        Some(&invite.host_public_key_base64),
        "POST",
        "/lan/v1/pairing/request",
        None,
        Some(&body),
        Duration::from_secs(5),
        Duration::from_secs(10),
    )?;
    let req_data = unwrap_api_json(status, val)?;
    let reachable_addrs: Vec<String> = reachable.iter().map(|r| r.addr.clone()).collect();
    Ok(json!({
        "host_id": invite.host_id,
        "host_name": chosen.host_name,
        "host_public_key_base64": invite.host_public_key_base64,
        "host_fingerprint": invite.host_fingerprint,
        "selected_addr": chosen.addr,
        "reachable_addrs": reachable_addrs,
        "candidate_addrs": candidates,
        "pending_request": req_data,
    }))
}

pub fn query_pairing_status(
    addr: &str,
    expected_host_pubkey: &str,
    device_id: &str,
    machine_fingerprint: &str,
) -> Result<Value, CoreError> {
    let body = json!({
        "device_id": device_id,
        "machine_fingerprint": machine_fingerprint,
    })
    .to_string();
    let (status, val) = encrypted_json_request(
        addr,
        Some(expected_host_pubkey),
        "POST",
        "/lan/v1/pairing/status",
        None,
        Some(&body),
        Duration::from_millis(2500),
        Duration::from_secs(5),
    )?;
    unwrap_api_json(status, val)
}

pub fn get_or_refresh_session(
    addr: &str,
    host_pubkey: &str,
    device_id: &str,
    device_secret_b64: &str,
    machine_fingerprint: &str,
    force_refresh: bool,
) -> Result<String, CoreError> {
    let key = cache_key(host_pubkey, device_id);
    if !force_refresh {
        if let Some(cached) = session_cache().lock().unwrap().get(&key) {
            if now_unix() + 30 < cached.expires_at_unix {
                return Ok(cached.token.clone());
            }
        }
    }

    let ch_body = json!({ "device_id": device_id }).to_string();
    let (st1, v1) = encrypted_json_request(
        addr,
        Some(host_pubkey),
        "POST",
        "/lan/v1/auth/challenge",
        None,
        Some(&ch_body),
        Duration::from_secs(4),
        Duration::from_secs(8),
    )?;
    let ch_data = unwrap_api_json(st1, v1)?;
    let challenge: AuthChallenge = serde_json::from_value(ch_data)
        .map_err(|e| CoreError::new(ErrorCode::InvalidJson, format!("解析认证挑战失败: {e}")))?;

    let resp =
        sign_auth_challenge_with_fingerprint(&challenge, machine_fingerprint, device_secret_b64)?;
    let resp_body = serde_json::to_string(&resp)
        .map_err(|e| CoreError::new(ErrorCode::InvalidJson, e.to_string()))?;
    let (st2, v2) = encrypted_json_request(
        addr,
        Some(host_pubkey),
        "POST",
        "/lan/v1/auth/verify",
        None,
        Some(&resp_body),
        Duration::from_secs(4),
        Duration::from_secs(8),
    )?;
    let sess_data = unwrap_api_json(st2, v2)?;
    let session: ActiveSession = serde_json::from_value(sess_data)
        .map_err(|e| CoreError::new(ErrorCode::InvalidJson, format!("解析远程会话失败: {e}")))?;

    session_cache().lock().unwrap().insert(
        key,
        CachedSession {
            token: session.session_token.clone(),
            expires_at_unix: session.expires_at_unix,
        },
    );
    Ok(session.session_token)
}

#[allow(clippy::too_many_arguments)]
fn authed_json_call(
    addr: &str,
    host_pubkey: &str,
    device_id: &str,
    device_secret_b64: &str,
    machine_fingerprint: &str,
    method: &str,
    path: &str,
    body: Option<&str>,
    read_timeout: Duration,
) -> Result<Value, CoreError> {
    for attempt in 0..2 {
        let token = get_or_refresh_session(
            addr,
            host_pubkey,
            device_id,
            device_secret_b64,
            machine_fingerprint,
            attempt > 0,
        )?;
        let (status, val) = encrypted_json_request(
            addr,
            Some(host_pubkey),
            method,
            path,
            Some(&token),
            body,
            Duration::from_secs(4),
            read_timeout,
        )?;
        if (status == 401 || status == 403) && attempt == 0 {
            let code_str = val
                .pointer("/error/code")
                .and_then(Value::as_str)
                .unwrap_or("");
            if matches!(code_str, "CHALLENGE_EXPIRED" | "DEVICE_NOT_PAIRED") {
                continue;
            }
        }
        return unwrap_api_json(status, val);
    }
    Err(CoreError::new(
        ErrorCode::ChallengeExpired,
        "远程会话认证重试失败",
    ))
}

pub fn fetch_remote_environments(
    addr: &str,
    host_pubkey: &str,
    device_id: &str,
    device_secret_b64: &str,
    machine_fingerprint: &str,
) -> Result<Value, CoreError> {
    authed_json_call(
        addr,
        host_pubkey,
        device_id,
        device_secret_b64,
        machine_fingerprint,
        "GET",
        "/lan/v1/environments",
        None,
        Duration::from_secs(10),
    )
}

pub fn control_remote_environment(
    addr: &str,
    host_pubkey: &str,
    device_id: &str,
    device_secret_b64: &str,
    machine_fingerprint: &str,
    env_id: &str,
    action: &str,
) -> Result<Value, CoreError> {
    if action != "start" && action != "stop" {
        return Err(CoreError::new(
            ErrorCode::PermissionDenied,
            "仅允许远程执行启动或停止酒馆操作",
        ));
    }
    let path = format!("/lan/v1/admin/environments/{env_id}/{action}");
    authed_json_call(
        addr,
        host_pubkey,
        device_id,
        device_secret_b64,
        machine_fingerprint,
        "POST",
        &path,
        Some("{}"),
        Duration::from_secs(160),
    )
}

/// Local loopback reverse proxy (`127.0.0.1:<port>`) used by the Android WebView to access
/// remote desktop SillyTavern instances transparently over the encrypted LAN tunnel.
pub struct LocalRouteProxy {
    port: u16,
    routes: RwLock<HashMap<String, RemoteRouteTarget>>,
    last_host: RwLock<Option<String>>,
}

impl LocalRouteProxy {
    pub fn global() -> Result<Arc<Self>, CoreError> {
        if let Some(existing) = LOCAL_PROXY.get() {
            return Ok(Arc::clone(existing));
        }
        let listener = TcpListener::bind("127.0.0.1:0").map_err(|e| {
            CoreError::new(ErrorCode::IoError, format!("无法启动本地路由代理: {e}"))
        })?;
        let port = listener
            .local_addr()
            .map_err(|e| CoreError::new(ErrorCode::IoError, e.to_string()))?
            .port();
        let proxy = Arc::new(Self {
            port,
            routes: RwLock::new(HashMap::new()),
            last_host: RwLock::new(None),
        });
        let bg = Arc::clone(&proxy);
        thread::Builder::new()
            .name("tavern-local-route".to_string())
            .spawn(move || {
                for incoming in listener.incoming().flatten() {
                    let p = Arc::clone(&bg);
                    thread::spawn(move || {
                        let _ = incoming.set_nodelay(true);
                        handle_proxy_client(&p, incoming);
                    });
                }
            })
            .map_err(|e| CoreError::new(ErrorCode::IoError, format!("无法启动路由线程: {e}")))?;
        let _ = LOCAL_PROXY.set(Arc::clone(&proxy));
        Ok(Arc::clone(LOCAL_PROXY.get().unwrap()))
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    pub fn register_route(&self, target: RemoteRouteTarget) -> String {
        let short_host: String = target
            .host_id
            .chars()
            .filter(|c| c.is_ascii_alphanumeric())
            .take(12)
            .collect::<String>()
            .to_ascii_lowercase();
        let safe_env: String = target
            .env_id
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == '-')
            .take(32)
            .collect::<String>()
            .to_ascii_lowercase();
        let hostname = format!(
            "remote-{}-{}.localhost",
            if short_host.is_empty() {
                "pc"
            } else {
                &short_host
            },
            if safe_env.is_empty() { "st" } else { &safe_env }
        );
        self.routes
            .write()
            .unwrap()
            .insert(hostname.clone(), target);
        *self.last_host.write().unwrap() = Some(hostname.clone());
        format!("http://{hostname}:{}", self.port)
    }

    fn resolve_target(&self, host_header: &str) -> Option<RemoteRouteTarget> {
        let host_only = host_header
            .split(':')
            .next()
            .unwrap_or(host_header)
            .trim()
            .to_ascii_lowercase();
        let guard = self.routes.read().unwrap();
        if let Some(t) = guard.get(&host_only) {
            return Some(t.clone());
        }
        let last = self.last_host.read().unwrap();
        last.as_ref().and_then(|k| guard.get(k).cloned())
    }
}

fn write_proxy_error(stream: &mut TcpStream, status: u16, msg: &str) {
    let body = format!(
        "<!doctype html><meta charset=\"utf-8\"><title>连接中断</title><body style=\"font-family:sans-serif;padding:24px\"><h3>远程酒馆路由失败（HTTP {status}）</h3><p>{msg}</p></body>"
    );
    let head = format!(
        "HTTP/1.1 {status} Error\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(body.as_bytes());
    let _ = stream.flush();
}

fn handle_proxy_client(proxy: &LocalRouteProxy, mut client: TcpStream) {
    let _ = client.set_read_timeout(Some(Duration::from_secs(30)));
    let _ = client.set_write_timeout(Some(Duration::from_secs(60)));
    let Ok(cloned) = client.try_clone() else {
        return;
    };
    let mut reader = BufReader::new(cloned);

    let mut req_line = String::new();
    if reader.read_line(&mut req_line).unwrap_or(0) == 0 {
        return;
    }
    let parts: Vec<&str> = req_line.split_whitespace().collect();
    if parts.len() < 2 {
        return;
    }
    let method = parts[0].to_string();
    let raw_target = parts[1].to_string();

    let mut headers: Vec<(String, String)> = Vec::new();
    let mut host_header = String::new();
    let mut content_length: usize = 0;
    let mut is_chunked = false;
    let mut is_websocket = false;
    let mut expect_continue = false;

    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).unwrap_or(0) == 0 {
            break;
        }
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed.is_empty() {
            break;
        }
        if let Some((k, v)) = trimmed.split_once(':') {
            let key = k.trim().to_string();
            let val = v.trim().to_string();
            let lower = key.to_ascii_lowercase();
            if lower == "host" {
                host_header = val.clone();
            } else if lower == "content-length" {
                content_length = val.parse().unwrap_or(0);
            } else if lower == "transfer-encoding" && val.to_ascii_lowercase().contains("chunked") {
                is_chunked = true;
            } else if lower == "upgrade" && val.to_ascii_lowercase().contains("websocket") {
                is_websocket = true;
            } else if lower == "expect" && val.to_ascii_lowercase().contains("100-continue") {
                expect_continue = true;
            }
            headers.push((key, val));
        }
    }

    if expect_continue {
        let _ = client.write_all(b"HTTP/1.1 100 Continue\r\n\r\n");
        let _ = client.flush();
    }

    if content_length > MAX_UPLOAD_BYTES {
        write_proxy_error(&mut client, 413, "上传文件超过 100MB 限制");
        return;
    }

    let Some(target) = proxy.resolve_target(&host_header) else {
        write_proxy_error(&mut client, 404, "未找到对应的远程电脑路由");
        return;
    };

    // Read body (raw binary safe; decode chunked if client sent chunked encoding)
    let body_bytes = if is_chunked {
        match read_chunked_body(&mut reader, MAX_UPLOAD_BYTES) {
            Ok(b) => b,
            Err(e) => {
                write_proxy_error(&mut client, 400, &format!("读取请求体失败: {e}"));
                return;
            }
        }
    } else if content_length > 0 {
        let mut buf = vec![0u8; content_length];
        if let Err(e) = reader.read_exact(&mut buf) {
            write_proxy_error(&mut client, 400, &format!("读取请求体失败: {e}"));
            return;
        }
        buf
    } else {
        Vec::new()
    };

    let token = match get_or_refresh_session(
        &target.addr,
        &target.host_public_key_base64,
        &target.device_id,
        &target.device_secret_base64,
        &target.machine_fingerprint,
        false,
    ) {
        Ok(t) => t,
        Err(e) => {
            write_proxy_error(&mut client, 502, &e.message);
            return;
        }
    };

    let upstream_path = if raw_target.starts_with('/') {
        format!("/lan/v1/tavern/{}{}", target.env_id, raw_target)
    } else {
        format!("/lan/v1/tavern/{}/{}", target.env_id, raw_target)
    };

    let sock = match connect_tcp_timeout(&target.addr, Duration::from_secs(5)) {
        Ok(s) => s,
        Err(e) => {
            write_proxy_error(&mut client, 502, &e.message);
            return;
        }
    };
    let _ = sock.set_read_timeout(Some(Duration::from_secs(120)));
    let _ = sock.set_write_timeout(Some(Duration::from_secs(30)));
    let mut tun =
        match EncryptedStream::client_handshake(sock, Some(&target.host_public_key_base64)) {
            Ok(t) => t,
            Err(e) => {
                write_proxy_error(&mut client, 502, &e.message);
                return;
            }
        };

    let mut out = format!("{method} {upstream_path} HTTP/1.1\r\n");
    out.push_str(&format!("Host: {}\r\n", target.addr));
    out.push_str("X-Tavern-Client: android-apk\r\n");
    out.push_str(&format!("X-Tavern-Session: {token}\r\n"));
    if is_websocket {
        out.push_str("Connection: Upgrade\r\n");
    } else {
        out.push_str("Connection: close\r\n");
    }

    for (k, v) in &headers {
        let lower = k.to_ascii_lowercase();
        if matches!(
            lower.as_str(),
            "host"
                | "connection"
                | "content-length"
                | "transfer-encoding"
                | "origin"
                | "referer"
                | "x-tavern-client"
                | "x-tavern-session"
                | "x-tavern-control-token"
        ) {
            continue;
        }
        out.push_str(&format!("{k}: {v}\r\n"));
    }
    if !body_bytes.is_empty() || matches!(method.as_str(), "POST" | "PUT" | "PATCH") {
        out.push_str(&format!("Content-Length: {}\r\n", body_bytes.len()));
    }
    out.push_str("\r\n");

    if tun.write_all(out.as_bytes()).is_err()
        || (!body_bytes.is_empty() && tun.write_all(&body_bytes).is_err())
        || tun.flush().is_err()
    {
        write_proxy_error(&mut client, 502, "写入远程加密通道失败");
        return;
    }

    if is_websocket {
        // Full-duplex bidirectional relay for WebSocket traffic
        let _ = client.set_read_timeout(None);
        let _ = client.set_write_timeout(None);
        let (mut enc_r, mut enc_w) = tun.split();
        let Ok(mut cli_w) = client.try_clone() else {
            return;
        };
        // Forward any leftover buffered bytes already read by BufReader
        let leftover = reader.buffer().to_vec();
        let mut cli_r = reader.into_inner();
        let up = thread::spawn(move || {
            if !leftover.is_empty() && enc_w.write_all(&leftover).is_err() {
                return;
            }
            let _ = enc_w.flush();
            let mut buf = [0u8; 8192];
            while let Ok(n) = cli_r.read(&mut buf) {
                if n == 0 {
                    break;
                }
                if enc_w.write_all(&buf[..n]).is_err() || enc_w.flush().is_err() {
                    break;
                }
            }
        });
        let mut buf = [0u8; 8192];
        while let Ok(n) = enc_r.read(&mut buf) {
            if n == 0 {
                break;
            }
            if cli_w.write_all(&buf[..n]).is_err() || cli_w.flush().is_err() {
                break;
            }
        }
        let _ = cli_w.shutdown(std::net::Shutdown::Both);
        let _ = up.join();
        return;
    }

    // Stream response chunk-by-chunk (SSE & large binary downloads friendly)
    let mut buf = [0u8; 8192];
    loop {
        match tun.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                if client.write_all(&buf[..n]).is_err() {
                    break;
                }
                let _ = client.flush();
            }
            Err(e)
                if e.kind() == std::io::ErrorKind::WouldBlock
                    || e.kind() == std::io::ErrorKind::TimedOut =>
            {
                continue;
            }
            Err(_) => break,
        }
    }
}

fn read_chunked_body<R: BufRead>(reader: &mut R, limit: usize) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    loop {
        let mut size_line = String::new();
        if reader
            .read_line(&mut size_line)
            .map_err(|e| e.to_string())?
            == 0
        {
            break;
        }
        let hex_part = size_line.split(';').next().unwrap_or("").trim();
        let chunk_len = usize::from_str_radix(hex_part, 16)
            .map_err(|_| format!("无效的 chunk 长度: {hex_part}"))?;
        if chunk_len == 0 {
            let mut trailer = String::new();
            let _ = reader.read_line(&mut trailer);
            break;
        }
        if out.len().saturating_add(chunk_len) > limit {
            return Err("请求体超过大小限制".to_string());
        }
        let start = out.len();
        out.resize(start + chunk_len, 0);
        reader
            .read_exact(&mut out[start..])
            .map_err(|e| e.to_string())?;
        let mut crlf = [0u8; 2];
        reader.read_exact(&mut crlf).map_err(|e| e.to_string())?;
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pairing::{compute_machine_fingerprint, HostIdentity, PairingManager};
    use std::collections::BTreeSet;
    use std::sync::Mutex;

    #[test]
    fn end_to_end_encrypted_pairing_and_local_route_binary_passthrough() {
        let host = HostIdentity::generate("Test-Desktop");
        let host_pub = host.public_key_base64.clone();
        let mgr = Arc::new(Mutex::new(PairingManager::new(host.clone())));

        // Start mock encrypted LAN gateway
        let lan_listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let lan_addr = lan_listener.local_addr().unwrap().to_string();
        let mgr_srv = Arc::clone(&mgr);
        let host_srv = host.clone();
        let binary_png = vec![
            0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0xFF, 0x00, 0xFE, 0x7F,
        ];
        let expected_bin = binary_png.clone();

        thread::spawn(move || {
            for sock in lan_listener.incoming().flatten() {
                let m = Arc::clone(&mgr_srv);
                let h = host_srv.clone();
                let exp_bin = expected_bin.clone();
                thread::spawn(move || {
                    let Ok(mut tun) = EncryptedStream::server_handshake(sock, &h) else {
                        return;
                    };
                    let mut raw = Vec::new();
                    let mut byte = [0u8; 1];
                    while tun.read(&mut byte).unwrap_or(0) == 1 {
                        raw.push(byte[0]);
                        if raw.len() >= 4 && &raw[raw.len() - 4..] == b"\r\n\r\n" {
                            break;
                        }
                    }
                    let head = String::from_utf8_lossy(&raw).into_owned();
                    let first = head.lines().next().unwrap_or("");
                    let mut parts = first.split_whitespace();
                    let _method = parts.next().unwrap_or("");
                    let path = parts.next().unwrap_or("");
                    let mut cl = 0usize;
                    let mut sess = String::new();
                    for line in head.lines().skip(1) {
                        if let Some((k, v)) = line.split_once(':') {
                            if k.eq_ignore_ascii_case("content-length") {
                                cl = v.trim().parse().unwrap_or(0);
                            } else if k.eq_ignore_ascii_case("x-tavern-session") {
                                sess = v.trim().to_string();
                            }
                        }
                    }
                    let mut body = vec![0u8; cl];
                    if cl > 0 {
                        let _ = tun.read_exact(&mut body);
                    }
                    let resp_body = if path == "/lan/v1/host-identity" {
                        json!({
                            "ok": true,
                            "data": {
                                "host_id": h.host_id,
                                "host_name": h.host_name,
                                "public_key_base64": h.public_key_base64,
                                "fingerprint": h.fingerprint
                            }
                        })
                        .to_string()
                    } else if path == "/lan/v1/pairing/request" {
                        let claim: crate::pairing::PairingClaim =
                            serde_json::from_slice(&body).unwrap();
                        let p = m
                            .lock()
                            .unwrap()
                            .submit_pairing_request(claim, now_unix())
                            .unwrap();
                        json!({ "ok": true, "data": p }).to_string()
                    } else if path == "/lan/v1/pairing/status" {
                        let v: Value = serde_json::from_slice(&body).unwrap();
                        let st = m.lock().unwrap().pairing_status_for_device(
                            v["device_id"].as_str().unwrap(),
                            v["machine_fingerprint"].as_str().unwrap(),
                        );
                        json!({ "ok": true, "data": st }).to_string()
                    } else if path == "/lan/v1/auth/challenge" {
                        let v: Value = serde_json::from_slice(&body).unwrap();
                        let ch = m
                            .lock()
                            .unwrap()
                            .issue_challenge(v["device_id"].as_str().unwrap(), now_unix(), 60)
                            .unwrap();
                        json!({ "ok": true, "data": ch }).to_string()
                    } else if path == "/lan/v1/auth/verify" {
                        let cr: crate::pairing::ChallengeResponse =
                            serde_json::from_slice(&body).unwrap();
                        let s = m
                            .lock()
                            .unwrap()
                            .verify_challenge(&cr, now_unix(), 3600)
                            .unwrap();
                        json!({ "ok": true, "data": s }).to_string()
                    } else if path == "/lan/v1/tavern/main/upload-card" {
                        assert!(m
                            .lock()
                            .unwrap()
                            .authorize(
                                &sess,
                                crate::pairing::RemoteAction::EnterTavern,
                                Some("main"),
                                false, // unshared! Admin must still succeed!
                                now_unix(),
                            )
                            .is_ok());
                        assert_eq!(
                            body, exp_bin,
                            "binary PNG payload must survive proxy intact"
                        );
                        let reply = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            body.len()
                        );
                        let _ = tun.write_all(reply.as_bytes());
                        let _ = tun.write_all(&body);
                        let _ = tun.flush();
                        return;
                    } else {
                        json!({ "ok": false }).to_string()
                    };
                    let reply = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        resp_body.len(),
                        resp_body
                    );
                    let _ = tun.write_all(reply.as_bytes());
                    let _ = tun.flush();
                });
            }
        });

        // 1. Desktop generates invitation with 1 dead candidate + 1 live candidate
        let inv = mgr.lock().unwrap().create_invitation_with_candidates(
            &lan_addr,
            vec!["127.0.0.1:1".to_string(), lan_addr.clone()],
            now_unix(),
            180,
        );

        // 2. Phone generates identity + machine fingerprint and submits QR pairing over encrypted tunnel
        let dev = generate_device_identity();
        let mfp = compute_machine_fingerprint("aid-e2e", "Mfr", "Mdl", "Dev", "Hw", "salt-e2e");
        let paired_submit = submit_qr_pairing(
            &inv,
            &dev.device_id,
            "Pixel Test",
            &dev.secret_key_base64,
            &mfp,
        )
        .unwrap();
        assert_eq!(paired_submit["selected_addr"].as_str().unwrap(), lan_addr);
        let req_id = paired_submit["pending_request"]["request_id"]
            .as_str()
            .unwrap()
            .to_string();

        // Status is pending before desktop approval
        let st1 = query_pairing_status(&lan_addr, &host_pub, &dev.device_id, &mfp).unwrap();
        assert_eq!(st1["status"].as_str().unwrap(), "pending");

        // 3. Desktop approves as Admin
        mgr.lock()
            .unwrap()
            .approve_pending_request(&req_id, true, BTreeSet::new(), now_unix())
            .unwrap();
        let st2 = query_pairing_status(&lan_addr, &host_pub, &dev.device_id, &mfp).unwrap();
        assert_eq!(st2["status"].as_str().unwrap(), "paired");
        assert_eq!(st2["role"].as_str().unwrap(), "admin");

        // 4. Register local loopback route proxy and upload raw binary PNG through it
        let proxy = LocalRouteProxy::global().unwrap();
        let origin = proxy.register_route(RemoteRouteTarget {
            host_id: host.host_id.clone(),
            addr: lan_addr.clone(),
            host_public_key_base64: host_pub.clone(),
            env_id: "main".to_string(),
            device_id: dev.device_id.clone(),
            device_secret_base64: dev.secret_key_base64.clone(),
            machine_fingerprint: mfp.clone(),
        });
        let host_port = origin.trim_start_matches("http://");
        let (route_host, port_str) = host_port.split_once(':').unwrap();
        let port: u16 = port_str.parse().unwrap();

        let mut client = TcpStream::connect(("127.0.0.1", port)).unwrap();
        let http_req = format!(
            "POST /upload-card HTTP/1.1\r\nHost: {route_host}:{port}\r\nOrigin: http://{route_host}:{port}\r\nContent-Type: image/png\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            binary_png.len()
        );
        client.write_all(http_req.as_bytes()).unwrap();
        client.write_all(&binary_png).unwrap();
        client.flush().unwrap();

        let mut raw_resp = Vec::new();
        client.read_to_end(&mut raw_resp).unwrap();
        let (status, resp_body) = parse_http_response_bytes(&raw_resp).unwrap();
        assert_eq!(status, 200);
        assert_eq!(resp_body, binary_png.as_slice());
    }

    #[test]
    fn qr_luma_decoder_roundtrips_ui_svg_fixture_when_provided() {
        let Ok(path) = std::env::var("TAVERN_QR_TEST_JSON") else {
            return;
        };
        let raw = std::fs::read_to_string(path).unwrap();
        let v: Value = serde_json::from_str(&raw).unwrap();
        let expected = v["payload"].as_str().unwrap();
        let w = v["width"].as_u64().unwrap() as usize;
        let h = v["height"].as_u64().unwrap() as usize;
        let luma = BASE64_STANDARD
            .decode(v["luma_b64"].as_str().unwrap())
            .unwrap();
        let decoded = decode_qr_luma(w, h, &luma).expect("rqrr must decode art.js QR SVG");
        assert_eq!(decoded, expected);
    }
}
