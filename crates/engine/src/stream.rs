use crate::models::{SidecarStatus, StreamFormat, StreamProbeResult};
use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::process::Stdio;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;
use tokio_util::sync::CancellationToken;
use url::Url;

const STREAM_HOSTS: &[&str] = &[
    "youtube.com",
    "youtu.be",
    "vimeo.com",
    "twitch.tv",
    "dailymotion.com",
    "tiktok.com",
    "twitter.com",
    "x.com",
    "soundcloud.com",
];

pub fn is_stream_url(raw_url: &str) -> bool {
    let lower = raw_url.to_lowercase();
    if lower.contains(".m3u8") || lower.contains(".mpd") {
        return true;
    }
    if let Ok(parsed) = Url::parse(raw_url) {
        if let Some(host) = parsed.host_str() {
            let h = host.to_lowercase();
            return STREAM_HOSTS
                .iter()
                .any(|sh| h == *sh || h.ends_with(&format!(".{sh}")));
        }
    }
    false
}

fn find_binary(name: &str) -> Option<PathBuf> {
    // Shipped sidecars come first: a copy placed next to the app must win over the
    // one on PATH, or a machine with an old Homebrew yt-dlp would keep using it.
    let mut shipped = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            // Linux packages do not put resources next to the executable. Tauri
            // installs the deb/rpm into /usr/bin/<binary> and the resources into
            // /usr/lib/<productName>/ — measured from the 0.4.3 deb, whose tree is
            // /usr/bin/kestrem-app + /usr/lib/KestremDM/sidecars/{ffmpeg,ffprobe,
            // yt-dlp}. An AppImage has the same shape inside its squashfs mount,
            // so one relative walk covers both. KESTREM_SIDECARS_DIR lets a
            // packager that lands somewhere else point at it explicitly.
            //
            // This block comes *before* the `<exe dir>/<name>` entries, because on
            // Linux the executable sits in /usr/bin next to Ubuntu's own 301,544 B
            // ffmpeg 4.4.2 stub: in the other order the installed 0.4.3 deb
            // reported ffmpegPath=/usr/bin/ffmpeg while the 147 MB packaged copy
            // sat unused. Measured, then fixed.
            #[cfg(target_os = "linux")]
            {
                if let Some(prefix) = dir.parent() {
                    for product in ["KestremDM", "kestremdm", "kestrem-app"] {
                        shipped.push(prefix.join("lib").join(product).join("sidecars").join(name));
                        shipped.push(prefix.join("lib").join(product).join(name));
                    }
                    shipped.push(prefix.join("share").join("KestremDM").join("sidecars").join(name));
                }
                if let Ok(explicit) = std::env::var("KESTREM_SIDECARS_DIR") {
                    shipped.push(PathBuf::from(explicit).join(name));
                }
            }
            shipped.push(dir.join(name));
            shipped.push(dir.join("sidecars").join(name));
            #[cfg(windows)]
            {
                shipped.push(dir.join(format!("{name}.exe")));
                shipped.push(dir.join("sidecars").join(format!("{name}.exe")));
            }
            #[cfg(target_os = "macos")]
            {
                // <app>/Contents/MacOS/kestrem-app → <app>/Contents/Resources/sidecars
                if let Some(contents) = dir.parent() {
                    shipped.push(contents.join("Resources").join(name));
                    shipped.push(contents.join("Resources").join("sidecars").join(name));
                }
            }
        }
    }
    for c in shipped {
        if c.is_file() {
            return Some(c);
        }
    }
    let candidates = [
        PathBuf::from(format!("/opt/homebrew/bin/{name}")),
        PathBuf::from(format!("/usr/local/bin/{name}")),
        PathBuf::from(format!("/usr/bin/{name}")),
    ];
    for c in candidates {
        if c.exists() {
            return Some(c);
        }
    }
    if let Ok(path_var) = std::env::var("PATH") {
        for dir in std::env::split_paths(&path_var) {
            let full = dir.join(name);
            if full.exists() {
                return Some(full);
            }
            #[cfg(windows)]
            {
                let exe = dir.join(format!("{name}.exe"));
                if exe.exists() {
                    return Some(exe);
                }
            }
        }
    }
    None
}

/// The message shown when a media tool is missing.
///
/// It used to be `brew install yt-dlp ffmpeg` on every platform, which is the
/// wrong instruction on Windows and on Linux — and the wrong framing even on
/// macOS, where the shipped build is supposed to carry these binaries. Name what
/// was looked at, then the right installer for this OS.
fn missing_tool(name: &str) -> String {
    let install = if cfg!(windows) {
        "winget install yt-dlp.yt-dlp Gyan.FFmpeg"
    } else if cfg!(target_os = "macos") {
        "brew install yt-dlp ffmpeg"
    } else {
        "pipx install yt-dlp, plus ffmpeg from your distribution"
    };
    format!(
        "{name} not found. Looked next to the app (sidecars/), in the system paths and on PATH. \
         Install it with `{install}`, or use a build that bundles the media tools — Settings → \
         Media shows the paths the engine resolved."
    )
}

/// Run the media tool once in the background. macOS scans a program's files the first
/// time it starts after an install, which took 14 s for yt-dlp; this way nobody waits
/// for it on their first video.
#[cfg(target_os = "macos")]
pub fn warm_up() {
    let Some(yt_dlp) = find_binary("yt-dlp") else { return };
    tokio::spawn(async move {
        let _ = Command::new(yt_dlp)
            .arg("--version")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .await;
    });
}

pub fn detect_sidecars() -> SidecarStatus {
    let yt_dlp = find_binary("yt-dlp");
    let ffmpeg = find_binary("ffmpeg");
    SidecarStatus {
        yt_dlp_available: yt_dlp.is_some(),
        yt_dlp_path: yt_dlp.map(|p| p.to_string_lossy().into_owned()),
        ffmpeg_available: ffmpeg.is_some(),
        ffmpeg_path: ffmpeg.map(|p| p.to_string_lossy().into_owned()),
        torrent_backend: crate::torrent::find_torrent_backend().map(|(name, _)| name.to_string()),
    }
}

/// yt-dlp wants one proxy string; "system" and empty mean "use my defaults", and
/// yt-dlp already honours the same environment variables, so they pass through.
fn ytdlp_proxy(proxy: Option<&str>) -> Option<&str> {
    proxy.map(str::trim).filter(|p| !p.is_empty() && *p != "system")
}

pub async fn probe_stream(
    raw_url: &str,
    proxy: Option<&str>,
    cookie_browser: Option<&str>,
) -> Result<StreamProbeResult, String> {
    let yt_dlp = find_binary("yt-dlp").ok_or_else(|| missing_tool("yt-dlp"))?;

    let mut cmd = Command::new(yt_dlp);
    cmd.args(["--dump-single-json", "--no-playlist", "--no-warnings"]);
    // yt-dlp reaches the network on its own, so it has to be told the route
    // separately: a proxy that covers the engine but not the video download is
    // worse than no proxy, because only some links fail.
    // Only the allowlisted names reach here (settings.rs sanitizes), so the value
    // cannot smuggle a flag into argv.
    if let Some(browser) = cookie_browser.map(str::trim).filter(|b| !b.is_empty()) {
        cmd.args(["--cookies-from-browser", browser]);
    }

    if let Some(authority) = ytdlp_proxy(proxy) {
        cmd.arg("--proxy").arg(authority);
    }
    cmd.args(["--", raw_url]);
    let output = cmd
        .output()
        .await
        .map_err(|e| format!("Failed to invoke yt-dlp: {e}"))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!("yt-dlp probe failed: {}", stderr.trim()));
    }

    let json: serde_json::Value =
        serde_json::from_slice(&output.stdout).map_err(|e| format!("Invalid yt-dlp JSON: {e}"))?;

    let title = json["title"]
        .as_str()
        .unwrap_or("stream_video")
        .to_string();
    let duration_secs = json["duration"].as_u64();
    let host = Url::parse(raw_url)
        .ok()
        .and_then(|u| u.host_str().map(String::from))
        .unwrap_or_else(|| "stream".to_string());

    let mut formats = vec![
        StreamFormat {
            format_id: "bestvideo+bestaudio/best".to_string(),
            label: "Best Quality (Auto Remux)".to_string(),
            ext: "mp4".to_string(),
            resolution: Some("Best".to_string()),
            filesize_approx: None,
        },
        StreamFormat {
            format_id: "bestvideo[height<=1080]+bestaudio/best[height<=1080]".to_string(),
            label: "1080p HD".to_string(),
            ext: "mp4".to_string(),
            resolution: Some("1080p".to_string()),
            filesize_approx: None,
        },
        StreamFormat {
            format_id: "bestvideo[height<=720]+bestaudio/best[height<=720]".to_string(),
            label: "720p HD".to_string(),
            ext: "mp4".to_string(),
            resolution: Some("720p".to_string()),
            filesize_approx: None,
        },
        StreamFormat {
            format_id: "bestaudio/best".to_string(),
            label: "Audio Only".to_string(),
            ext: "m4a".to_string(),
            resolution: Some("Audio".to_string()),
            filesize_approx: None,
        },
    ];

    // Also include top direct formats if present
    if let Some(arr) = json["formats"].as_array() {
        for f in arr.iter().rev().take(4) {
            if let (Some(id), Some(ext)) = (f["format_id"].as_str(), f["ext"].as_str()) {
                let res = f["resolution"].as_str().map(String::from);
                let note = f["format_note"].as_str().unwrap_or(ext);
                formats.push(StreamFormat {
                    format_id: id.to_string(),
                    label: format!("{note} ({ext})"),
                    ext: ext.to_string(),
                    resolution: res,
                    filesize_approx: f["filesize"]
                        .as_u64()
                        .or_else(|| f["filesize_approx"].as_u64()),
                });
            }
        }
    }

    Ok(StreamProbeResult {
        url: raw_url.to_string(),
        title,
        host,
        duration_secs,
        formats,
    })
}

#[derive(Debug, Clone, Copy)]
pub struct StreamProgress {
    pub downloaded_bytes: u64,
    pub total_bytes: Option<u64>,
    pub speed_bps: u64,
}

/// Download a stream via `yt-dlp` (with `ffmpeg` remuxing when available) and report live progress.
pub async fn download_stream<F>(
    raw_url: &str,
    proxy: Option<&str>,
    dest_dir: &Path,
    format_id: Option<&str>,
    headers: &HashMap<String, String>,
    output_stem: Option<&str>,
    // Browser whose cookie jar yt-dlp may read, e.g. `chrome`. Login-walled sites
    // (Instagram, X, members-only YouTube) answer only with a session.
    cookie_browser: Option<&str>,
    // Follow a playlist instead of the single item a URL points at.
    playlist: bool,
    cancel: CancellationToken,
    mut on_progress: F,
) -> Result<PathBuf, String>
where
    F: FnMut(StreamProgress),
{
    let yt_dlp = find_binary("yt-dlp").ok_or_else(|| missing_tool("yt-dlp"))?;

    let mut cmd = Command::new(yt_dlp);
    let out_template = dest_dir.join(output_template_name(output_stem));
    // With a title-based template the engine cannot guess the name yt-dlp chose, and
    // the progress line reports only the stream before ffmpeg merges audio into it —
    // 252 KB of a 476 KB file. The move step knows the final path, so ask for it.
    let sidecar = dest_dir.join(format!(
        ".kestrem-stream-{}-{}.paths",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    cmd.args([
        "--print-to-file",
        "after_move:filepath",
        &sidecar.to_string_lossy(),
    ]);
    cmd.args([
        "--newline",
        // Streams come in pieces of a few seconds, and yt-dlp's default is to fetch
        // them one by one: 60 pieces took 38.1 s that way and 6.4 s eight at a time.
        "--concurrent-fragments",
        "8",
        if playlist { "--yes-playlist" } else { "--no-playlist" },
        "--progress-template",
        "download:KESTREM|%(progress.downloaded_bytes)s|%(progress.total_bytes)s|%(progress.total_bytes_estimate)s|%(progress.speed)s",
        "-o",
        &out_template.to_string_lossy(),
    ]);

    if let Some(browser) = cookie_browser.map(str::trim).filter(|b| !b.is_empty()) {
        cmd.args(["--cookies-from-browser", browser]);
    }

    if let Some(authority) = ytdlp_proxy(proxy) {
        cmd.arg("--proxy").arg(authority);
    }

    if let Some(fmt) = format_id {
        cmd.args(["-f", fmt]);
    }
    // Forward the browser's Referer / User-Agent / Cookie so CDNs that check them still serve us.
    for arg in header_args(headers) {
        cmd.arg("--add-header").arg(arg);
    }
    if let Some(ffmpeg) = find_binary("ffmpeg") {
        cmd.args(["--ffmpeg-location", &ffmpeg.to_string_lossy()]);
        cmd.args(["--merge-output-format", "mp4"]);
    }

    // `--` ends option parsing so a URL beginning with `-` can never be read as a flag.
    cmd.arg("--").arg(raw_url);
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("Failed to spawn yt-dlp: {e}"))?;

    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| "Failed to capture yt-dlp stdout".to_string())?;
    let mut reader = BufReader::new(stdout).lines();

    // Drain stderr concurrently: an unread pipe fills up and blocks yt-dlp. Keep the tail for errors.
    let stderr_tail: Arc<Mutex<VecDeque<String>>> = Arc::new(Mutex::new(VecDeque::new()));
    if let Some(stderr) = child.stderr.take() {
        let tail = stderr_tail.clone();
        tokio::spawn(async move {
            let mut lines = BufReader::new(stderr).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                let line = line.trim().to_string();
                if line.is_empty() {
                    continue;
                }
                if let Ok(mut t) = tail.lock() {
                    if t.len() == 5 {
                        t.pop_front();
                    }
                    t.push_back(line);
                }
            }
        });
    }

    loop {
        tokio::select! {
            _ = cancel.cancelled() => {
                let _ = child.kill().await;
                let _ = std::fs::remove_file(&sidecar);
                return Ok(dest_dir.to_path_buf());
            }
            line = reader.next_line() => {
                match line {
                    Ok(Some(l)) => {
                        if let Some(p) = parse_progress_line(&l) {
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
        .map_err(|e| format!("yt-dlp wait failed: {e}"))?;

    if !status.success() {
        let _ = std::fs::remove_file(&sidecar);
        let detail = stderr_tail
            .lock()
            .ok()
            .and_then(|t| t.iter().rev().find(|l| l.contains("ERROR")).or(t.back()).cloned());
        return Err(match detail {
            Some(d) => format!("yt-dlp failed ({status}): {d}"),
            None => format!("yt-dlp exited with status {status}"),
        });
    }

    let produced = std::fs::read_to_string(&sidecar)
        .ok()
        .and_then(|t| t.lines().rev().find(|l| !l.trim().is_empty()).map(|l| PathBuf::from(l.trim())))
        .filter(|p| p.exists());
    let _ = std::fs::remove_file(&sidecar);
    Ok(produced.unwrap_or_else(|| dest_dir.to_path_buf()))
}

/// yt-dlp output template: the requested stem (with `%` escaped for yt-dlp's template syntax),
/// or the video's own title.
pub fn output_template_name(output_stem: Option<&str>) -> String {
    match output_stem.map(str::trim).filter(|s| !s.is_empty()) {
        Some(stem) => format!("{}.%(ext)s", stem.replace('%', "%%")),
        None => "%(title)s.%(ext)s".to_string(),
    }
}

/// `Name:Value` pairs for `--add-header`, skipping anything that could smuggle extra headers.
pub fn header_args(headers: &HashMap<String, String>) -> Vec<String> {
    let mut out: Vec<String> = headers
        .iter()
        .filter(|(k, v)| {
            let k = k.trim();
            !k.is_empty()
                && !k.contains(':')
                && !k.contains(['\r', '\n'])
                && !v.contains(['\r', '\n'])
        })
        .map(|(k, v)| format!("{}:{}", k.trim(), v.trim()))
        .collect();
    out.sort();
    out
}

pub fn parse_progress_line(line: &str) -> Option<StreamProgress> {
    let rest = line.trim().strip_prefix("KESTREM|")?;
    let parts: Vec<&str> = rest.split('|').collect();
    if parts.len() < 4 {
        return None;
    }
    let downloaded_bytes = parts[0].parse::<f64>().ok().map(|v| v as u64).unwrap_or(0);
    let total_bytes = parts[1]
        .parse::<f64>()
        .ok()
        .or_else(|| parts[2].parse::<f64>().ok())
        .map(|v| v as u64);
    let speed_bps = parts[3].parse::<f64>().ok().map(|v| v as u64).unwrap_or(0);

    Some(StreamProgress {
        downloaded_bytes,
        total_bytes,
        speed_bps,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_tool_names_the_sidecar_dir_and_this_platform() {
        let msg = missing_tool("yt-dlp");
        // The directory the build actually ships into, so a user can look.
        assert!(msg.contains("sidecars/"), "{msg}");
        assert!(msg.contains("Settings → Media"), "{msg}");
        // And the installer that applies here, not the one for another OS.
        let expected = if cfg!(windows) {
            "winget install yt-dlp.yt-dlp"
        } else if cfg!(target_os = "macos") {
            "brew install yt-dlp ffmpeg"
        } else {
            "pipx install yt-dlp"
        };
        assert!(msg.contains(expected), "{msg}");
        if !cfg!(target_os = "macos") {
            assert!(!msg.contains("brew install"), "wrong-OS advice leaked: {msg}");
        }
    }
}
