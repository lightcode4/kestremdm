use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use url::Url;

use crate::piece;

#[derive(Debug, Clone)]
pub struct MagnetMetadata {
    pub info_hash: String,
    pub display_name: String,
    pub exact_length: Option<u64>,
    pub trackers: Vec<String>,
}

pub fn is_torrent_or_magnet(raw_url: &str) -> bool {
    let lower = raw_url.to_lowercase();
    lower.starts_with("magnet:?") || lower.ends_with(".torrent")
}

/// Parse a `magnet:?xt=urn:btih:...` URI natively in pure Rust.
pub fn parse_magnet(uri: &str) -> Result<MagnetMetadata, String> {
    if !uri.starts_with("magnet:?") {
        return Err("Not a valid magnet URI".into());
    }
    let parsed = Url::parse(uri).map_err(|e| format!("Invalid magnet URI: {e}"))?;

    let mut info_hash = None;
    let mut display_name = None;
    let mut exact_length = None;
    let mut trackers = Vec::new();

    for (k, v) in parsed.query_pairs() {
        match k.as_ref() {
            "xt" => {
                if let Some(h) = v.strip_prefix("urn:btih:") {
                    info_hash = Some(h.to_lowercase());
                } else if let Some(h) = v.strip_prefix("urn:btmh:1220") {
                    info_hash = Some(h.to_lowercase());
                }
            }
            "dn" => {
                if !v.trim().is_empty() {
                    display_name = Some(v.to_string());
                }
            }
            "xl" => {
                exact_length = v.parse::<u64>().ok();
            }
            "tr" => {
                trackers.push(v.to_string());
            }
            _ => {}
        }
    }

    let hash = info_hash.ok_or_else(|| "Magnet URI missing xt=urn:btih info_hash".to_string())?;
    let name = display_name.unwrap_or_else(|| format!("torrent_{}", &hash[..hash.len().min(12)]));

    Ok(MagnetMetadata {
        info_hash: hash,
        display_name: name,
        exact_length,
        trackers,
    })
}

pub fn find_torrent_backend() -> Option<(&'static str, PathBuf)> {
    for bin in ["aria2c", "rqbit"] {
        let candidates = [
            PathBuf::from(format!("/opt/homebrew/bin/{bin}")),
            PathBuf::from(format!("/usr/local/bin/{bin}")),
            PathBuf::from(format!("/usr/bin/{bin}")),
        ];
        for c in candidates {
            if c.exists() {
                return Some((bin, c));
            }
        }
        if let Ok(path_var) = std::env::var("PATH") {
            for dir in std::env::split_paths(&path_var) {
                let full = dir.join(bin);
                if full.exists() {
                    return Some((bin, full));
                }
            }
        }
    }
    None
}

#[derive(Debug, Clone)]
pub struct TorrentProgress {
    pub downloaded_bytes: u64,
    pub total_bytes: Option<u64>,
    pub speed_bps: u64,
    pub peers: usize,
    /// One `true` per completed piece, when the backend exposes a bitfield.
    /// `None` means "unknown", not "nothing done" — the caller falls back to
    /// slicing the overall ratio, which is what the app did before.
    pub pieces: Option<Vec<bool>>,
    pub state: Option<String>,
}

/// Download a magnet link or `.torrent` using the detected BitTorrent backend (`aria2c` or `rqbit`).
pub async fn download_torrent<F>(
    uri: &str,
    dest_dir: &Path,
    cancel: CancellationToken,
    on_progress: F,
) -> Result<(), String>
where
    F: FnMut(TorrentProgress),
{
    let (name, bin_path) = find_torrent_backend().ok_or_else(|| {
        "No BitTorrent backend found. Install `aria2` (`brew install aria2`) or `rqbit` to download magnets/torrents.".to_string()
    })?;

    if name == "aria2c" {
        download_with_aria2(&bin_path, uri, dest_dir, cancel, on_progress).await
    } else {
        download_console(&name, &bin_path, uri, dest_dir, cancel, on_progress).await
    }
}

/// aria2 with its JSON-RPC endpoint on a loopback port we picked, so progress can
/// carry the real piece bitfield. Console lines are still parsed, but only until
/// the first RPC answer arrives: once pieces are known, the coarser totals would
/// only fight with them.
async fn download_with_aria2<F>(
    bin_path: &Path,
    uri: &str,
    dest_dir: &Path,
    cancel: CancellationToken,
    mut on_progress: F,
) -> Result<(), String>
where
    F: FnMut(TorrentProgress),
{
    let port =
        piece::free_port().ok_or_else(|| "No free loopback port for aria2 RPC".to_string())?;
    let secret = piece::rpc_secret();

    let mut cmd = Command::new(bin_path);
    cmd.args([
        "--seed-time=0",
        "--summary-interval=1",
        "--console-log-level=notice",
        "--enable-rpc",
        "--rpc-listen-all=false",
        &format!("--rpc-listen-port={port}"),
        &format!("--rpc-secret={secret}"),
        "-d",
        &dest_dir.to_string_lossy(),
        "--",
        uri,
    ]);
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("Failed to spawn aria2c: {e}"))?;

    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| "Failed to capture aria2c stdout".to_string())?;
    let mut reader = BufReader::new(stdout).lines();

    let (tx, mut rx) = mpsc::channel::<TorrentProgress>(32);
    let rpc_seen = Arc::new(AtomicBool::new(false));
    let stop = CancellationToken::new();
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(3))
        .build()
        .map_err(|e| format!("Failed to build aria2 RPC client: {e}"))?;

    let poller = {
        let stop = stop.clone();
        let rpc_seen = rpc_seen.clone();
        let tx = tx.clone();
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = stop.cancelled() => break,
                    _ = tokio::time::sleep(piece::RPC_POLL) => {}
                }
                if let Some(status) = piece::poll_active(&client, port, &secret).await {
                    let progress = TorrentProgress {
                        downloaded_bytes: status.downloaded_bytes,
                        total_bytes: status.total_bytes,
                        speed_bps: status.speed_bps,
                        peers: status.peers,
                        pieces: status.pieces,
                        state: status.state,
                    };
                    if progress.pieces.is_some() {
                        rpc_seen.store(true, Ordering::Relaxed);
                    }
                    if tx.send(progress).await.is_err() {
                        break;
                    }
                }
            }
        })
    };

    let result: Result<(), String> = loop {
        tokio::select! {
            _ = cancel.cancelled() => {
                let _ = child.kill().await;
                break Ok(());
            }
            maybe = rx.recv() => {
                match maybe {
                    Some(p) => on_progress(p),
                    None => break Ok(()),
                }
            }
            line = reader.next_line() => {
                match line {
                    Ok(Some(l)) => {
                        if !rpc_seen.load(Ordering::Relaxed) {
                            if let Some(p) = parse_aria2_progress(&l) {
                                on_progress(p);
                            }
                        }
                    }
                    Ok(None) => break Ok(()),
                    Err(_) => break Ok(()),
                }
            }
        }
    };

    stop.cancel();
    poller.abort();
    let status = child
        .wait()
        .await
        .map_err(|e| format!("aria2c wait failed: {e}"))?;
    result?;
    if !status.success() {
        return Err(format!("aria2c exited with status {status}"));
    }
    Ok(())
}

/// rqbit path: no RPC bitfield we rely on, so progress stays at totals.
async fn download_console<F>(
    name: &str,
    bin_path: &Path,
    uri: &str,
    dest_dir: &Path,
    cancel: CancellationToken,
    mut on_progress: F,
) -> Result<(), String>
where
    F: FnMut(TorrentProgress),
{
    let mut cmd = Command::new(bin_path);
    cmd.args(["download", "-o", &dest_dir.to_string_lossy(), "--", uri]);
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("Failed to spawn {name}: {e}"))?;

    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| format!("Failed to capture {name} stdout"))?;
    let mut reader = BufReader::new(stdout).lines();

    loop {
        tokio::select! {
            _ = cancel.cancelled() => {
                let _ = child.kill().await;
                return Ok(());
            }
            line = reader.next_line() => {
                match line {
                    Ok(Some(l)) => {
                        if let Some(p) = parse_aria2_progress(&l) {
                            on_progress(p);
                        }
                    }
                    Ok(None) => break,
                    Err(_) => break,
                }
            }
        }
    }

    let status = child
        .wait()
        .await
        .map_err(|e| format!("{name} wait failed: {e}"))?;

    if !status.success() {
        return Err(format!("{name} exited with status {status}"));
    }

    Ok(())
}

/// Parse aria2c progress lines such as `[#1a2b3c 12MiB/100MiB(12%) CN:8 SD:4 DL:4.5MiB]`
pub fn parse_aria2_progress(line: &str) -> Option<TorrentProgress> {
    if !line.contains("DL:") || !line.contains('/') {
        return None;
    }
    let dl_idx = line.find("DL:")?;
    let dl_rest = &line[dl_idx + 3..];
    let dl_token = dl_rest
        .split(|c: char| c.is_whitespace() || c == ']')
        .next()?;
    let speed_bps = parse_human_bytes(dl_token).unwrap_or(0);

    let peers = line
        .find("CN:")
        .and_then(|i| {
            line[i + 3..]
                .split(|c: char| !c.is_ascii_digit())
                .next()
                .and_then(|s| s.parse::<usize>().ok())
        })
        .unwrap_or(0);

    let slash_token = line
        .split_whitespace()
        .find(|t| t.contains('/') && (t.contains("B") || t.contains("iB")))?;
    let (done_s, total_part) = slash_token.split_once('/')?;
    let total_s = total_part.split('(').next().unwrap_or(total_part);

    let downloaded_bytes = parse_human_bytes(done_s).unwrap_or(0);
    let total_bytes = parse_human_bytes(total_s);

    Some(TorrentProgress {
        downloaded_bytes,
        total_bytes,
        speed_bps,
        peers,
        pieces: None,
        state: None,
    })
}

fn parse_human_bytes(s: &str) -> Option<u64> {
    let trimmed = s.trim();
    let split_idx = trimmed
        .find(|c: char| !c.is_ascii_digit() && c != '.')
        .unwrap_or(trimmed.len());
    let num = trimmed[..split_idx].parse::<f64>().ok()?;
    let unit = trimmed[split_idx..].to_ascii_lowercase();
    let mult = match unit.as_str() {
        "gib" | "gb" => 1024.0 * 1024.0 * 1024.0,
        "mib" | "mb" => 1024.0 * 1024.0,
        "kib" | "kb" => 1024.0,
        _ => 1.0,
    };
    Some((num * mult) as u64)
}
