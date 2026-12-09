use crate::models::AddDownloadRequest;
use crate::DownloadEngine;
use serde::Deserialize;
use std::collections::HashMap;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

pub const DEFAULT_BRIDGE_PORT: u16 = 9420;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct BridgeDownloadPayload {
    url: String,
    filename: Option<String>,
    cookies: Option<String>,
    user_agent: Option<String>,
    referer: Option<String>,
    segments: Option<usize>,
}

/// Start a lightweight localhost-only HTTP bridge (`127.0.0.1:9420`) for the browser extension.
/// Authenticates requests via `X-Vortex-Token`.
pub fn spawn_extension_bridge(engine: DownloadEngine, port: u16, token: String) {
    tokio::spawn(async move {
        let addr = format!("127.0.0.1:{port}");
        let Ok(listener) = TcpListener::bind(&addr).await else {
            return;
        };

        loop {
            if let Ok((stream, _)) = listener.accept().await {
                let eng = engine.clone();
                let tok = token.clone();
                tokio::spawn(async move {
                    handle_connection(stream, eng, tok).await;
                });
            }
        }
    });
}

async fn handle_connection(mut stream: TcpStream, engine: DownloadEngine, expected_token: String) {
    let mut buf = vec![0u8; 64 * 1024];
    let n = match stream.read(&mut buf).await {
        Ok(n) if n > 0 => n,
        _ => return,
    };

    let req_str = String::from_utf8_lossy(&buf[..n]);
    let mut sections = req_str.splitn(2, "\r\n\r\n");
    let head = sections.next().unwrap_or("");
    let body = sections.next().unwrap_or("");

    let mut lines = head.lines();
    let request_line = lines.next().unwrap_or("");
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("");
    let path = parts.next().unwrap_or("");

    if method == "OPTIONS" {
        write_response(&mut stream, 204, "No Content", "").await;
        return;
    }

    let mut req_token = "";
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            if k.trim().eq_ignore_ascii_case("x-kestrem-token")
                || k.trim().eq_ignore_ascii_case("x-kestrel-token")
                || k.trim().eq_ignore_ascii_case("x-vortex-token")
            {
                req_token = v.trim();
            }
        }
    }

    if path == "/health" && method == "GET" {
        let snap = engine.snapshot().await;
        let json = serde_json::json!({
            "ok": true,
            "activeDownloads": snap.active_downloads,
            "totalSpeedBps": snap.total_speed_bps,
            "callMode": snap.call_mode
        })
        .to_string();
        write_response(&mut stream, 200, "OK", &json).await;
        return;
    }

    if req_token != expected_token {
        write_response(
            &mut stream,
            401,
            "Unauthorized",
            r#"{"error":"Invalid X-Vortex-Token"}"#,
        )
        .await;
        return;
    }

    if path == "/download" && method == "POST" {
        match serde_json::from_str::<BridgeDownloadPayload>(body) {
            Ok(payload) => {
                let mut headers = HashMap::new();
                if let Some(c) = payload.cookies.filter(|s| !s.is_empty()) {
                    headers.insert("Cookie".to_string(), c);
                }
                if let Some(ua) = payload.user_agent.filter(|s| !s.is_empty()) {
                    headers.insert("User-Agent".to_string(), ua);
                }
                if let Some(r) = payload.referer.filter(|s| !s.is_empty()) {
                    headers.insert("Referer".to_string(), r);
                }

                let res = engine
                    .add_download(AddDownloadRequest {
                        url: payload.url,
                        destination_dir: None,
                        filename: payload.filename,
                        segments: payload.segments,
                        expected_sha256: None,
                        headers,
                        format_id: None,
                    })
                    .await;

                match res {
                    Ok(task) => {
                        let json = serde_json::to_string(&task).unwrap_or_else(|_| "{}".into());
                        write_response(&mut stream, 200, "OK", &json).await;
                    }
                    Err(e) => {
                        let json = serde_json::json!({ "error": e }).to_string();
                        write_response(&mut stream, 400, "Bad Request", &json).await;
                    }
                }
            }
            Err(e) => {
                let json = serde_json::json!({ "error": format!("Invalid JSON: {e}") }).to_string();
                write_response(&mut stream, 400, "Bad Request", &json).await;
            }
        }
        return;
    }

    write_response(&mut stream, 404, "Not Found", r#"{"error":"Not found"}"#).await;
}

async fn write_response(stream: &mut TcpStream, status: u16, reason: &str, body: &str) {
    let resp = format!(
        "HTTP/1.1 {status} {reason}\r\n\
         Content-Type: application/json\r\n\
         Access-Control-Allow-Origin: *\r\n\
         Access-Control-Allow-Methods: GET, POST, OPTIONS\r\n\
         Access-Control-Allow-Headers: Content-Type, X-Kestrem-Token, X-Kestrel-Token, X-Vortex-Token\r\n\
         Content-Length: {}\r\n\
         Connection: close\r\n\r\n{}",
        body.len(),
        body
    );
    let _ = stream.write_all(resp.as_bytes()).await;
}
