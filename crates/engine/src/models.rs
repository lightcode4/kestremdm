use crate::rss::RssFeed;
use crate::rules::RoutingRule;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DownloadStatus {
    Queued,
    Active,
    Paused,
    Verifying,
    Completed,
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum DownloadKind {
    #[default]
    Http,
    Stream,
    Torrent,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SegmentState {
    pub index: usize,
    pub start_byte: u64,
    pub end_byte: u64,
    pub downloaded_bytes: u64,
    pub speed_bps: u64,
    pub completed: bool,
    pub retries: u32,
    #[serde(default)]
    pub stolen: bool,
    /// Milliseconds from sending the latest request to receiving its response headers.
    #[serde(default)]
    pub ttfb_ms: Option<u32>,
    /// Why the latest retry happened, e.g. "HTTP 503" or "connection reset".
    #[serde(default)]
    pub last_error: Option<String>,
    /// SHA-256 of this segment's bytes, read back off disk once it completed.
    ///
    /// Offsets say what we believe is on disk; this says what is. On resume the
    /// two are compared, and a segment that does not match is fetched again
    /// instead of being trusted into a file that will fail its whole-file check.
    #[serde(default)]
    pub hash: Option<String>,
    /// How many bytes from `start_byte` that hash covers. A segment in flight is
    /// hashed as it is written and the digest is snapshotted with the offset, so
    /// the pair always describes the same prefix — otherwise resume would compare
    /// a digest of 3 MB against 4 MB of file and call every segment corrupt.
    #[serde(default)]
    pub hash_bytes: u64,
    /// Time split of the most recent ~250 ms measuring window: waiting on the network,
    /// writing to disk, and waiting on a bandwidth cap.
    #[serde(default)]
    pub net_ms: u32,
    #[serde(default)]
    pub disk_ms: u32,
    #[serde(default)]
    pub throttle_ms: u32,
    /// Milliseconds this segment has spent at less than half the speed of the
    /// fastest one. Work-stealing needs this to tell a congested connection from a
    /// single noisy sample. Measured in milliseconds, not windows: a slow segment
    /// only gets a handful of chunks, so a per-chunk counter would grow slowest
    /// exactly where it matters most.
    #[serde(default)]
    pub slow_ms: u32,
    /// Bytes on disk plus bytes being written this moment. Work-stealing splits
    /// after this point, so two workers never own the same byte. Only meaningful
    /// while the transfer runs, so it is not stored.
    #[serde(skip)]
    pub claimed_bytes: u64,
}

impl SegmentState {
    pub fn total_bytes(&self) -> u64 {
        if self.end_byte >= self.start_byte {
            self.end_byte - self.start_byte + 1
        } else {
            0
        }
    }

    pub fn remaining_bytes(&self) -> u64 {
        self.total_bytes().saturating_sub(self.downloaded_bytes)
    }

    pub fn progress_pct(&self) -> f64 {
        let total = self.total_bytes();
        if total == 0 {
            if self.completed { 100.0 } else { 0.0 }
        } else {
            ((self.downloaded_bytes as f64 / total as f64) * 100.0).clamp(0.0, 100.0)
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DownloadTask {
    pub id: String,
    pub url: String,
    #[serde(default)]
    pub mirrors: Vec<String>,
    pub filename: String,
    pub host: String,
    pub destination: PathBuf,
    #[serde(default)]
    pub file_exists: bool,
    pub total_bytes: Option<u64>,
    pub downloaded_bytes: u64,
    pub speed_bps: u64,
    pub resumable: bool,
    /// Wire protocol the origin answered with on the probe: "h2" or "http/1.1".
    /// HTTP/2 changes what "16 segments" costs, so the planner needs to know.
    #[serde(default)]
    pub protocol: Option<String>,
    pub status: DownloadStatus,
    #[serde(default)]
    pub kind: DownloadKind,
    pub segments: Vec<SegmentState>,
    #[serde(default)]
    pub headers: HashMap<String, String>,
    pub format_id: Option<String>,
    /// File stem for stream downloads when the requester named the file (e.g. the page title
    /// from the browser extension). `None` lets yt-dlp name the file from the video title.
    #[serde(default)]
    pub output_name: Option<String>,
    pub matched_rule_id: Option<String>,
    pub pipeline_note: Option<String>,
    pub peers: Option<usize>,
    pub sha256: Option<String>,
    pub expected_sha256: Option<String>,
    pub error: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    /// This download's own route, kept so a resumed task does not silently change
    /// networks halfway through.
    #[serde(default)]
    pub proxy: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AddDownloadRequest {
    pub url: String,
    #[serde(default)]
    pub mirrors: Vec<String>,
    pub destination_dir: Option<PathBuf>,
    pub filename: Option<String>,
    pub segments: Option<usize>,
    pub expected_sha256: Option<String>,
    #[serde(default)]
    pub headers: HashMap<String, String>,
    pub format_id: Option<String>,
    /// Force the yt-dlp stream pipeline even when the URL isn't a known stream host
    /// (e.g. a page with an embedded player detected by the browser extension).
    #[serde(default)]
    pub stream: bool,
    /// Route for this download only: `None` follows Settings, `"direct"` forces no
    /// proxy even when Settings has one, and a URL routes just this task.
    #[serde(default)]
    pub proxy: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct QueueConfig {
    pub max_concurrent_downloads: usize,
    pub max_per_host: usize,
    pub schedule_start_hour: Option<u8>,
    pub schedule_end_hour: Option<u8>,
}

impl Default for QueueConfig {
    fn default() -> Self {
        Self {
            max_concurrent_downloads: 4,
            // Four per host, not two. Two was a stand-in for a connection budget
            // the engine did not have: it kept the total near thirty-two sockets
            // by refusing to start a third download. With a measured budget in
            // place that ceiling is discovered rather than guessed, and four
            // concurrent downloads against a permissive host finish in half the
            // time — 4.1 s against 8.0 s for four 32 MB files.
            max_per_host: 4,
            schedule_start_hour: None,
            schedule_end_hour: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UrlProbeResult {
    pub url: String,
    pub filename: String,
    pub host: String,
    pub total_bytes: Option<u64>,
    pub resumable: bool,
    pub content_type: Option<String>,
    /// "h2" or "http/1.1", as negotiated. `None` when the server did not answer.
    #[serde(default)]
    pub protocol: Option<String>,
    pub is_stream: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StreamFormat {
    pub format_id: String,
    pub label: String,
    pub ext: String,
    pub resolution: Option<String>,
    pub filesize_approx: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StreamProbeResult {
    pub url: String,
    pub title: String,
    pub host: String,
    pub duration_secs: Option<u64>,
    pub formats: Vec<StreamFormat>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SidecarStatus {
    pub yt_dlp_available: bool,
    /// Where it was found, so "missing" can be told apart from "the wrong copy".
    #[serde(default)]
    pub yt_dlp_path: Option<String>,
    pub ffmpeg_available: bool,
    #[serde(default)]
    pub ffmpeg_path: Option<String>,
    pub torrent_backend: Option<String>,
}

/// Lifecycle of the localhost bridge, so the UI reports what is true rather than what was intended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BridgeStatus {
    NotStarted,
    Listening,
    Failed(String),
}

/// One decision the throughput probe made on a host, newest last.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProbeEventView {
    /// `engage`, `keep` or `revert`.
    pub kind: String,
    pub from: u32,
    pub to: u32,
    pub bw_bps: u64,
}

/// The throughput probe's state on one host: whether it is measuring, and what it
/// concluded the last few times. The UI uses this to answer "why four sockets?".
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProbeView {
    /// `warm`, `baseline`, `probing` or `trusted`.
    pub phase: String,
    pub yield_cap: u32,
    pub probes: u8,
    pub ceiling: u32,
    pub max: u32,
    pub bw_bps: u64,
    pub history: Vec<ProbeEventView>,
}

/// A per-host connection budget as the UI sees it.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostBudgetView {
    pub limit: u32,
    pub in_flight: u32,
    /// Present once the probe has looked at this host at least once.
    pub probe: Option<ProbeView>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TelemetrySnapshot {
    pub total_speed_bps: u64,
    pub active_downloads: usize,
    pub active_sockets: usize,
    /// The cap actually in force right now (the user's cap, or Call Mode's if stricter).
    pub speed_limit_bps: Option<u64>,
    /// The cap the user set, independent of Call Mode.
    pub user_speed_limit_bps: Option<u64>,
    pub call_mode: bool,
    pub auto_call_mode: bool,
    pub detected_call_app: Option<String>,
    pub bridge_port: u16,
    /// True only once the bridge socket is actually bound and accepting connections.
    pub bridge_listening: bool,
    /// Why the bridge could not start (e.g. the port is already in use), if it failed.
    pub bridge_error: Option<String>,
    /// Set when saved settings could not be loaded at startup, so the UI can say
    /// why the cap and schedule are back to their defaults.
    #[serde(default)]
    pub settings_error: Option<String>,
    /// Queued downloads wait until the user releases the queue.
    pub queue_held: bool,
    /// The proxy in force: `None`/`"system"` means system settings, otherwise the
    /// proxy URL. Shown in the UI so a silent corporate proxy is never a mystery.
    #[serde(default)]
    pub proxy: Option<String>,
    /// Browser yt-dlp borrows cookies from (`chrome`, `firefox`, …), or `None`.
    #[serde(default)]
    pub stream_cookie_browser: Option<String>,
    /// Whether a playlist URL means the whole list.
    #[serde(default)]
    pub stream_playlist: bool,
    pub bridge_token: String,
    pub sidecars: SidecarStatus,
    pub queue_config: QueueConfig,
    pub rules: Vec<RoutingRule>,
    pub rss_feeds: Vec<RssFeed>,
    pub downloads: Vec<DownloadTask>,
    /// "Why is this slow?" verdicts for active HTTP downloads, keyed by download id.
    #[serde(default)]
    pub diagnoses: HashMap<String, crate::diagnose::Diagnosis>,
    /// How many connections the engine is willing to open to each host right now,
    /// and how many it has open. A host that answers a burst with resets shows up
    /// here as a shrinking limit, which is the difference between "the server is
    /// slow" and "the server is refusing us".
    #[serde(default)]
    pub host_budgets: HashMap<String, HostBudgetView>,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The React side is typed against these exact names (`types.ts`,
    /// `ProbeView`). A silent rename here would compile on both sides and show
    /// nothing in the inspector.
    #[test]
    fn a_probe_view_serialises_to_the_names_the_ui_reads() {
        let view = HostBudgetView {
            limit: 4,
            in_flight: 3,
            probe: Some(ProbeView {
                phase: "baseline".into(),
                yield_cap: 4,
                probes: 2,
                ceiling: 4,
                max: 64,
                bw_bps: 5_000_000,
                history: vec![ProbeEventView {
                    kind: "keep".into(),
                    from: 8,
                    to: 4,
                    bw_bps: 5_000_000,
                }],
            }),
        };
        let json = serde_json::to_value(&view).unwrap();
        assert_eq!(json["limit"], 4);
        assert_eq!(json["inFlight"], 3);
        let probe = &json["probe"];
        assert_eq!(probe["yieldCap"], 4);
        assert_eq!(probe["bwBps"], 5_000_000);
        assert_eq!(probe["history"][0]["kind"], "keep");
        assert_eq!(probe["history"][0]["from"], 8);
        assert_eq!(probe["history"][0]["to"], 4);
    }
}
