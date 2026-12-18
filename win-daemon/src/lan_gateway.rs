use std::collections::HashMap;
use std::io::{self, Read, Write};
use std::net::{Shutdown, TcpStream};
use std::thread;
use std::time::Duration;

use tavern_core::tunnel::EncryptedStream;

use crate::ipc::HttpResponse;

const MAX_LAN_BODY_BYTES: usize = 100 * 1024 * 1024; // 100 MB binary upload safe
const MAX_HEADER_BYTES: usize = 64 * 1024;

pub struct LanHttpRequest {
    pub method: String,
    pub path: String,
    pub raw_target: String,
    pub headers: Vec<(String, String)>,
    pub header_map: HashMap<String, String>,
    pub body: Vec<u8>,
    pub is_websocket: bool,
}

impl LanHttpRequest {
    pub fn body_text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }
}

pub enum LanTransport {
    Encrypted(EncryptedStream<TcpStream>),
    Plain(TcpStream),
}

pub type SplitLanStream = (Box<dyn Read + Send>, Box<dyn Write + Send>);

impl LanTransport {
    pub fn set_timeouts(&self, timeout: Option<Duration>) {
        match self {
            Self::Encrypted(tun) => tun.set_timeouts(timeout),
            Self::Plain(sock) => {
                let _ = sock.set_read_timeout(timeout);
                let _ = sock.set_write_timeout(timeout);
            }
        }
    }

    pub fn split(self) -> Result<SplitLanStream, String> {
        match self {
            Self::Encrypted(tun) => {
                let (r, w) = tun.split();
                Ok((Box::new(r), Box::new(w)))
            }
            Self::Plain(sock) => {
                let w = sock.try_clone().map_err(|e| e.to_string())?;
                Ok((Box::new(sock), Box::new(w)))
            }
        }
    }
}

impl Read for LanTransport {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            Self::Encrypted(s) => s.read(buf),
            Self::Plain(s) => s.read(buf),
        }
    }
}

impl Write for LanTransport {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match self {
            Self::Encrypted(s) => s.write(buf),
            Self::Plain(s) => s.write(buf),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        match self {
            Self::Encrypted(s) => s.flush(),
            Self::Plain(s) => s.flush(),
        }
    }
}

pub fn write_lan_http_response<W: Write>(stream: &mut W, resp: &HttpResponse) {
    let bytes = resp.body.as_bytes();
    let head = format!(
        "HTTP/1.1 {} {}\r\nContent-Type: application/json; charset=utf-8\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
        resp.status,
        resp.reason,
        bytes.len()
    );
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(bytes);
    let _ = stream.flush();
}

/// Streams a reverse-proxied HTTP or WebSocket request from an authorized LAN client
/// (over EncryptedStream or loopback Plain stream) to a local SillyTavern instance (`127.0.0.1:<port>`).
///
/// Security guarantees:
/// - Strips ALL Tavern Launcher management/session headers so credentials NEVER reach ST/extensions.
/// - Rewrites `Host` to `st-<env_id>.localhost:<port>` for per-environment origin isolation.
/// - Preserves raw binary request/response bytes (PNG character cards, SSE, WebSocket).
/// - Checks `still_authorized()` before forwarding each chunk so revoking a device or disabling
///   LAN sharing (for Standard devices) immediately interrupts delivery.
pub fn proxy_to_local_st<F>(
    mut transport: LanTransport,
    req: &LanHttpRequest,
    local_port: u16,
    local_hostname: &str,
    upstream_path_and_query: &str,
    still_authorized: F,
) -> Result<(), String>
where
    F: Fn() -> bool + Send + Sync + 'static,
{
    let mut upstream = TcpStream::connect(("127.0.0.1", local_port))
        .map_err(|e| format!("无法连接本机酒馆端口 {local_port}: {e}"))?;
    let _ = upstream.set_nodelay(true);
    let _ = upstream.set_read_timeout(Some(Duration::from_secs(60)));
    let _ = upstream.set_write_timeout(Some(Duration::from_secs(30)));

    let mut out = String::new();
    out.push_str(&format!(
        "{} {} HTTP/1.1\r\n",
        req.method, upstream_path_and_query
    ));
    out.push_str(&format!("Host: {local_hostname}:{local_port}\r\n"));
    if req.is_websocket {
        out.push_str("Connection: Upgrade\r\n");
    } else {
        out.push_str("Connection: close\r\n");
    }

    for (k, v) in &req.headers {
        let lower = k.to_ascii_lowercase();
        if matches!(
            lower.as_str(),
            "host"
                | "connection"
                | "content-length"
                | "transfer-encoding"
                | "x-tavern-session"
                | "x-tavern-control-token"
                | "x-tavern-client"
                | "origin"
                | "referer"
        ) {
            continue;
        }
        out.push_str(&format!("{k}: {v}\r\n"));
    }

    if !req.body.is_empty() || matches!(req.method.as_str(), "POST" | "PUT" | "PATCH") {
        out.push_str(&format!("Content-Length: {}\r\n", req.body.len()));
    }
    out.push_str("\r\n");

    upstream
        .write_all(out.as_bytes())
        .map_err(|e| format!("写入本机酒馆请求头失败: {e}"))?;
    if !req.body.is_empty() {
        upstream
            .write_all(&req.body)
            .map_err(|e| format!("写入本机酒馆请求体失败: {e}"))?;
    }
    let _ = upstream.flush();

    if req.is_websocket {
        let _ = upstream.set_read_timeout(None);
        let _ = upstream.set_write_timeout(None);
        transport.set_timeouts(None);
        let (mut cli_r, mut cli_w) = transport.split()?;
        let mut up_w = upstream.try_clone().map_err(|e| e.to_string())?;
        let mut up_r = upstream;
        let auth = std::sync::Arc::new(still_authorized);
        let auth_up = std::sync::Arc::clone(&auth);

        let c2u = thread::spawn(move || {
            let mut buf = [0u8; 8192];
            while auth_up() {
                match cli_r.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => {
                        if !auth_up() || up_w.write_all(&buf[..n]).is_err() || up_w.flush().is_err()
                        {
                            break;
                        }
                    }
                    Err(_) => break,
                }
            }
            let _ = up_w.shutdown(Shutdown::Both);
        });

        let mut buf = [0u8; 8192];
        while auth() {
            match up_r.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    if !auth() || cli_w.write_all(&buf[..n]).is_err() || cli_w.flush().is_err() {
                        break;
                    }
                }
                Err(_) => break,
            }
        }
        let _ = up_r.shutdown(Shutdown::Both);
        let _ = c2u.join();
        return Ok(());
    }

    // Stream upstream response back chunk-by-chunk, re-checking live authorization per chunk.
    let mut buf = [0u8; 8192];
    loop {
        if !still_authorized() {
            return Err("远程授权已撤销或共享已关闭，已中断流式转发".to_string());
        }
        match upstream.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                if !still_authorized() {
                    return Err("远程授权已撤销或共享已关闭，已中断流式转发".to_string());
                }
                if transport.write_all(&buf[..n]).is_err() {
                    break;
                }
                let _ = transport.flush();
            }
            Err(e)
                if e.kind() == io::ErrorKind::WouldBlock || e.kind() == io::ErrorKind::TimedOut =>
            {
                continue;
            }
            Err(_) => break,
        }
    }
    Ok(())
}

/// Reads an HTTP/1.1 request cleanly from any stream (plain or AEAD encrypted),
/// preserving raw binary body bytes without buffering past the body boundary.
pub fn read_lan_http_request<S: Read + Write>(stream: &mut S) -> Result<LanHttpRequest, String> {
    let head_bytes = read_http_head(stream)?;
    let head_str = String::from_utf8_lossy(&head_bytes);
    let mut lines = head_str.split("\r\n");
    let req_line = lines.next().ok_or_else(|| "EOF".to_string())?;
    let parts: Vec<&str> = req_line.split_whitespace().collect();
    if parts.len() < 2 {
        return Err("Malformed HTTP request line".to_string());
    }
    let method = parts[0].to_string();
    let raw_target = parts[1].to_string();
    let path = raw_target
        .split('?')
        .next()
        .unwrap_or(&raw_target)
        .to_string();

    let mut headers = Vec::new();
    let mut header_map = HashMap::new();
    for line in lines {
        if line.is_empty() {
            break;
        }
        if let Some((k, v)) = line.split_once(':') {
            let key = k.trim().to_string();
            let val = v.trim().to_string();
            let lower = key.to_ascii_lowercase();
            headers.push((key, val.clone()));
            header_map.insert(lower, val);
        }
    }

    if let Some(expect) = header_map.get("expect") {
        if expect.to_ascii_lowercase().contains("100-continue") {
            let _ = stream.write_all(b"HTTP/1.1 100 Continue\r\n\r\n");
            let _ = stream.flush();
        }
    }

    let is_websocket = header_map
        .get("upgrade")
        .map(|v| v.to_ascii_lowercase().contains("websocket"))
        .unwrap_or(false);
    let is_chunked = header_map
        .get("transfer-encoding")
        .map(|v| v.to_ascii_lowercase().contains("chunked"))
        .unwrap_or(false);

    let body = if is_chunked {
        read_chunked_raw(stream, MAX_LAN_BODY_BYTES)?
    } else {
        let content_len: usize = header_map
            .get("content-length")
            .and_then(|v| v.parse().ok())
            .unwrap_or(0);
        if content_len > MAX_LAN_BODY_BYTES {
            return Err("Payload too large".to_string());
        }
        let mut body_bytes = vec![0u8; content_len];
        if content_len > 0 {
            stream
                .read_exact(&mut body_bytes)
                .map_err(|e| e.to_string())?;
        }
        body_bytes
    };

    Ok(LanHttpRequest {
        method,
        path,
        raw_target,
        headers,
        header_map,
        body,
        is_websocket,
    })
}

fn read_http_head<R: Read>(stream: &mut R) -> Result<Vec<u8>, String> {
    let mut buf = Vec::with_capacity(1024);
    let mut byte = [0u8; 1];
    loop {
        match stream.read(&mut byte) {
            Ok(0) => return Err("EOF".to_string()),
            Ok(_) => {
                buf.push(byte[0]);
                if buf.len() >= 4 && &buf[buf.len() - 4..] == b"\r\n\r\n" {
                    return Ok(buf);
                }
                if buf.len() > MAX_HEADER_BYTES {
                    return Err("HTTP header too large".to_string());
                }
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e.to_string()),
        }
    }
}

fn read_line_crlf<R: Read>(stream: &mut R) -> Result<String, String> {
    let mut buf = Vec::new();
    let mut byte = [0u8; 1];
    loop {
        match stream.read(&mut byte) {
            Ok(0) => return Err("EOF".to_string()),
            Ok(_) => {
                buf.push(byte[0]);
                if buf.ends_with(b"\n") {
                    return Ok(String::from_utf8_lossy(&buf).into_owned());
                }
                if buf.len() > 1024 {
                    return Err("Chunk line too long".to_string());
                }
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e.to_string()),
        }
    }
}

fn read_chunked_raw<R: Read>(stream: &mut R, limit: usize) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    loop {
        let line = read_line_crlf(stream)?;
        let hex_part = line.split(';').next().unwrap_or("").trim();
        let len = usize::from_str_radix(hex_part, 16)
            .map_err(|_| format!("Malformed chunk length: {hex_part}"))?;
        if len == 0 {
            let _ = read_line_crlf(stream);
            break;
        }
        if out.len().saturating_add(len) > limit {
            return Err("Payload too large".to_string());
        }
        let start = out.len();
        out.resize(start + len, 0);
        stream
            .read_exact(&mut out[start..])
            .map_err(|e| e.to_string())?;
        let mut crlf = [0u8; 2];
        stream.read_exact(&mut crlf).map_err(|e| e.to_string())?;
    }
    Ok(out)
}
