//! Piece-level progress for BitTorrent downloads.
//!
//! aria2's console output only carries totals, so the app used to fake a piece
//! map by slicing the overall ratio into buckets. That is not a piece map: it
//! says nothing about which pieces exist, so a torrent at 50% drew the left half
//! full even if the actual holes were scattered across the file.
//!
//! aria2 does know the truth — `aria2.tellStatus` returns `bitfield`, a hex
//! string with one bit per piece, most significant bit first. This module talks
//! to aria2's JSON-RPC endpoint (enabled with `--enable-rpc`) and decodes it.
//!
//! rqbit has no equivalent we rely on, so the map is `None` there and the UI
//! falls back to the old ratio slicing. Better an absent map than a dishonest
//! one.

use std::time::Duration;

use serde_json::{json, Value};

/// How often the RPC poller asks aria2 for status. Half a second is fast enough
/// to watch pieces land and cheap enough to be invisible next to a transfer.
pub const RPC_POLL: Duration = Duration::from_millis(500);

/// What aria2 knows at one moment, already in our units.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Aria2Status {
    pub downloaded_bytes: u64,
    pub total_bytes: Option<u64>,
    pub speed_bps: u64,
    pub peers: usize,
    /// One entry per piece, `true` when the piece is complete.
    pub pieces: Option<Vec<bool>>,
    pub state: Option<String>,
}

/// Decode aria2's `bitfield` hex string into one bool per piece.
///
/// Bit ordering is most-significant-bit first, per the BitTorrent spec: the
/// first piece is `0x80` in the first byte. Trailing bits that aria2 pads to a
/// byte boundary are dropped — a 5-piece torrent reports one byte, and pieces 5
/// to 7 are not pieces.
pub fn pieces_from_bitfield(bitfield: &str, num_pieces: usize) -> Vec<bool> {
    let mut out = Vec::with_capacity(num_pieces);
    let clean: Vec<u8> = bitfield.bytes().filter(|b| b.is_ascii_hexdigit()).collect();
    for pair in clean.chunks(2) {
        if pair.len() < 2 {
            break;
        }
        let hi = (pair[0] as char).to_digit(16).unwrap_or(0) as u8;
        let lo = (pair[1] as char).to_digit(16).unwrap_or(0) as u8;
        let byte = (hi << 4) | lo;
        for bit in 0..8 {
            if out.len() == num_pieces {
                return out;
            }
            out.push(byte & (0x80 >> bit) != 0);
        }
    }
    out
}

/// Collapse a piece map into at most `buckets` cells for display.
///
/// Each cell reports the percentage of its pieces that are complete, so a
/// half-filled cell means the pieces in it are literally half there. Returns the
/// completion percent per bucket, left to right.
pub fn bucket_pieces(pieces: &[bool], buckets: usize) -> Vec<u8> {
    if pieces.is_empty() || buckets == 0 {
        return Vec::new();
    }
    let buckets = buckets.min(pieces.len());
    let chunk = pieces.len().div_ceil(buckets);
    let mut out = Vec::with_capacity(buckets);
    for start in (0..pieces.len()).step_by(chunk) {
        let slice = &pieces[start..(start + chunk).min(pieces.len())];
        let done = slice.iter().filter(|p| **p).count();
        out.push(((done * 100) / slice.len()) as u8);
        if out.len() == buckets {
            break;
        }
    }
    out
}

fn parse_u64(v: &Value) -> u64 {
    v.as_str()
        .and_then(|s| s.parse().ok())
        .or_else(|| v.as_u64())
        .unwrap_or(0)
}

/// Turn one `tellStatus`/`tellActive` entry into an [`Aria2Status`].
pub fn status_from_entry(entry: &Value) -> Aria2Status {
    let num_pieces = parse_u64(entry.get("numPieces").unwrap_or(&Value::Null)) as usize;
    let bitfield = entry.get("bitfield").and_then(|v| v.as_str()).unwrap_or("");
    let pieces = if num_pieces > 0 && !bitfield.is_empty() {
        let map = pieces_from_bitfield(bitfield, num_pieces);
        // A magnet whose metadata has not arrived yet reports numPieces 0 or an
        // empty bitfield; an all-zero byte is a legitimate "nothing yet".
        if map.is_empty() {
            None
        } else {
            Some(map)
        }
    } else {
        None
    };

    let total = parse_u64(entry.get("totalLength").unwrap_or(&Value::Null));
    Aria2Status {
        downloaded_bytes: parse_u64(entry.get("completedLength").unwrap_or(&Value::Null)),
        total_bytes: (total > 0).then_some(total),
        speed_bps: parse_u64(entry.get("downloadSpeed").unwrap_or(&Value::Null)),
        peers: parse_u64(entry.get("connections").unwrap_or(&Value::Null)) as usize,
        pieces,
        state: entry
            .get("status")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string()),
    }
}

/// One JSON-RPC call to aria2. Returns `None` on any transport or protocol
/// error — a missing status is not a failed download.
pub async fn call(
    client: &reqwest::Client,
    port: u16,
    method: &str,
    params: Value,
) -> Option<Value> {
    let body = json!({
        "jsonrpc": "2.0",
        "id": "kestrem",
        "method": method,
        "params": params,
    });
    // reqwest is built without its "json" feature here, so the body is encoded
    // by hand — one less feature to turn on across the whole workspace.
    let encoded = serde_json::to_vec(&body).ok()?;
    let resp = match client
        .post(format!("http://127.0.0.1:{port}/jsonrpc"))
        .header("content-type", "application/json")
        .body(encoded)
        .send()
        .await
    {
        Ok(r) => r,
        Err(e) => {
            if std::env::var("KESTREM_DEBUG_RPC").is_ok() {
                eprintln!("rpc {method} send error: {e}");
            }
            return None;
        }
    };
    let text = match resp.text().await {
        Ok(t) => t,
        Err(e) => {
            if std::env::var("KESTREM_DEBUG_RPC").is_ok() {
                eprintln!("rpc body error: {e}");
            }
            return None;
        }
    };
    if std::env::var("KESTREM_DEBUG_RPC").is_ok() {
        eprintln!("rpc {method} -> {}", &text[..text.len().min(300)]);
    }
    let payload: Value = serde_json::from_str(&text).ok()?;
    if payload.get("error").is_some() {
        return None;
    }
    payload.get("result").cloned()
}

/// Ask aria2 for the first active download's status, with the keys we need.
pub async fn poll_active(client: &reqwest::Client, port: u16, secret: &str) -> Option<Aria2Status> {
    let keys = json!([
        "status",
        "completedLength",
        "totalLength",
        "downloadSpeed",
        "connections",
        "bitfield",
        "numPieces",
        "pieceLength"
    ]);
    let result = call(
        client,
        port,
        "aria2.tellActive",
        json!([format!("token:{secret}"), keys]),
    )
    .await?;
    let first = result.as_array()?.first()?.clone();
    Some(status_from_entry(&first))
}

/// A port the OS says is free right now. Racy in theory, fine in practice: the
/// listener is dropped immediately before aria2 binds it.
pub fn free_port() -> Option<u16> {
    std::net::TcpListener::bind("127.0.0.1:0")
        .ok()
        .and_then(|l| l.local_addr().ok())
        .map(|a| a.port())
}

/// A short random secret so another local process cannot drive our aria2.
pub fn rpc_secret() -> String {
    let id = uuid::Uuid::new_v4().simple().to_string();
    id[..16].to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bitfield_is_read_msb_first() {
        // 5 pieces, two done: piece 0 and piece 2 -> 10100xxx
        let pieces = pieces_from_bitfield("a0", 5);
        assert_eq!(pieces, vec![true, false, true, false, false]);
    }

    #[test]
    fn padding_bits_are_not_pieces() {
        // 3 pieces in one byte; the low five bits are padding and must not
        // become extra cells.
        let pieces = pieces_from_bitfield("e0", 3);
        assert_eq!(pieces, vec![true, true, true]);
    }

    #[test]
    fn empty_bitfield_yields_no_map() {
        assert!(pieces_from_bitfield("", 10).is_empty());
    }

    #[test]
    fn buckets_report_completion_per_cell() {
        let pieces = vec![true, true, false, false];
        assert_eq!(bucket_pieces(&pieces, 2), vec![100, 0]);
        assert_eq!(bucket_pieces(&pieces, 4), vec![100, 100, 0, 0]);
        // More buckets than pieces: cells never exceed the piece count.
        assert_eq!(bucket_pieces(&pieces, 8), vec![100, 100, 0, 0]);
    }

    #[test]
    fn a_half_filled_bucket_is_fifty_percent() {
        let pieces = vec![true, false, true, false];
        assert_eq!(bucket_pieces(&pieces, 2), vec![50, 50]);
    }

    #[test]
    fn entry_parses_aria2_strings() {
        let entry = json!({
            "status": "active",
            "completedLength": "262144",
            "totalLength": "1048576",
            "downloadSpeed": "4096",
            "connections": "7",
            "bitfield": "f0",
            "numPieces": "4",
            "pieceLength": "262144"
        });
        let status = status_from_entry(&entry);
        assert_eq!(status.downloaded_bytes, 262_144);
        assert_eq!(status.total_bytes, Some(1_048_576));
        assert_eq!(status.speed_bps, 4096);
        assert_eq!(status.peers, 7);
        assert_eq!(status.state.as_deref(), Some("active"));
        assert_eq!(status.pieces, Some(vec![true, true, true, true]));
    }

    #[test]
    fn magnet_before_metadata_has_no_pieces() {
        let entry = json!({
            "status": "active",
            "completedLength": "0",
            "totalLength": "0",
            "downloadSpeed": "0",
            "connections": "0",
            "bitfield": "",
            "numPieces": "0"
        });
        let status = status_from_entry(&entry);
        assert_eq!(status.total_bytes, None);
        assert!(status.pieces.is_none());
    }
}

#[cfg(test)]
mod live_tests {
    use super::*;
    use std::process::{Child, Command, Stdio};
    use std::time::{Duration, Instant};

    struct KillOnDrop(Option<Child>);

    impl Drop for KillOnDrop {
        fn drop(&mut self) {
            if let Some(mut child) = self.0.take() {
                let _ = child.kill();
                let _ = child.wait();
            }
        }
    }

    /// End-to-end: start aria2c with RPC on loopback, drive a plain HTTP download
    /// through it, and read the status back over JSON-RPC. Same spawn flags, same
    /// token, same key selection and unit conversions as the magnet path; the
    /// payload is HTTP so the test needs no peers.
    ///
    /// aria2 reports a bitfield even for HTTP (it slices the file into
    /// piece-length chunks), so the decode is exercised against a real one.
    #[tokio::test]
    async fn aria2_rpc_reports_a_live_download() {
        let aria2c = [
            "/opt/homebrew/bin/aria2c",
            "/usr/local/bin/aria2c",
            "/usr/bin/aria2c",
        ]
        .iter()
        .find(|p| std::path::Path::new(p).exists())
        .copied();
        let Some(aria2c) = aria2c else {
            eprintln!("aria2c not installed; skipping the live RPC test");
            return;
        };

        let root = std::env::temp_dir().join(format!("kestrem-rpc-{}", std::process::id()));
        let www = root.join("www");
        let dl = root.join("dl");
        std::fs::create_dir_all(&www).unwrap();
        std::fs::create_dir_all(&dl).unwrap();
        std::fs::write(www.join("payload.bin"), vec![7u8; 4 * 1024 * 1024]).unwrap();

        let http_port = free_port().expect("http port");
        let server = KillOnDrop(Some(
            Command::new("python3")
                .args([
                    "-m",
                    "http.server",
                    &http_port.to_string(),
                    "--bind",
                    "127.0.0.1",
                ])
                .current_dir(&www)
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .expect("python http.server"),
        ));

        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(3))
            .build()
            .unwrap();
        let url = format!("http://127.0.0.1:{http_port}/payload.bin");

        // aria2 gives up if the origin is not answering on its first attempt.
        let mut ready = false;
        for _ in 0..40 {
            if matches!(client.get(&url).send().await, Ok(r) if r.status().is_success()) {
                ready = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        assert!(ready, "python http.server never came up on {http_port}");

        let rpc_port = free_port().expect("rpc port");
        let secret = rpc_secret();
        let child = KillOnDrop(Some(
            Command::new(aria2c)
                .args([
                    "--seed-time=0",
                    "--console-log-level=notice",
                    "--enable-rpc",
                    "--rpc-listen-all=false",
                    &format!("--rpc-listen-port={rpc_port}"),
                    &format!("--rpc-secret={secret}"),
                    "--max-download-limit=1M",
                    "-d",
                    &dl.to_string_lossy(),
                    &url,
                ])
                .stdout(std::fs::File::create(root.join("aria2.out")).unwrap())
                .stderr(std::fs::File::create(root.join("aria2.err")).unwrap())
                .spawn()
                .expect("aria2c"),
        ));

        let deadline = Instant::now() + Duration::from_secs(20);
        let mut seen: Option<Aria2Status> = None;
        while Instant::now() < deadline {
            if let Some(status) = poll_active(&client, rpc_port, &secret).await {
                if status.total_bytes == Some(4 * 1024 * 1024) {
                    seen = Some(status);
                    break;
                }
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }

        drop(child);
        drop(server);

        let status = match seen {
            Some(s) => s,
            None => {
                let out = std::fs::read_to_string(root.join("aria2.out")).unwrap_or_default();
                let err = std::fs::read_to_string(root.join("aria2.err")).unwrap_or_default();
                panic!("aria2 never reported the payload\n--- out ---\n{out}\n--- err ---\n{err}");
            }
        };

        assert_eq!(status.total_bytes, Some(4 * 1024 * 1024));
        assert!(
            matches!(
                status.state.as_deref(),
                Some("active") | Some("complete") | Some("waiting")
            ),
            "unexpected aria2 state {:?}",
            status.state
        );
        let pieces = status.pieces.expect("aria2 reports a bitfield");
        assert!(!pieces.is_empty(), "a 4 MB payload has at least one piece");

        let _ = std::fs::remove_dir_all(&root);
    }

    /// Slow, network-dependent, and therefore ignored by default: prove the map
    /// against a real torrent rather than an HTTP download that aria2 slices.
    ///
    ///     cargo test --release -p kestrem-engine -- --ignored live_torrent
    #[tokio::test]
    #[ignore = "network: downloads from a public torrent for 45 s"]
    async fn live_torrent_reports_real_pieces() {
        let url = "https://cdimage.debian.org/debian-cd/current/amd64/bt-cd/\
                   debian-13.8.0-amd64-netinst.iso.torrent"
            .replace(' ', "");
        let dir = std::env::temp_dir().join(format!("kestrem-bt-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();

        let cancel = tokio_util::sync::CancellationToken::new();
        let stop = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(45)).await;
            stop.cancel();
        });

        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::<(usize, usize, usize)>::new()));
        let sink = seen.clone();
        let _ = crate::torrent::download_torrent(&url, &dir, None, cancel, move |p| {
            if let Some(pieces) = p.pieces {
                let done = pieces.iter().filter(|d| **d).count();
                sink.lock().unwrap().push((pieces.len(), done, p.peers));
            }
        })
        .await;

        let samples = seen.lock().unwrap().clone();
        let _ = std::fs::remove_dir_all(&dir);
        let best = samples.iter().max_by_key(|(_, done, _)| *done).cloned();
        eprintln!("piece-map samples: {} (best {:?})", samples.len(), best);
        let (total, done, _) = best.expect("no piece map ever arrived from a real torrent");
        assert!(total > 0, "torrent reported zero pieces");
        assert!(
            done > 0,
            "no piece completed in 45 s — no peers, not a code failure"
        );
    }
}
