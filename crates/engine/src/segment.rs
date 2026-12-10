use crate::models::{SegmentState, UrlProbeResult};
use crate::stream::is_stream_url;
use crate::throttle::BandwidthLimiter;
use futures_util::StreamExt;
use reqwest::header::{
    HeaderMap, HeaderName, HeaderValue, ACCEPT_ENCODING, ACCEPT_RANGES, CONTENT_DISPOSITION,
    CONTENT_LENGTH, CONTENT_TYPE, RANGE,
};
use reqwest::Client;
use std::collections::HashMap;
use std::path::Path;
use std::str::FromStr;
use std::sync::Arc;
use tokio::fs::OpenOptions;
use tokio::io::{AsyncSeekExt, AsyncWriteExt, SeekFrom};
use tokio::sync::RwLock;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;
use url::Url;

const MIN_SEGMENT_SIZE: u64 = 512 * 1024; // 512 KiB minimum per segment
const MIN_STEAL_REMAINING: u64 = 1024 * 1024; // 1 MiB minimum remaining before splitting
const MAX_TOTAL_SEGMENTS: usize = 64;
const MAX_RETRIES: u32 = 5;

/// Split `total_bytes` into balanced byte ranges for parallel downloading.
pub fn plan_segments(total_bytes: u64, requested_segments: usize) -> Vec<SegmentState> {
    if total_bytes == 0 {
        return vec![SegmentState {
            index: 0,
            start_byte: 0,
            end_byte: 0,
            downloaded_bytes: 0,
            speed_bps: 0,
            completed: true,
            retries: 0,
            stolen: false,
            ..Default::default()
        }];
    }

    let max_by_size = (total_bytes / MIN_SEGMENT_SIZE).max(1) as usize;
    let count = requested_segments.clamp(1, 32).min(max_by_size);
    let base_chunk = total_bytes / count as u64;
    let mut segments = Vec::with_capacity(count);

    for i in 0..count {
        let start = i as u64 * base_chunk;
        let end = if i == count - 1 {
            total_bytes - 1
        } else {
            (i as u64 + 1) * base_chunk - 1
        };
        segments.push(SegmentState {
            index: i,
            start_byte: start,
            end_byte: end,
            downloaded_bytes: 0,
            speed_bps: 0,
            completed: false,
            retries: 0,
            stolen: false,
            ..Default::default()
        });
    }

    segments
}

/// Dynamic work-stealing: find the incomplete segment with the largest remaining byte range,
/// bisect its remaining bytes in place, and append a new `stolen: true` segment for the idle worker.
pub fn try_steal_segment(segments: &mut Vec<SegmentState>) -> Option<usize> {
    if segments.len() >= MAX_TOTAL_SEGMENTS {
        return None;
    }

    let victim_idx = segments
        .iter()
        .enumerate()
        .filter(|(_, s)| !s.completed && s.remaining_bytes() >= MIN_STEAL_REMAINING)
        .max_by_key(|(_, s)| s.remaining_bytes())
        .map(|(idx, _)| idx)?;

    let victim = &mut segments[victim_idx];
    let current_pos = victim.start_byte + victim.downloaded_bytes;
    let remaining = victim.end_byte.saturating_sub(current_pos) + 1;
    if remaining < MIN_STEAL_REMAINING {
        return None;
    }

    let half = remaining / 2;
    let new_victim_end = current_pos + half - 1;
    let stolen_start = new_victim_end + 1;
    let stolen_end = victim.end_byte;

    victim.end_byte = new_victim_end;

    let new_index = segments.len();
    segments.push(SegmentState {
        index: new_index,
        start_byte: stolen_start,
        end_byte: stolen_end,
        downloaded_bytes: 0,
        speed_bps: 0,
        completed: false,
        retries: 0,
        stolen: true,
        ..Default::default()
    });

    Some(new_index)
}

pub fn build_header_map(headers: &HashMap<String, String>) -> HeaderMap {
    let mut map = HeaderMap::new();
    for (k, v) in headers {
        if let (Ok(name), Ok(val)) = (HeaderName::from_str(k), HeaderValue::from_str(v)) {
            map.insert(name, val);
        }
    }
    map
}

/// Probe a URL using HEAD (falling back to a 0-0 Range GET) to discover size, filename, and resumability.
pub async fn probe_url(
    client: &Client,
    raw_url: &str,
    extra_headers: &HashMap<String, String>,
) -> Result<UrlProbeResult, String> {
    let parsed = Url::parse(raw_url).map_err(|e| format!("Invalid URL: {e}"))?;
    let host = parsed.host_str().unwrap_or("unknown").to_string();
    let is_stream = is_stream_url(raw_url);
    let mut hmap = build_header_map(extra_headers);
    // Ask for the raw bytes so Content-Length is the on-disk size, not a compressed size.
    hmap.insert(ACCEPT_ENCODING, HeaderValue::from_static("identity"));

    let resp = match client.head(raw_url).headers(hmap.clone()).send().await {
        Ok(r) if r.status().is_success() => r,
        _ => client
            .get(raw_url)
            .headers(hmap)
            .header(RANGE, "bytes=0-0")
            .send()
            .await
            .map_err(|e| format!("Network probe failed: {e}"))?,
    };

    let headers = resp.headers();
    let total_bytes = headers
        .get(CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.parse::<u64>().ok());

    let accept_ranges = headers
        .get(ACCEPT_RANGES)
        .and_then(|v| v.to_str().ok())
        .map(|s| s.eq_ignore_ascii_case("bytes"))
        .unwrap_or(false);

    let resumable = accept_ranges || resp.status() == reqwest::StatusCode::PARTIAL_CONTENT;

    let content_type = headers
        .get(CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(|s| s.to_string());

    let filename = headers
        .get(CONTENT_DISPOSITION)
        .and_then(|v| v.to_str().ok())
        .and_then(parse_content_disposition_filename)
        .or_else(|| {
            parsed
                .path_segments()
                .and_then(|segs| segs.filter(|s| !s.is_empty()).next_back())
                .map(|s| s.to_string())
        })
        .unwrap_or_else(|| "download.bin".to_string());
    let filename = sanitize_filename(&filename);

    Ok(UrlProbeResult {
        url: raw_url.to_string(),
        filename,
        host,
        total_bytes,
        resumable,
        content_type,
        is_stream,
    })
}

/// Reduce an untrusted filename (from `Content-Disposition`, the URL path, or the browser bridge)
/// to a single safe path component so it can never escape the destination directory.
pub fn sanitize_filename(raw: &str) -> String {
    const FALLBACK: &str = "download.bin";
    // Keep only the final component, treating both `/` and `\` as separators.
    let last = raw.rsplit(['/', '\\']).next().unwrap_or("");
    let cleaned: String = last
        .chars()
        .map(|c| match c {
            c if c.is_control() => '_',
            ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
            c => c,
        })
        .collect();
    // Strip leading dots/whitespace (blocks `.`, `..`, hidden dotfiles) and trailing dots/spaces
    // (Windows silently drops them).
    let trimmed = cleaned
        .trim_start_matches(|c: char| c == '.' || c.is_whitespace())
        .trim_end_matches(|c: char| c == '.' || c.is_whitespace());
    if trimmed.is_empty() {
        return FALLBACK.to_string();
    }
    // Cap length at 255 bytes on a char boundary.
    let mut end = trimmed.len().min(255);
    while !trimmed.is_char_boundary(end) {
        end -= 1;
    }
    trimmed[..end].to_string()
}

fn parse_content_disposition_filename(header: &str) -> Option<String> {
    for part in header.split(';') {
        let trimmed = part.trim();
        if let Some(rest) = trimmed.strip_prefix("filename=") {
            let clean = rest.trim_matches('"').trim_matches('\'');
            if !clean.is_empty() {
                return Some(clean.to_string());
            }
        }
    }
    None
}

/// Attempt to auto-discover an official SHA-256 checksum sidecar (`<url>.sha256`) with a fast timeout.
pub async fn probe_auto_sha256(client: &Client, raw_url: &str) -> Option<String> {
    let sha_url = format!("{raw_url}.sha256");
    let resp = client
        .get(&sha_url)
        .timeout(std::time::Duration::from_secs(2))
        .send()
        .await
        .ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let body = resp.text().await.ok()?;
    parse_sha256_token(&body)
}

pub fn parse_sha256_token(text: &str) -> Option<String> {
    for token in text.split_whitespace() {
        let clean = token.trim();
        if clean.len() == 64 && clean.chars().all(|c| c.is_ascii_hexdigit()) {
            return Some(clean.to_lowercase());
        }
    }
    None
}

/// Worker loop: downloads its initial segment (round-robin across primary + mirror URLs),
/// then dynamically steals work from the slowest remaining segment until all ranges are complete.
pub async fn run_segment_worker(
    client: Client,
    urls: Vec<String>,
    dest_path: &Path,
    initial_index: usize,
    segments_state: Arc<RwLock<Vec<SegmentState>>>,
    extra_headers: HeaderMap,
    limiter: BandwidthLimiter,
    cancel: CancellationToken,
    use_range: bool,
) -> Result<(), String> {
    let mut current_index = initial_index;
    let url_count = urls.len().max(1);

    loop {
        let url = urls[current_index % url_count].clone();
        download_segment(
            client.clone(),
            url,
            dest_path,
            current_index,
            segments_state.clone(),
            extra_headers.clone(),
            limiter.clone(),
            cancel.clone(),
            use_range,
        )
        .await?;

        if cancel.is_cancelled() || !use_range {
            return Ok(());
        }

        // Dynamic work-stealing: grab half of the largest remaining active segment
        let stolen = {
            let mut guard = segments_state.write().await;
            try_steal_segment(&mut guard)
        };

        match stolen {
            Some(next_idx) => current_index = next_idx,
            None => return Ok(()),
        }
    }
}

/// Download a single byte-range segment to its exact offset in `dest_path`, honoring dynamic
/// `end_byte` truncation if another worker steals our tail.
async fn download_segment(
    client: Client,
    url: String,
    dest_path: &Path,
    seg_index: usize,
    segments_state: Arc<RwLock<Vec<SegmentState>>>,
    extra_headers: HeaderMap,
    limiter: BandwidthLimiter,
    cancel: CancellationToken,
    use_range: bool,
) -> Result<(), String> {
    loop {
        if cancel.is_cancelled() {
            return Ok(());
        }

        let (start_byte, start_offset, end_byte, already_done) = {
            let guard = segments_state.read().await;
            let seg = &guard[seg_index];
            if seg.completed {
                return Ok(());
            }
            (
                seg.start_byte,
                seg.start_byte + seg.downloaded_bytes,
                seg.end_byte,
                seg.downloaded_bytes,
            )
        };

        if use_range && start_offset > end_byte {
            let mut guard = segments_state.write().await;
            guard[seg_index].speed_bps = 0;
            guard[seg_index].completed = true;
            return Ok(());
        }

        // Byte offsets only line up with uncompressed bodies, so never negotiate compression.
        let mut req = client
            .get(&url)
            .headers(extra_headers.clone())
            .header(ACCEPT_ENCODING, "identity");
        if use_range {
            req = req.header(RANGE, format!("bytes={start_offset}-{end_byte}"));
        }

        let sent_at = Instant::now();
        let resp_res = tokio::select! {
            _ = cancel.cancelled() => return Ok(()),
            r = req.send() => r,
        };
        let ttfb_ms = sent_at.elapsed().as_millis().min(u32::MAX as u128) as u32;

        let resp = match resp_res {
            Ok(r) if r.status().is_success() => {
                segments_state.write().await[seg_index].ttfb_ms = Some(ttfb_ms);
                r
            }
            Ok(r) => {
                let code = r.status();
                if !record_retry(&segments_state, seg_index, format!("HTTP {}", code.as_u16())).await {
                    return Err(format!("Segment {seg_index} HTTP error {code}"));
                }
                tokio::time::sleep(std::time::Duration::from_millis(600)).await;
                continue;
            }
            Err(e) => {
                let why = if e.is_timeout() {
                    "timed out".to_string()
                } else if e.is_connect() {
                    "could not connect".to_string()
                } else {
                    "network error".to_string()
                };
                if !record_retry(&segments_state, seg_index, why).await {
                    return Err(format!("Segment {seg_index} network error: {e}"));
                }
                tokio::time::sleep(std::time::Duration::from_millis(600)).await;
                continue;
            }
        };

        let mut file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .open(dest_path)
            .await
            .map_err(|e| format!("Failed to open destination file: {e}"))?;

        file.seek(SeekFrom::Start(start_offset))
            .await
            .map_err(|e| format!("Failed to seek segment offset: {e}"))?;

        let mut stream = resp.bytes_stream();
        let mut window_bytes: u64 = 0;
        let mut window_start = Instant::now();
        let mut local_downloaded = already_done;
        // Where this window's time went: network wait / disk write / bandwidth-cap wait
        let (mut win_net, mut win_disk, mut win_throttle) = (0u128, 0u128, 0u128);

        let mut stream_failed = false;
        loop {
            let wait_start = Instant::now();
            let chunk_opt = tokio::select! {
                _ = cancel.cancelled() => {
                    let _ = file.flush().await;
                    let mut guard = segments_state.write().await;
                    guard[seg_index].speed_bps = 0;
                    return Ok(());
                }
                next = stream.next() => next,
            };

            match chunk_opt {
                Some(Ok(chunk)) => {
                    win_net += wait_start.elapsed().as_micros();
                    let cap_start = Instant::now();
                    limiter.acquire(chunk.len()).await;
                    win_throttle += cap_start.elapsed().as_micros();

                    // Re-check dynamic end_byte in case a work-stealer shortened our tail
                    let write_slice = if use_range {
                        let current_end = segments_state.read().await[seg_index].end_byte;
                        let current_pos = start_byte + local_downloaded;
                        if current_pos > current_end {
                            break;
                        }
                        let allowed = (current_end - current_pos + 1) as usize;
                        &chunk[..chunk.len().min(allowed)]
                    } else {
                        &chunk[..]
                    };

                    if write_slice.is_empty() {
                        break;
                    }

                    let disk_start = Instant::now();
                    file.write_all(write_slice)
                        .await
                        .map_err(|e| format!("Disk write error: {e}"))?;
                    win_disk += disk_start.elapsed().as_micros();

                    let n = write_slice.len() as u64;
                    local_downloaded += n;
                    window_bytes += n;

                    let elapsed = window_start.elapsed().as_secs_f64();
                    let finished_early = {
                        let mut guard = segments_state.write().await;
                        guard[seg_index].downloaded_bytes = local_downloaded;
                        if elapsed >= 0.25 {
                            let seg = &mut guard[seg_index];
                            seg.speed_bps = (window_bytes as f64 / elapsed) as u64;
                            seg.net_ms = (win_net / 1000).min(u32::MAX as u128) as u32;
                            seg.disk_ms = (win_disk / 1000).min(u32::MAX as u128) as u32;
                            seg.throttle_ms = (win_throttle / 1000).min(u32::MAX as u128) as u32;
                            (win_net, win_disk, win_throttle) = (0, 0, 0);
                            window_bytes = 0;
                            window_start = Instant::now();
                        }
                        use_range && (start_byte + local_downloaded) > guard[seg_index].end_byte
                    };

                    if finished_early {
                        break;
                    }
                }
                Some(Err(_)) => {
                    stream_failed = true;
                    break;
                }
                None => break,
            }
        }

        let _ = file.flush().await;

        if stream_failed {
            if !record_retry(&segments_state, seg_index, "connection dropped mid-transfer".into()).await {
                return Err(format!("Segment {seg_index} stream interrupted"));
            }
            tokio::time::sleep(std::time::Duration::from_millis(600)).await;
            continue;
        }

        let mut guard = segments_state.write().await;
        guard[seg_index].downloaded_bytes = local_downloaded;
        guard[seg_index].speed_bps = 0;
        guard[seg_index].completed = true;
        return Ok(());
    }
}

async fn record_retry(
    segments_state: &Arc<RwLock<Vec<SegmentState>>>,
    seg_index: usize,
    reason: String,
) -> bool {
    let mut guard = segments_state.write().await;
    guard[seg_index].retries += 1;
    guard[seg_index].speed_bps = 0;
    guard[seg_index].last_error = Some(reason);
    guard[seg_index].retries <= MAX_RETRIES
}
