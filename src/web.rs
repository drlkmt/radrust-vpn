use std::collections::HashMap;
use std::net::SocketAddr;
use std::time::Duration;

use anyhow::{Context, Result};
use serde_json::json;
use subtle::ConstantTimeEq as _;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;
use tokio::time::timeout;

use crate::state::ClientState;

const MAX_HEADER_BYTES: usize = 16 * 1024;
const MAX_BODY_BYTES: usize = 4096;
const IO_TIMEOUT: Duration = Duration::from_secs(5);
const CSP: &str = "default-src 'none'; script-src 'self'; style-src 'self'; connect-src 'self'; img-src 'self' data:; base-uri 'none'; form-action 'none'; frame-ancestors 'none'";

const INDEX_HTML: &str = include_str!("../web/index.html");
const APP_JS: &str = include_str!("../web/app.js");
const STYLE_CSS: &str = include_str!("../web/style.css");
const LOGO_SVG: &str = include_str!("../web/logo.svg");

pub struct UiHandle {
    pub local_addr: SocketAddr,
    task: JoinHandle<()>,
}

impl UiHandle {
    pub async fn shutdown(self) {
        self.task.abort();
        let _ = self.task.await;
    }
}

/// Start the loopback-only management dashboard. The returned address has the
/// actual port, which matters when `port` is 0 in tests.
pub async fn start_ui(state: ClientState, port: u16) -> Result<UiHandle> {
    let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, port))
        .await
        .with_context(|| format!("binding dashboard on 127.0.0.1:{port}"))?;
    let local_addr = listener.local_addr()?;
    let task = tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let state = state.clone();
            tokio::spawn(async move {
                let _ = timeout(IO_TIMEOUT, handle_connection(stream, state)).await;
            });
        }
    });
    Ok(UiHandle { local_addr, task })
}

struct Request {
    method: String,
    path: String,
    headers: HashMap<String, String>,
    _body: Vec<u8>,
}

fn find_header_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|w| w == b"\r\n\r\n")
}

async fn read_request(stream: &mut TcpStream) -> std::result::Result<Request, String> {
    let mut buf = Vec::with_capacity(2048);
    let header_end = loop {
        if let Some(pos) = find_header_end(&buf) {
            break pos;
        }
        if buf.len() > MAX_HEADER_BYTES {
            return Err("request headers are too large".into());
        }
        let mut chunk = [0u8; 2048];
        let n = stream.read(&mut chunk).await.map_err(|e| e.to_string())?;
        if n == 0 {
            return Err("connection closed before headers".into());
        }
        buf.extend_from_slice(&chunk[..n]);
    };
    if header_end > MAX_HEADER_BYTES {
        return Err("request headers are too large".into());
    }
    let head = std::str::from_utf8(&buf[..header_end]).map_err(|_| "headers are not UTF-8")?;
    let mut lines = head.split("\r\n");
    let request_line = lines.next().ok_or("missing request line")?;
    let mut parts = request_line.split_whitespace();
    let method = parts.next().ok_or("missing method")?.to_string();
    let target = parts.next().ok_or("missing target")?;
    let version = parts.next().ok_or("missing HTTP version")?;
    if parts.next().is_some() || !version.starts_with("HTTP/1.") || !target.starts_with('/') {
        return Err("malformed request line".into());
    }
    let path = target.split('?').next().unwrap_or(target).to_string();
    let mut headers = HashMap::new();
    for line in lines {
        let Some((name, value)) = line.split_once(':') else {
            return Err("malformed header".into());
        };
        let name = name.trim().to_ascii_lowercase();
        if headers.contains_key(&name) {
            return Err("duplicate header".into());
        }
        headers.insert(name, value.trim().to_string());
    }
    if headers.contains_key("transfer-encoding") {
        return Err("chunked request bodies are not supported".into());
    }
    let content_length = match headers.get("content-length") {
        Some(raw) => raw.parse::<usize>().map_err(|_| "invalid Content-Length")?,
        None => 0,
    };
    if content_length > MAX_BODY_BYTES {
        return Err("request body is too large".into());
    }
    let body_start = header_end + 4;
    let mut body = buf[body_start..].to_vec();
    if body.len() > content_length {
        body.truncate(content_length);
    }
    if body.len() < content_length {
        let remaining = content_length - body.len();
        let mut tail = vec![0u8; remaining];
        stream
            .read_exact(&mut tail)
            .await
            .map_err(|_| "incomplete request body")?;
        body.extend_from_slice(&tail);
    }
    Ok(Request {
        method,
        path,
        headers,
        _body: body,
    })
}

async fn respond(
    stream: &mut TcpStream,
    status: u16,
    reason: &str,
    content_type: &str,
    body: &[u8],
    cache_control: &str,
    content_security_policy: Option<&str>,
) -> std::io::Result<()> {
    let mut head = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\nX-Content-Type-Options: nosniff\r\nX-Frame-Options: DENY\r\nReferrer-Policy: no-referrer\r\nCache-Control: {cache_control}\r\n",
        body.len()
    );
    if let Some(policy) = content_security_policy {
        head.push_str(&format!("Content-Security-Policy: {policy}\r\n"));
    }
    head.push_str("\r\n");
    stream.write_all(head.as_bytes()).await?;
    stream.write_all(body).await?;
    stream.flush().await
}

async fn respond_json(
    stream: &mut TcpStream,
    status: u16,
    reason: &str,
    value: &serde_json::Value,
) -> std::io::Result<()> {
    let body = serde_json::to_vec(value).unwrap_or_else(|_| b"{}".to_vec());
    respond(
        stream,
        status,
        reason,
        "application/json; charset=utf-8",
        &body,
        "no-store",
        None,
    )
    .await
}

fn authorized(request: &Request, expected: &str) -> bool {
    let Some(supplied) = request.headers.get("x-radrust-token") else {
        return false;
    };
    supplied.len() == expected.len() && bool::from(supplied.as_bytes().ct_eq(expected.as_bytes()))
}

async fn handle_connection(mut stream: TcpStream, state: ClientState) -> std::io::Result<()> {
    let _ = stream.set_nodelay(true);
    let request = match read_request(&mut stream).await {
        Ok(request) => request,
        Err(message) => {
            return respond_json(
                &mut stream,
                400,
                "Bad Request",
                &json!({"ok": false, "error": message}),
            )
            .await;
        }
    };
    let method = request.method.as_str();
    let path = request.path.as_str();

    if method == "GET" && (path == "/" || path == "/index.html") {
        let html = INDEX_HTML
            .replace("{{TOKEN}}", state.ui_token())
            .replace("{{VERSION}}", env!("CARGO_PKG_VERSION"));
        return respond(
            &mut stream,
            200,
            "OK",
            "text/html; charset=utf-8",
            html.as_bytes(),
            "no-store",
            Some(CSP),
        )
        .await;
    }
    if method == "GET" {
        let asset = match path {
            "/app.js" => Some((APP_JS.as_bytes(), "application/javascript; charset=utf-8")),
            "/style.css" => Some((STYLE_CSS.as_bytes(), "text/css; charset=utf-8")),
            "/logo.svg" => Some((LOGO_SVG.as_bytes(), "image/svg+xml")),
            _ => None,
        };
        if let Some((body, mime)) = asset {
            return respond(&mut stream, 200, "OK", mime, body, "no-cache", None).await;
        }
    }

    if path.starts_with("/api/") {
        if !authorized(&request, state.ui_token()) {
            return respond_json(
                &mut stream,
                401,
                "Unauthorized",
                &json!({"ok": false, "error": "missing or invalid X-RadRust-Token"}),
            )
            .await;
        }
        match (method, path) {
            ("GET", "/api/status") => {
                let snapshot = state.snapshot().await;
                let value = serde_json::to_value(snapshot).unwrap_or_else(|_| json!({}));
                return respond_json(&mut stream, 200, "OK", &value).await;
            }
            ("GET", "/api/invite") => {
                return respond_json(
                    &mut stream,
                    200,
                    "OK",
                    &json!({"invite": state.invite_token()}),
                )
                .await;
            }
            ("POST", "/api/disconnect") => {
                state.request_shutdown();
                return respond_json(&mut stream, 202, "Accepted", &json!({"ok": true})).await;
            }
            _ => {
                return respond_json(
                    &mut stream,
                    404,
                    "Not Found",
                    &json!({"ok": false, "error": "unknown API route"}),
                )
                .await;
            }
        }
    }

    if path.starts_with("/api/") {
        // GET /api/... was already handled above; this is reachable only for
        // paths that didn't enter the authorized block (none today).
    }
    if method != "GET" && method != "POST" {
        return respond_json(
            &mut stream,
            405,
            "Method Not Allowed",
            &json!({"ok": false, "error": "method not allowed"}),
        )
        .await;
    }
    respond_json(
        &mut stream,
        404,
        "Not Found",
        &json!({"ok": false, "error": "not found"}),
    )
    .await
}
