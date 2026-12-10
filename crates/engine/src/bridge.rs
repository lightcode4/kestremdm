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
    #[serde(default)]
    mirrors: Vec<String>,
    filename: Option<String>,
    cookies: Option<String>,
    user_agent: Option<String>,
    referer: Option<String>,
    segments: Option<usize>,
}

#[derive(Debug, Deserialize)]
struct IdPayload {
    id: String,
}

#[derive(Debug, Deserialize)]
struct CallModePayload {
    enabled: bool,
}

/// Start the authenticated HTTP bridge (`127.0.0.1:9420` by default, or `0.0.0.0:<port>` in daemon mode).
/// Powers both the Manifest V3 browser extension and the Headless / NAS Remote Web Dashboard.
pub fn spawn_extension_bridge(engine: DownloadEngine, port: u16, token: String) {
    spawn_http_server(engine, "127.0.0.1".to_string(), port, token);
}

pub fn spawn_daemon_server(engine: DownloadEngine, bind_host: String, port: u16, token: String) {
    spawn_http_server(engine, bind_host, port, token);
}

fn spawn_http_server(engine: DownloadEngine, bind_host: String, port: u16, token: String) {
    tokio::spawn(async move {
        let addr = format!("{bind_host}:{port}");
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
        write_response(&mut stream, 204, "No Content", "application/json", "").await;
        return;
    }

    if path == "/" && method == "GET" {
        write_response(&mut stream, 200, "OK", "text/html; charset=utf-8", REMOTE_WEB_UI).await;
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
        write_response(&mut stream, 200, "OK", "application/json", &json).await;
        return;
    }

    if req_token != expected_token {
        write_response(
            &mut stream,
            401,
            "Unauthorized",
            "application/json",
            r#"{"error":"Invalid X-Kestrem-Token"}"#,
        )
        .await;
        return;
    }

    match (method, path) {
        ("GET", "/api/snapshot") => {
            let snap = engine.snapshot().await;
            let json = serde_json::to_string(&snap).unwrap_or_else(|_| "{}".into());
            write_response(&mut stream, 200, "OK", "application/json", &json).await;
        }
        ("POST", "/download") | ("POST", "/api/download") => {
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
                            mirrors: payload.mirrors,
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
                            write_response(&mut stream, 200, "OK", "application/json", &json).await;
                        }
                        Err(e) => {
                            let json = serde_json::json!({ "error": e }).to_string();
                            write_response(&mut stream, 400, "Bad Request", "application/json", &json).await;
                        }
                    }
                }
                Err(e) => {
                    let json = serde_json::json!({ "error": format!("Invalid JSON: {e}") }).to_string();
                    write_response(&mut stream, 400, "Bad Request", "application/json", &json).await;
                }
            }
        }
        ("POST", "/api/pause") => {
            if let Ok(p) = serde_json::from_str::<IdPayload>(body) {
                let _ = engine.pause(&p.id).await;
            }
            write_response(&mut stream, 200, "OK", "application/json", r#"{"ok":true}"#).await;
        }
        ("POST", "/api/resume") => {
            if let Ok(p) = serde_json::from_str::<IdPayload>(body) {
                let _ = engine.resume(&p.id).await;
            }
            write_response(&mut stream, 200, "OK", "application/json", r#"{"ok":true}"#).await;
        }
        ("POST", "/api/call-mode") => {
            if let Ok(p) = serde_json::from_str::<CallModePayload>(body) {
                engine.set_call_mode(p.enabled);
            }
            write_response(&mut stream, 200, "OK", "application/json", r#"{"ok":true}"#).await;
        }
        _ => {
            write_response(&mut stream, 404, "Not Found", "application/json", r#"{"error":"Not found"}"#).await;
        }
    }
}

async fn write_response(
    stream: &mut TcpStream,
    status: u16,
    reason: &str,
    content_type: &str,
    body: &str,
) {
    let resp = format!(
        "HTTP/1.1 {status} {reason}\r\n\
         Content-Type: {content_type}\r\n\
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

const REMOTE_WEB_UI: &str = r#"<!doctype html>
<html lang="en">
<head>
  <meta charset="utf-8" />
  <meta name="viewport" content="width=device-width,initial-scale=1" />
  <title>KestremDM — Remote Telemetry</title>
  <style>
    body{margin:0;background:#09090b;color:#f4f4f5;font-family:ui-monospace,SFMono-Regular,Menlo,monospace;padding:20px}
    .wrap{max-width:860px;margin:0 auto}
    .bar{display:flex;gap:8px;margin-bottom:14px;flex-wrap:wrap}
    input{background:#111114;border:1px solid #27272a;color:#f4f4f5;padding:8px 10px;border-radius:6px;font:inherit;font-size:12px}
    button{background:#22d3ee;color:#09090b;border:none;padding:8px 14px;border-radius:6px;font:inherit;font-weight:700;font-size:12px;cursor:pointer}
    .row{border:1px solid #27272a;background:#111114;border-radius:8px;padding:12px;margin-bottom:8px}
    .top{display:flex;justify-content:space-between;font-size:12px;margin-bottom:6px}
    .segs{display:flex;gap:2px;height:6px;margin-bottom:6px}
    .seg{flex:1;background:#27272a;border-radius:1px;overflow:hidden}
    .fill{height:100%;background:#22d3ee}
    .done{background:#34d399}
    .stolen{background:#f59e0b}
  </style>
</head>
<body>
  <div class="wrap">
    <div class="bar" style="justify-content:space-between;align-items:center">
      <strong>KestremDM · Remote NAS Console</strong>
      <span id="speed" style="color:#22d3ee">0.0 MB/s</span>
    </div>
    <div class="bar">
      <input id="tok" placeholder="Paste X-Kestrem-Token (ks_...)" style="width:240px" />
      <input id="url" placeholder="https://... or magnet:?..." style="flex:1;min-width:220px" />
      <button onclick="addUrl()">+ Download</button>
    </div>
    <div id="list"></div>
  </div>
  <script>
    const tokEl = document.getElementById('tok');
    tokEl.value = localStorage.getItem('kestrem_token') || '';
    tokEl.addEventListener('input', () => localStorage.setItem('kestrem_token', tokEl.value.trim()));
    const esc = (v) => String(v ?? '').replace(/[&<>"']/g, c => ({'&':'&amp;','<':'&lt;','>':'&gt;','"':'&quot;',"'":'&#39;'}[c]));
    const num = (v) => Number.isFinite(Number(v)) ? Number(v) : 0;
    async function addUrl() {
      const url = document.getElementById('url').value.trim();
      if (!url) return;
      await fetch('/api/download', {
        method: 'POST',
        headers: { 'Content-Type': 'application/json', 'X-Kestrem-Token': tokEl.value.trim() },
        body: JSON.stringify({ url, segments: 16 })
      });
      document.getElementById('url').value = '';
    }
    async function poll() {
      const token = tokEl.value.trim();
      if (!token) return;
      try {
        const r = await fetch('/api/snapshot', { headers: { 'X-Kestrem-Token': token } });
        if (!r.ok) return;
        const s = await r.json();
        document.getElementById('speed').textContent = (s.totalSpeedBps / 1048576).toFixed(1) + ' MB/s · ' + s.activeSockets + ' sockets';
        document.getElementById('list').innerHTML = s.downloads.map(d => {
          const pct = d.totalBytes ? ((d.downloadedBytes / d.totalBytes) * 100).toFixed(1) : '0.0';
          const segs = d.segments.map(g => {
            const tot = g.endByte >= g.startByte ? g.endByte - g.startByte + 1 : 0;
            const p = g.completed ? 100 : tot ? Math.min(100, (g.downloadedBytes / tot) * 100) : 0;
            const cls = g.completed ? 'done' : g.stolen ? 'stolen' : '';
            return `<div class="seg"><div class="fill ${cls}" style="width:${num(p)}%"></div></div>`;
          }).join('');
          return `<div class="row"><div class="top"><span>${esc(d.filename)}</span><span>${esc(String(d.status).toUpperCase())} · ${esc(pct)}%</span></div><div class="segs">${segs}</div></div>`;
        }).join('');
      } catch {}
    }
    setInterval(poll, 1000);
  </script>
</body>
</html>"#;
