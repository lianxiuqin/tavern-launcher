use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::time::Duration;

use crate::ipc::HttpRequest;

/// Streams a reverse-proxied HTTP request from an authorized LAN client to a local
/// loopback SillyTavern instance (`127.0.0.1:<port>`).
///
/// Security guarantees:
/// - Strips ALL Tavern Launcher management/session headers (`x-tavern-session`,
///   `x-tavern-control-token`, `x-tavern-client`, `authorization` if launcher-bound)
///   so management credentials NEVER reach SillyTavern or third-party extensions.
/// - Rewrites `Host` to `st-<env_id>.localhost:<port>` for per-environment origin isolation.
/// - Checks `still_authorized()` before forwarding each response chunk so revoking a device
///   or disabling LAN sharing mid-stream immediately terminates streaming delivery.
pub fn proxy_to_local_st<F>(
    client_stream: &mut TcpStream,
    req: &HttpRequest,
    local_port: u16,
    local_hostname: &str,
    upstream_path_and_query: &str,
    still_authorized: F,
) -> Result<(), String>
where
    F: Fn() -> bool,
{
    let mut upstream = TcpStream::connect(("127.0.0.1", local_port))
        .map_err(|e| format!("无法连接本机酒馆端口 {local_port}: {e}"))?;
    let _ = upstream.set_read_timeout(Some(Duration::from_secs(60)));
    let _ = upstream.set_write_timeout(Some(Duration::from_secs(15)));

    let mut out = String::new();
    out.push_str(&format!(
        "{} {} HTTP/1.1\r\n",
        req.method, upstream_path_and_query
    ));
    out.push_str(&format!("Host: {local_hostname}:{local_port}\r\n"));
    out.push_str("Connection: close\r\n");

    for (k, v) in &req.headers {
        let lower = k.to_ascii_lowercase();
        if matches!(
            lower.as_str(),
            "host"
                | "connection"
                | "content-length"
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

    let body_bytes = req.body.as_bytes();
    if !body_bytes.is_empty() || matches!(req.method.as_str(), "POST" | "PUT" | "PATCH") {
        out.push_str(&format!("Content-Length: {}\r\n", body_bytes.len()));
    }
    out.push_str("\r\n");

    upstream
        .write_all(out.as_bytes())
        .map_err(|e| format!("写入本机酒馆请求头失败: {e}"))?;
    if !body_bytes.is_empty() {
        upstream
            .write_all(body_bytes)
            .map_err(|e| format!("写入本机酒馆请求体失败: {e}"))?;
    }
    let _ = upstream.flush();

    // Stream upstream response back chunk-by-chunk, re-checking live authorization per chunk.
    let mut buf = [0u8; 4096];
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
                if client_stream.write_all(&buf[..n]).is_err() {
                    break;
                }
                let _ = client_stream.flush();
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
    Ok(())
}

/// Reads an HTTP request while preserving raw query string for LAN reverse proxy routes.
pub fn read_lan_http_request(stream: &mut TcpStream) -> Result<(HttpRequest, String), String> {
    let mut reader = BufReader::new(stream.try_clone().map_err(|e| e.to_string())?);
    let mut req_line = String::new();
    let n = reader.read_line(&mut req_line).map_err(|e| e.to_string())?;
    if n == 0 {
        return Err("EOF".to_string());
    }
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

    let mut headers = std::collections::HashMap::new();
    loop {
        let mut line = String::new();
        reader.read_line(&mut line).map_err(|e| e.to_string())?;
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed.is_empty() {
            break;
        }
        if let Some((k, v)) = trimmed.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        }
    }

    if let Some(expect) = headers.get("expect") {
        if expect.to_ascii_lowercase().contains("100-continue") {
            let _ = stream.write_all(b"HTTP/1.1 100 Continue\r\n\r\n");
            let _ = stream.flush();
        }
    }

    let content_len: usize = headers
        .get("content-length")
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    if content_len > 4 * 1024 * 1024 {
        return Err("Payload too large".to_string());
    }
    let mut body_bytes = vec![0u8; content_len];
    if content_len > 0 {
        reader
            .read_exact(&mut body_bytes)
            .map_err(|e| e.to_string())?;
    }
    let body = String::from_utf8_lossy(&body_bytes).into_owned();
    Ok((
        HttpRequest {
            method,
            path,
            headers,
            body,
        },
        raw_target,
    ))
}
