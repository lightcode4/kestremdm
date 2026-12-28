//! Chrome native-messaging host: lets the browser extension pair with KestremDM automatically.
//!
//! The extension calls `chrome.runtime.sendNativeMessage("dev.kestremdm.host", {type: "pair"})`.
//! The browser launches the KestremDM executable (the desktop app or the `kestrem` CLI) with the
//! extension origin as an argument. The executable answers over stdio with the bridge token and
//! port, then exits. Only extension IDs listed in the registered manifest can launch it.
//!
//! Wire format (both directions): a 4-byte native-endian length, then that many bytes of UTF-8 JSON.

use serde::Serialize;
use serde_json::{json, Value};
use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::time::Duration;

pub const HOST_NAME: &str = "dev.kestremdm.host";

/// Extension IDs allowed to launch the host. The development ID comes from the `key` in
/// `extension/manifest.json`; add the Chrome Web Store / Edge Add-ons IDs here once published.
pub const ALLOWED_EXTENSION_IDS: &[&str] = &["blbecafoclfijjnlihnapiiaagenholf"];

/// Largest message we accept from the browser (Chrome caps host→browser at 1 MiB).
const MAX_INCOMING_BYTES: usize = 1024 * 1024;

/// True when the browser launched this process as a native-messaging host. Chrome passes the
/// calling extension's origin (`chrome-extension://<id>/`) as an argument; Windows also adds
/// `--parent-window=<hwnd>`.
pub fn is_native_host_invocation(args: &[String]) -> bool {
    args.iter().any(|a| a.starts_with("chrome-extension://"))
}

/// The directory where the app keeps its database and `bridge.token`.
pub fn default_data_dir() -> PathBuf {
    dirs::data_local_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("kestremdm")
}

// ---------------------------------------------------------------------------------------------
// Framing
// ---------------------------------------------------------------------------------------------

/// Read one framed message. `Ok(None)` means the browser closed stdin (normal shutdown).
pub fn read_message<R: Read>(r: &mut R) -> io::Result<Option<Value>> {
    let mut len_buf = [0u8; 4];
    match r.read_exact(&mut len_buf) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(e),
    }
    let len = u32::from_ne_bytes(len_buf) as usize;
    if len > MAX_INCOMING_BYTES {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "message too large"));
    }
    let mut body = vec![0u8; len];
    r.read_exact(&mut body)?;
    serde_json::from_slice(&body)
        .map(Some)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

pub fn write_message<W: Write>(w: &mut W, msg: &Value) -> io::Result<()> {
    let body = serde_json::to_vec(msg).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    w.write_all(&(body.len() as u32).to_ne_bytes())?;
    w.write_all(&body)?;
    w.flush()
}

// ---------------------------------------------------------------------------------------------
// Host loop
// ---------------------------------------------------------------------------------------------

pub struct HostContext {
    pub data_dir: PathBuf,
    pub bridge_port: u16,
}

impl Default for HostContext {
    fn default() -> Self {
        Self {
            data_dir: default_data_dir(),
            bridge_port: crate::bridge::DEFAULT_BRIDGE_PORT,
        }
    }
}

/// Answer one request from the extension.
pub fn handle_message(msg: &Value, ctx: &HostContext) -> Value {
    match msg.get("type").and_then(Value::as_str) {
        Some("pair") | Some("hello") => {
            let token = std::fs::read_to_string(ctx.data_dir.join("bridge.token"))
                .ok()
                .map(|t| t.trim().to_string())
                .filter(|t| !t.is_empty());
            let running = bridge_is_listening(ctx.bridge_port);
            match token {
                Some(token) => json!({
                    "ok": true,
                    "token": token,
                    "bridgePort": ctx.bridge_port,
                    "running": running,
                    "version": env!("CARGO_PKG_VERSION"),
                }),
                None => json!({
                    "ok": false,
                    "error": "KestremDM has not been opened yet. Open the app once, then try again.",
                    "running": running,
                    "version": env!("CARGO_PKG_VERSION"),
                }),
            }
        }
        // Bridge proxy: the extension cannot reach 127.0.0.1 itself. Chrome's Local Network
        // Access check rejects an extension service worker's fetch to loopback ("Permission was
        // denied for this request to access the `unknown` address space") and no manifest
        // permission clears it, so every bridge call is tunnelled through this host process,
        // which is an ordinary application and carries no such restriction.
        Some("bridge") => {
            let method = msg.get("method").and_then(Value::as_str).unwrap_or("GET").to_uppercase();
            if method != "GET" && method != "POST" {
                return json!({ "ok": false, "error": format!("Unsupported method: {method}") });
            }
            let Some(path) = msg.get("path").and_then(Value::as_str) else {
                return json!({ "ok": false, "error": "Missing bridge path" });
            };
            if !path.starts_with('/') {
                return json!({ "ok": false, "error": "Bridge path must start with /" });
            }
            let token = std::fs::read_to_string(ctx.data_dir.join("bridge.token"))
                .ok()
                .map(|t| t.trim().to_string())
                .filter(|t| !t.is_empty())
                .or_else(|| msg.get("token").and_then(Value::as_str).map(str::to_string));
            let Some(token) = token else {
                return json!({ "ok": false, "error": "KestremDM has not been opened yet." });
            };
            let body = msg.get("body").filter(|v| !v.is_null()).map(|v| v.to_string());
            match bridge_call(ctx.bridge_port, &method, path, &token, body.as_deref()) {
                Ok((status, text)) => {
                    let parsed: Value = serde_json::from_str(&text).unwrap_or(Value::String(text));
                    json!({ "ok": true, "status": status, "body": parsed })
                }
                Err(e) => json!({ "ok": false, "error": format!("Bridge unreachable: {e}") }),
            }
        }
        Some(other) => json!({ "ok": false, "error": format!("Unknown request type: {other}") }),
        None => json!({ "ok": false, "error": "Missing request type" }),
    }
}

fn bridge_is_listening(port: u16) -> bool {
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    TcpStream::connect_timeout(&addr, Duration::from_millis(300)).is_ok()
}

/// One HTTP/1.1 exchange with the local bridge. Returns `(status, body)`.
///
/// The request is one-shot: `Connection: close` plus a `Content-Length`, so reading to EOF is
/// enough. Chunked responses are decoded anyway, because a proxy or a future bridge may switch.
fn bridge_call(
    port: u16,
    method: &str,
    path: &str,
    token: &str,
    body: Option<&str>,
) -> io::Result<(u16, String)> {
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let mut stream = TcpStream::connect_timeout(&addr, Duration::from_millis(800))?;
    stream.set_read_timeout(Some(Duration::from_secs(10)))?;
    stream.set_write_timeout(Some(Duration::from_secs(10)))?;

    let payload = body.unwrap_or("");
    let head = format!(
        "{method} {path} HTTP/1.1\r\n\
         Host: 127.0.0.1:{port}\r\n\
         X-Kestrem-Token: {token}\r\n\
         Content-Type: application/json\r\n\
         Accept: application/json\r\n\
         Content-Length: {}\r\n\
         Connection: close\r\n\r\n",
        payload.len()
    );
    stream.write_all(head.as_bytes())?;
    if !payload.is_empty() {
        stream.write_all(payload.as_bytes())?;
    }
    stream.flush()?;

    let mut raw = Vec::new();
    let mut buf = [0u8; 8192];
    loop {
        match stream.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => raw.extend_from_slice(&buf[..n]),
            // The bridge writes its response then closes; Windows reports that close as a
            // reset once every byte is already in hand. Whatever arrived is the response.
            Err(e)
                if e.kind() == io::ErrorKind::ConnectionReset
                    || e.kind() == io::ErrorKind::ConnectionAborted =>
            {
                break
            }
            Err(e) => return Err(e),
        }
    }
    let split = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "no header terminator"))?;
    let headers = String::from_utf8_lossy(&raw[..split]).to_string();
    let mut body_bytes = raw[split + 4..].to_vec();

    let status = headers
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|code| code.parse::<u16>().ok())
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "no status line"))?;

    let chunked = headers.lines().any(|line| {
        let lower = line.to_ascii_lowercase();
        lower.starts_with("transfer-encoding:") && lower.contains("chunked")
    });
    if chunked {
        body_bytes = decode_chunked(&body_bytes);
    }
    Ok((status, String::from_utf8_lossy(&body_bytes).to_string()))
}

fn decode_chunked(input: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < input.len() {
        let Some(rel) = input[i..].windows(2).position(|w| w == b"\r\n") else { break };
        let size_line = String::from_utf8_lossy(&input[i..i + rel]).to_string();
        let size = usize::from_str_radix(size_line.split(';').next().unwrap_or("").trim(), 16).unwrap_or(0);
        i += rel + 2;
        if size == 0 {
            break;
        }
        let end = (i + size).min(input.len());
        out.extend_from_slice(&input[i..end]);
        i = end + 2;
    }
    out
}

/// Serve requests on stdio until the browser closes the pipe. Returns a process exit code.
/// Nothing else may write to stdout while this runs: it would corrupt the protocol.
pub fn run_native_host() -> i32 {
    let ctx = HostContext::default();
    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut input = stdin.lock();
    let mut output = stdout.lock();
    loop {
        match read_message(&mut input) {
            Ok(Some(msg)) => {
                let reply = handle_message(&msg, &ctx);
                if write_message(&mut output, &reply).is_err() {
                    return 1;
                }
            }
            Ok(None) => return 0,
            Err(e) => {
                let _ = write_message(&mut output, &json!({ "ok": false, "error": e.to_string() }));
                return 1;
            }
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Registration
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HostRegistration {
    pub browser: String,
    pub location: String,
    pub ok: bool,
    pub error: Option<String>,
}

/// The JSON manifest the browser reads to find and authorize the host.
pub fn host_manifest(exe: &Path) -> Value {
    json!({
        "name": HOST_NAME,
        "description": "KestremDM browser extension pairing",
        "path": exe.to_string_lossy(),
        "type": "stdio",
        "allowed_origins": ALLOWED_EXTENSION_IDS
            .iter()
            .map(|id| format!("chrome-extension://{id}/"))
            .collect::<Vec<_>>(),
    })
}

/// Per-browser profile roots (macOS / Linux). The host manifest goes in `NativeMessagingHosts/`
/// under each root that exists, i.e. only for browsers the user actually has.
#[cfg(not(target_os = "windows"))]
fn browser_roots() -> Vec<(&'static str, PathBuf)> {
    let Some(home) = dirs::home_dir() else {
        return Vec::new();
    };
    #[cfg(target_os = "macos")]
    let rel: &[(&str, &str)] = &[
        ("Chrome", "Library/Application Support/Google/Chrome"),
        ("Chrome Beta", "Library/Application Support/Google/Chrome Beta"),
        ("Chromium", "Library/Application Support/Chromium"),
        ("Brave", "Library/Application Support/BraveSoftware/Brave-Browser"),
        ("Edge", "Library/Application Support/Microsoft Edge"),
        ("Arc", "Library/Application Support/Arc/User Data"),
        ("Vivaldi", "Library/Application Support/Vivaldi"),
    ];
    #[cfg(not(target_os = "macos"))]
    let rel: &[(&str, &str)] = &[
        ("Chrome", ".config/google-chrome"),
        ("Chrome Beta", ".config/google-chrome-beta"),
        ("Chromium", ".config/chromium"),
        ("Brave", ".config/BraveSoftware/Brave-Browser"),
        ("Edge", ".config/microsoft-edge"),
        ("Vivaldi", ".config/vivaldi"),
    ];
    rel.iter().map(|(name, p)| (*name, home.join(p))).collect()
}

/// Register `exe` as the native-messaging host for every installed Chromium-based browser.
/// Idempotent: safe to call on every app launch.
pub fn register_native_host(exe: &Path) -> Vec<HostRegistration> {
    let manifest = match serde_json::to_string_pretty(&host_manifest(exe)) {
        Ok(m) => m,
        Err(e) => {
            return vec![HostRegistration {
                browser: "all".into(),
                location: String::new(),
                ok: false,
                error: Some(e.to_string()),
            }]
        }
    };
    register_impl(&manifest)
}

#[cfg(not(target_os = "windows"))]
fn register_impl(manifest: &str) -> Vec<HostRegistration> {
    browser_roots()
        .into_iter()
        .filter(|(_, root)| root.is_dir())
        .map(|(browser, root)| {
            let dir = root.join("NativeMessagingHosts");
            let file = dir.join(format!("{HOST_NAME}.json"));
            let res = std::fs::create_dir_all(&dir).and_then(|_| write_if_changed(&file, manifest));
            HostRegistration {
                browser: browser.into(),
                location: file.to_string_lossy().into_owned(),
                ok: res.is_ok(),
                error: res.err().map(|e| e.to_string()),
            }
        })
        .collect()
}

/// Windows: one manifest file in the data dir, referenced from each browser's registry key.
#[cfg(target_os = "windows")]
fn register_impl(manifest: &str) -> Vec<HostRegistration> {
    let file = default_data_dir().join(format!("{HOST_NAME}.json"));
    if let Err(e) = std::fs::create_dir_all(default_data_dir()).and_then(|_| write_if_changed(&file, manifest)) {
        return vec![HostRegistration {
            browser: "all".into(),
            location: file.to_string_lossy().into_owned(),
            ok: false,
            error: Some(e.to_string()),
        }];
    }
    let keys: &[(&str, &str)] = &[
        ("Chrome", r"HKCU\Software\Google\Chrome\NativeMessagingHosts"),
        ("Chromium", r"HKCU\Software\Chromium\NativeMessagingHosts"),
        ("Brave", r"HKCU\Software\BraveSoftware\Brave-Browser\NativeMessagingHosts"),
        ("Edge", r"HKCU\Software\Microsoft\Edge\NativeMessagingHosts"),
        ("Vivaldi", r"HKCU\Software\Vivaldi\NativeMessagingHosts"),
    ];
    keys.iter()
        .map(|(browser, base)| {
            let key = format!(r"{base}\{HOST_NAME}");
            let out = std::process::Command::new("reg")
                .args(["add", &key, "/ve", "/t", "REG_SZ", "/d"])
                .arg(&file)
                .arg("/f")
                .output();
            let (ok, error) = match out {
                Ok(o) if o.status.success() => (true, None),
                Ok(o) => (false, Some(String::from_utf8_lossy(&o.stderr).trim().to_string())),
                Err(e) => (false, Some(e.to_string())),
            };
            HostRegistration { browser: (*browser).into(), location: key, ok, error }
        })
        .collect()
}

fn write_if_changed(path: &Path, contents: &str) -> io::Result<()> {
    if std::fs::read_to_string(path).ok().as_deref() == Some(contents) {
        return Ok(());
    }
    std::fs::write(path, contents)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn frame(v: &Value) -> Vec<u8> {
        let mut buf = Vec::new();
        write_message(&mut buf, v).unwrap();
        buf
    }

    #[test]
    fn detects_browser_invocation() {
        assert!(is_native_host_invocation(&["chrome-extension://abc/".into()]));
        assert!(is_native_host_invocation(&[
            "chrome-extension://abc/".into(),
            "--parent-window=0".into()
        ]));
        assert!(!is_native_host_invocation(&["https://example.com/file.zip".into()]));
        assert!(!is_native_host_invocation(&[]));
    }

    #[test]
    fn framing_round_trips_and_reports_eof() {
        let mut stream = frame(&json!({"type": "pair"}));
        stream.extend(frame(&json!({"type": "hello", "n": 2})));
        let mut cur = Cursor::new(stream);
        assert_eq!(read_message(&mut cur).unwrap(), Some(json!({"type": "pair"})));
        assert_eq!(read_message(&mut cur).unwrap(), Some(json!({"type": "hello", "n": 2})));
        assert_eq!(read_message(&mut cur).unwrap(), None);
    }

    #[test]
    fn rejects_oversized_frames() {
        let mut bytes = ((MAX_INCOMING_BYTES + 1) as u32).to_ne_bytes().to_vec();
        bytes.extend([b'{', b'}']);
        assert!(read_message(&mut Cursor::new(bytes)).is_err());
    }

    #[test]
    fn pair_returns_token_or_explains_missing_app() {
        let dir = std::env::temp_dir().join(format!("kestrem-host-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        // Port 1 is never our bridge, so `running` is false without depending on the machine.
        let ctx = HostContext { data_dir: dir.clone(), bridge_port: 1 };

        let missing = handle_message(&json!({"type": "pair"}), &ctx);
        assert_eq!(missing["ok"], false);
        assert!(missing["error"].as_str().unwrap().contains("Open the app once"));

        std::fs::write(dir.join("bridge.token"), "ks_abc123\n").unwrap();
        let paired = handle_message(&json!({"type": "pair"}), &ctx);
        assert_eq!(paired["ok"], true);
        assert_eq!(paired["token"], "ks_abc123");
        assert_eq!(paired["bridgePort"], 1);
        assert_eq!(paired["running"], false);

        assert_eq!(handle_message(&json!({"type": "nope"}), &ctx)["ok"], false);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A one-shot HTTP server that answers with `response` and records the request it saw.
    fn stub_bridge(response: &'static str) -> (u16, std::sync::mpsc::Receiver<String>) {
        use std::net::TcpListener;
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            if let Ok((mut s, _)) = listener.accept() {
                // Read until the request is complete: TCP may hand the headers and the body
                // over in separate reads.
                let mut req = Vec::new();
                let mut buf = [0u8; 4096];
                loop {
                    let n = s.read(&mut buf).unwrap_or(0);
                    if n == 0 {
                        break;
                    }
                    req.extend_from_slice(&buf[..n]);
                    let text = String::from_utf8_lossy(&req).to_string();
                    if let Some(idx) = text.find("\r\n\r\n") {
                        let want = text
                            .lines()
                            .find_map(|l| {
                                let lower = l.to_ascii_lowercase();
                                lower.strip_prefix("content-length:").map(|v| v.trim().parse::<usize>().unwrap_or(0))
                            })
                            .unwrap_or(0);
                        if req.len() >= idx + 4 + want {
                            break;
                        }
                    }
                }
                let _ = tx.send(String::from_utf8_lossy(&req).to_string());
                let _ = s.write_all(response.as_bytes());
                let _ = s.shutdown(std::net::Shutdown::Both);
                std::thread::sleep(Duration::from_millis(50));
            }
        });
        (port, rx)
    }

    #[test]
    fn bridge_call_sends_token_and_parses_json() {
        let (port, rx) = stub_bridge(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 13\r\n\r\n{\"ok\":true,\"a\":1}",
        );
        let (status, body) = bridge_call(port, "POST", "/download", "ks_test", Some(r#"{"url":"u"}"#)).unwrap();
        assert_eq!(status, 200);
        assert_eq!(serde_json::from_str::<Value>(&body).unwrap()["ok"], true);
        let seen = rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(seen.starts_with("POST /download HTTP/1.1"));
        assert!(seen.contains("X-Kestrem-Token: ks_test"));
        assert!(seen.contains(r#"{"url":"u"}"#));
    }

    #[test]
    fn bridge_call_reports_error_status_and_decodes_chunks() {
        let (port, _rx) = stub_bridge(
            "HTTP/1.1 401 Unauthorized\r\nTransfer-Encoding: chunked\r\n\r\n5\r\n{\"err\r\n2\r\n\"}\r\n0\r\n\r\n",
        );
        let (status, body) = bridge_call(port, "GET", "/health", "ks_x", None).unwrap();
        assert_eq!(status, 401);
        assert_eq!(body, r#"{"err"}"#);
    }

    #[test]
    fn bridge_request_message_refuses_bad_shapes() {
        let dir = std::env::temp_dir().join(format!("kestrem-bridge-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("bridge.token"), "ks_abc123\n").unwrap();
        // Port 1 never listens here, so an allowed call reports the bridge unreachable.
        let ctx = HostContext { data_dir: dir.clone(), bridge_port: 1 };
        assert_eq!(
            handle_message(&json!({"type": "bridge", "method": "DELETE", "path": "/health"}), &ctx)["ok"],
            false
        );
        assert_eq!(handle_message(&json!({"type": "bridge", "path": "health"}), &ctx)["ok"], false);
        let unreachable = handle_message(&json!({"type": "bridge", "method": "GET", "path": "/health"}), &ctx);
        assert_eq!(unreachable["ok"], false);
        assert!(unreachable["error"].as_str().unwrap().contains("Bridge unreachable"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn manifest_lists_allowed_origins() {        let m = host_manifest(Path::new("/Applications/KestremDM.app/Contents/MacOS/kestremdm"));
        assert_eq!(m["name"], HOST_NAME);
        assert_eq!(m["type"], "stdio");
        assert_eq!(
            m["allowed_origins"][0],
            format!("chrome-extension://{}/", ALLOWED_EXTENSION_IDS[0])
        );
    }
}
