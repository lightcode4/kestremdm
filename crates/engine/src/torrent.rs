use std::path::{Path, PathBuf};
use std::process::Stdio;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;
use tokio_util::sync::CancellationToken;
use url::Url;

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

#[derive(Debug, Clone, Copy)]
pub struct TorrentProgress {
    pub downloaded_bytes: u64,
    pub total_bytes: Option<u64>,
    pub speed_bps: u64,
    pub peers: usize,
}

/// Download a magnet link or `.torrent` using the detected BitTorrent backend (`aria2c` or `rqbit`).
pub async fn download_torrent<F>(
    uri: &str,
    dest_dir: &Path,
    cancel: CancellationToken,
    mut on_progress: F,
) -> Result<(), String>
where
    F: FnMut(TorrentProgress),
{
    let (name, bin_path) = find_torrent_backend().ok_or_else(|| {
        "No BitTorrent backend found. Install `aria2` (`brew install aria2`) or `rqbit` to download magnets/torrents.".to_string()
    })?;

    let mut cmd = Command::new(bin_path);
    match name {
        "aria2c" => {
            cmd.args([
                "--seed-time=0",
                "--summary-interval=1",
                "--console-log-level=notice",
                "-d",
                &dest_dir.to_string_lossy(),
                "--",
                uri,
            ]);
        }
        _ => {
            cmd.args(["download", "-o", &dest_dir.to_string_lossy(), "--", uri]);
        }
    }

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
