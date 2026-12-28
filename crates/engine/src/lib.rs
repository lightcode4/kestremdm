pub mod autocall;
pub mod batch;
pub mod bridge;
pub mod connpool;
pub mod grabber;
pub mod hash;
pub mod hostbudget;
pub mod mirrors;
pub mod models;
pub mod diagnose;
pub mod native_host;
pub mod rss;
pub mod rules;
pub mod segment;
pub mod settings;
pub mod store;
pub mod stream;
pub mod sysproxy;
pub mod throttle;
/// How many cells a torrent's piece map is squeezed into for display. A torrent
/// can have thousands of pieces and the row has room for this many.
const PIECE_BUCKETS: usize = 64;
pub mod piece;
pub mod torrent;
pub mod updater;

use chrono::{Local, Timelike, Utc};
use grabber::{grab_links_from_page, GrabbedLink};
use models::{
    AddDownloadRequest, BridgeStatus, DownloadKind, DownloadStatus, DownloadTask, QueueConfig,
    SegmentState,
    SidecarStatus, StreamProbeResult, TelemetrySnapshot, UrlProbeResult,
};
use reqwest::{Client, Url};
use rss::{fetch_feed_entries, RssFeed};
use rules::{default_rules, match_rule, run_post_pipeline, RoutingRule};
use updater::{check_for_update, UpdateCheckResult};
use hostbudget::{HostBudget, ProfileKind};
use segment::{
    build_header_map, plan_segments, probe_auto_sha256, probe_url, run_segment_worker,
    SilenceWatch,
    sanitize_filename,
};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use store::DownloadStore;
use stream::{detect_sidecars, download_stream, is_stream_url, probe_stream};
use throttle::BandwidthLimiter;
use tokio::fs::OpenOptions;
use tokio::sync::{broadcast, Notify, RwLock};
use tokio::time::{interval, Duration};
use tokio_util::sync::CancellationToken;
use torrent::{download_torrent, is_torrent_or_magnet, parse_magnet};
use uuid::Uuid;

const CALL_MODE_CAP_BPS: u64 = 15 * 1024 * 1024; // 15 MB/s

#[derive(Clone)]
pub struct DownloadEngine {
    /// Rebuilt when the proxy changes, hence the lock: every caller takes a clone.
    client: Arc<RwLock<Client>>,
    /// One client per explicit per-task proxy, built on first use. Keyed by the
    /// proxy string, so two downloads on the same route share a connection pool.
    task_clients: Arc<RwLock<HashMap<String, Client>>>,
    store: DownloadStore,
    tasks: Arc<RwLock<HashMap<String, DownloadTask>>>,
    tokens: Arc<RwLock<HashMap<String, CancellationToken>>>,
    rules: Arc<RwLock<Vec<RoutingRule>>>,
    rules_path: Option<PathBuf>,
    rss_feeds: Arc<RwLock<Vec<RssFeed>>>,
    rss_path: Option<PathBuf>,
    queue_config: Arc<RwLock<QueueConfig>>,
    limiter: BandwidthLimiter,
    call_mode: Arc<AtomicBool>,
    /// The cap the user chose (0 = unlimited). Call Mode lowers the effective cap temporarily
    /// and restores this one when it ends.
    user_speed_limit_bps: Arc<AtomicU64>,
    auto_call_mode: Arc<AtomicBool>,
    /// Stop Queue: nothing queued starts on its own. Downloads already running carry on,
    /// and resuming one by hand still starts it.
    queue_held: Arc<AtomicBool>,
    /// The proxy in force. Kept beside the client because changing it rebuilds
    /// the client, and the two must never disagree.
    proxy: Arc<RwLock<Option<String>>>,
    /// Browser yt-dlp may read cookies from, allowlisted in settings.rs.
    stream_cookie_browser: Arc<RwLock<Option<String>>>,
    /// Follow playlist URLs instead of a single item.
    stream_playlist: Arc<AtomicBool>,
    /// Where preferences are saved. `None` for engines that must not touch the
    /// user's saved settings: tests, and one-shot CLI downloads.
    settings_path: Option<PathBuf>,
    /// Serialises read-current-state-then-write, so two saves fired together
    /// cannot leave the older state on disk.
    settings_write: Arc<tokio::sync::Mutex<()>>,
    settings_error: Option<String>,
    detected_call_app: Arc<RwLock<Option<String>>>,
    default_dir: PathBuf,
    bridge_port: u16,
    bridge_token: String,
    bridge_status: Arc<std::sync::RwLock<BridgeStatus>>,
    sidecars: SidecarStatus,
    /// Where "how much is free" comes from. A field rather than a free function so
    /// the queue-wide reservation can be tested without filling a real volume.
    space_probe: SpaceProbe,
    schedule_notify: Arc<Notify>,
    telemetry_tx: broadcast::Sender<TelemetrySnapshot>,
    /// One connection budget per host, shared by every task downloading from it.
    /// Four tasks that each open sixteen sockets get one host's worth of trouble
    /// otherwise, and a per-IP ceiling turns that into failed downloads.
    host_budgets: Arc<RwLock<HashMap<String, Arc<HostBudget>>>>,
    /// What previous runs learned about each host's connection behaviour, loaded
    /// once at startup. A host that metered per address last week starts this run
    /// at the pool size that worked, instead of measuring it again.
    host_profiles: Arc<RwLock<HashMap<String, (ProfileKind, u32)>>>,
    /// The profile last written to the database, so a steady state does not rewrite
    /// a row on every telemetry tick.
    host_profiles_saved: Arc<RwLock<HashMap<String, (ProfileKind, u32)>>>,
    /// Budget keys whose bytes did not come from their own host. A task whose
    /// primary URL is dead serves the whole file from a mirror, and the probe
    /// then measures the mirror's bucket while the budget is filed under the
    /// primary's name: the verdict would be true for one host and stored
    /// against another. Those keys are held out of persistence until a transfer
    /// on that host actually serves bytes itself.
    unattributable: Arc<RwLock<HashSet<String>>>,
    /// Finished downloads whose checksum is still being worked out.
    checksums_pending: Arc<std::sync::Mutex<HashSet<String>>>,
}

/// A per-task route, normalized once at the door: a value the engine cannot use
/// becomes "follow Settings" rather than a client that fails on every request.
/// `direct` is kept as a word because it means something the other values do not —
/// no proxy at all, even when Settings has one.
pub fn normalize_task_proxy(raw: Option<&str>) -> Option<String> {
    let t = raw?.trim();
    if t.is_empty() {
        return None;
    }
    if matches!(t.to_ascii_lowercase().as_str(), "direct" | "none" | "off") {
        return Some("direct".to_string());
    }
    settings::SavedSettings {
        proxy: Some(t.to_string()),
        ..Default::default()
    }
    .sanitized()
    .proxy
}

/// What a configured value actually resolves to. An explicit proxy is taken as
/// written; empty and `system` mean "ask the machine".
pub fn effective_route(proxy: Option<&str>) -> sysproxy::SystemProxy {
    match proxy.map(str::trim).filter(|p| !p.is_empty() && *p != "system") {
        Some(url) => sysproxy::SystemProxy {
            url: Some(url.to_string()),
            bypass: None,
            pac: None,
            source: "set in Settings".to_string(),
        },
        None => sysproxy::detect(),
    }
}

/// The one place a `Client` is configured. Two calls produce two independent
/// connection pools, which is how HTTP/2 gets more than one socket.
///
/// "system" is resolved here, not left to reqwest: reqwest only reads environment
/// variables, and a GUI app launched from Finder inherits none of them however
/// the network is configured in System Settings.
fn build_http_client(proxy: Option<&str>) -> Result<Client, String> {
    let mut builder = Client::builder()
        .user_agent("KestremDM/0.1 (Rust; Multi-Segment Engine)")
        .pool_max_idle_per_host(32);
    let route = effective_route(proxy);
    if let Some(url) = route.url.as_deref() {
        let mut p = reqwest::Proxy::all(url).map_err(|e| format!("Proxy rejected: {e}"))?;
        // The OS's own exception list, finally honoured: a corporate proxy
        // usually comes with intranet hosts that must not go through it.
        if let Some(bypass) = route.bypass.as_deref() {
            p = p.no_proxy(reqwest::NoProxy::from_string(bypass));
        }
        builder = builder.proxy(p);
    } else if route.pac.is_some() {
        tracing::warn!(
            "A proxy auto-config file is set ({}), which this engine cannot execute; \
             requests will go direct. Set an explicit proxy to route them.",
            route.pac.as_deref().unwrap_or_default()
        );
    }
    // A self-signed or corporate-proxy origin is not a reason to turn
    // verification off; trusting one extra root is.
    if let Some(path) = std::env::var_os("KESTREMDM_EXTRA_CA") {
        match std::fs::read(&path)
            .map_err(|e| e.to_string())
            .and_then(|pem| reqwest::Certificate::from_pem(&pem).map_err(|e| e.to_string()))
        {
            Ok(cert) => builder = builder.add_root_certificate(cert),
            Err(e) => tracing::warn!("KESTREMDM_EXTRA_CA ignored: {e}"),
        }
    }
    builder
        .build()
        .map_err(|e| format!("HTTP client init failed: {e}"))
}

/// reqwest's `Display` stops at "error sending request"; the part that says
/// *why* — connection refused, DNS failure, TLS — is in the source chain.
fn describe_reqwest(err: &reqwest::Error) -> String {
    let mut parts: Vec<String> = Vec::new();
    let mut source: Option<&(dyn std::error::Error + 'static)> = Some(err);
    while let Some(cause) = source {
        let text = cause.to_string();
        if !parts.iter().any(|p| p == &text) {
            parts.push(text);
        }
        source = cause.source();
    }
    // reqwest's own Display is "error sending request for url (…)" and nothing
    // else — the URL is already reported beside this message, so when a real
    // cause follows, start there: "Connection refused" is the answer, not the
    // sentence around it.
    if parts.len() > 1 {
        parts.remove(0);
    }
    parts.join(": ")
}

/// The outcome of one route test. `ok` means "the route carried a request",
/// not "the internet is fine": a 407 from the proxy is a working route that
/// wants credentials, and says so in `status`.
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RouteTest {
    /// What the route resolved to — `system` has already been read from the OS.
    pub via: String,
    /// The host that was actually contacted.
    pub target: String,
    pub ok: bool,
    pub status: Option<u16>,
    pub ms: u64,
    pub error: Option<String>,
}

impl RouteTest {
    fn failed(via: String, target: &str, ms: u64, error: String) -> Self {
        Self {
            via,
            target: target.to_string(),
            ok: false,
            status: None,
            ms,
            error: Some(error),
        }
    }
}

impl DownloadEngine {
    /// The client in force. Cheap: reqwest's `Client` is an `Arc` inside, so this
    /// is a handle copy, not a connection pool rebuild.
    async fn http(&self) -> Client {
        self.client.read().await.clone()
    }
}

/// The speed shown for a download: bytes that actually landed over the last two
/// seconds. Summing the per-connection speeds is not the same thing. Each of
/// those is a slow average kept for work-stealing, which only compares them
/// with each other, so the sum carries the opening burst for many seconds:
/// 4.7 MiB/s reported against a real 1.9 under a 2 MiB/s cap. Finished
/// connections keep their last speed too, which the sum counted forever.
#[derive(Default)]
struct TransferRate {
    samples: std::collections::VecDeque<(tokio::time::Instant, u64)>,
}

impl TransferRate {
    const WINDOW: Duration = Duration::from_secs(2);

    fn sample(&mut self, now: tokio::time::Instant, downloaded: u64) -> u64 {
        // A reset segment (failed hash, stolen tail) can move the total backwards;
        // start over rather than report a negative or inflated rate.
        if self.samples.back().is_some_and(|&(_, b)| downloaded < b) {
            self.samples.clear();
        }
        self.samples.push_back((now, downloaded));
        while self.samples.len() > 2 && now.duration_since(self.samples[0].0) > Self::WINDOW {
            self.samples.pop_front();
        }
        let (t0, b0) = self.samples[0];
        let secs = now.duration_since(t0).as_secs_f64();
        if secs <= 0.0 {
            return 0;
        }
        ((downloaded - b0) as f64 / secs) as u64
    }
}

pub fn default_db_path() -> Option<PathBuf> {
    // Overridable so tests and throwaway runs never touch the user's real history.
    if let Some(custom) = std::env::var_os("KESTREMDM_DB") {
        return Some(PathBuf::from(custom));
    }
    dirs::data_local_dir().map(|d| d.join("kestremdm").join("kestremdm.sqlite"))
}

/// Reuse an interrupted task for the same destination instead of starting over.
fn pick_resume_candidate<'a, I>(tasks: I, destination: &Path, total_bytes: Option<u64>) -> Option<DownloadTask>
where
    I: Iterator<Item = &'a DownloadTask>,
{
    tasks
        .filter(|t| {
            t.kind == DownloadKind::Http
                && t.destination == destination
                && t.total_bytes == total_bytes
                && t.total_bytes.is_some()
                && t.status != DownloadStatus::Completed
                && t.segments.iter().any(|s| s.downloaded_bytes > 0)
        })
        .max_by_key(|t| t.downloaded_bytes)
        .cloned()
}

/// Re-hash every completed segment against the file on disk and drop the ones
/// that no longer match.
///
/// Resume exists because the bytes are already there. That is only true if
/// nothing touched the file between runs — a truncated copy, a disk that lost a
/// tail after a power cut, another tool writing into it, or the engine itself
/// killed mid-write. Offsets survive all of those, so without this check the
/// download continues happily and fails its whole-file hash at the end, throwing
/// away every good segment along with the bad one.
///
/// Segments with no recorded hash are left alone: they predate this check, and
/// silently re-downloading them would be a worse guess than the offsets.
async fn verify_resumed_segments(task: &mut DownloadTask) {
    if task.total_bytes.is_none() {
        return;
    }
    let dest = task.destination.clone();
    let mut reset = Vec::new();

    // Compare the prefix the digest actually describes, not the whole range: a segment
    // interrupted mid-flight is the normal case, not the exception. Four at a time,
    // because one core reads back a half-finished 100 GB file for half a minute.
    let checks = task
        .segments
        .iter()
        .enumerate()
        .filter(|(_, s)| s.downloaded_bytes > 0 && s.hash_bytes > 0)
        .filter_map(|(i, s)| Some((i, s.start_byte, s.hash_bytes, s.hash.clone()?)))
        .map(|(i, start, len, expected)| {
            let dest = &dest;
            async move { (i, expected, hash::sha256_range(dest, start, len).await) }
        })
        .collect::<Vec<_>>();
    let results: Vec<_> = {
        use futures_util::StreamExt;
        futures_util::stream::iter(checks).buffer_unordered(4).collect().await
    };

    for (i, expected, actual) in results {
        let seg = &mut task.segments[i];
        match actual {
            Ok(actual) if actual == expected => {}
            Ok(_) => {
                seg.downloaded_bytes = 0;
                seg.completed = false;
                seg.hash = None;
                seg.hash_bytes = 0;
                seg.last_error = Some("on-disk bytes did not match the recorded hash".into());
                reset.push(seg.index);
            }
            Err(e) => {
                // Unreadable is not the same as wrong, but it is not usable either.
                tracing::warn!("could not verify segment {} on resume: {e}", seg.index);
            }
        }
    }

    if !reset.is_empty() {
        tracing::info!(
            "resume: {} segment(s) no longer matched their hash, fetching again",
            reset.len()
        );
    }
}

/// Keep the recorded byte offsets, but re-open the task so a fresh run can carry on
/// from them. Per-segment rate history is dropped: it described the previous
/// connection, not this one.
fn resume_from(mut prev: DownloadTask, fresh: &DownloadTask) -> Option<DownloadTask> {
    let meta = std::fs::metadata(&prev.destination).ok()?;
    let total = prev.total_bytes?;
    // Without the full-length file on disk the recorded offsets point at nothing.
    if meta.len() != total {
        return None;
    }
    prev.url = fresh.url.clone();
    prev.mirrors = fresh.mirrors.clone();
    prev.headers = fresh.headers.clone();
    prev.host = fresh.host.clone();
    prev.expected_sha256 = fresh.expected_sha256.clone().or(prev.expected_sha256.take());
    prev.status = DownloadStatus::Queued;
    prev.error = None;
    prev.speed_bps = 0;
    for seg in &mut prev.segments {
        seg.speed_bps = 0;
        seg.retries = 0;
        seg.slow_ms = 0;
        seg.net_ms = 0;
        seg.disk_ms = 0;
        seg.throttle_ms = 0;
        seg.last_error = None;
        // A segment cut short by a steal may have recorded more than it now owns.
        let owned = seg.total_bytes();
        if seg.downloaded_bytes > owned {
            seg.downloaded_bytes = owned;
        }
        if seg.downloaded_bytes == owned {
            seg.completed = true;
        }
    }
    prev.downloaded_bytes = prev.segments.iter().map(|s| s.downloaded_bytes).sum();
    prev.updated_at = Utc::now();
    Some(prev)
}

/// Answers "how many bytes are free on the volume this path is on".
pub type SpaceProbe = Arc<dyn Fn(&Path) -> Option<u64> + Send + Sync>;

/// Which volume a folder actually lives on.
///
/// Rules can point at many folders (`~/Downloads`, an external disk, a NAS
/// mount), and two folders on one disk share one pool of free space. Reserving
/// per folder would let four tasks pass a check that the disk fails, which is the
/// same bug the reservation exists to prevent — one level up.
fn volume_key(path: &Path) -> String {
    let mut probe = path.to_path_buf();
    loop {
        if probe.exists() {
            break;
        }
        match probe.parent() {
            Some(parent) => probe = parent.to_path_buf(),
            None => break,
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if let Ok(meta) = std::fs::metadata(&probe) {
            return format!("dev:{}", meta.dev());
        }
    }
    #[cfg(windows)]
    {
        use std::path::Component;
        if let Some(Component::Prefix(prefix)) = probe.components().next() {
            return format!("vol:{}", prefix.as_os_str().to_string_lossy());
        }
    }
    format!("path:{}", probe.to_string_lossy())
}

/// Free bytes on the volume a path lives on. Walks up to the nearest existing
/// ancestor because a routing rule can name a folder that does not exist yet.
fn available_at(path: &Path) -> Option<u64> {
    let mut probe = path.to_path_buf();
    loop {
        if probe.exists() {
            return fs2::available_space(&probe).ok();
        }
        match probe.parent() {
            Some(parent) => probe = parent.to_path_buf(),
            None => return None,
        }
    }
}

/// Decimal-ish human sizing for error text the user will read: 4.4 GB, 812 MB.
fn human_bytes(bytes: u64) -> String {
    const UNITS: [(&str, u64); 3] = [("GB", 1_000_000_000), ("MB", 1_000_000), ("KB", 1_000)];
    for (suffix, scale) in UNITS {
        if bytes >= scale {
            return format!("{:.1} {}", bytes as f64 / scale as f64, suffix);
        }
    }
    format!("{bytes} B")
}

impl DownloadEngine {
    /// An engine that ignores saved preferences: tests, and one-shot CLI
    /// downloads, which must not inherit the app's cap or active hours (a
    /// download started at the shell outside those hours would just sit there).
    pub fn new(db_path: Option<PathBuf>, default_dir: Option<PathBuf>) -> Result<Self, String> {
        Self::build(db_path, default_dir, false)
    }

    /// The engine the app and the daemon run: saved preferences are applied
    /// before anything is dispatched, and every change is written back.
    pub fn with_saved_settings(db_path: PathBuf, default_dir: Option<PathBuf>) -> Result<Self, String> {
        Self::build(Some(db_path), default_dir, true)
    }

    fn build(
        db_path: Option<PathBuf>,
        default_dir: Option<PathBuf>,
        use_saved_settings: bool,
    ) -> Result<Self, String> {
        let store = match db_path.as_ref() {
            Some(p) => DownloadStore::open(p).map_err(|e| format!("DB open failed: {e}"))?,
            None => DownloadStore::open_in_memory().map_err(|e| format!("DB open failed: {e}"))?,
        };

        let bridge_token = load_or_create_token(db_path.as_ref());
        let default_dir = default_dir
            .or_else(dirs::download_dir)
            // A machine with no XDG user-dirs file (a bare container, a server
            // install) has no "download_dir", and "." there means the process
            // cwd — measured on Linux: launching the app from /tmp wrote
            // /tmp/Videos/index.mp4. Fall back to ~/Downloads, which is where
            // every desktop expects a download manager to put files.
            .or_else(|| dirs::home_dir().map(|h| h.join("Downloads")))
            .unwrap_or_else(|| PathBuf::from("."));

        let rules_path = db_path.as_ref().map(|p| p.with_file_name("rules.json"));
        let loaded_rules = rules_path
            .as_ref()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .and_then(|s| serde_json::from_str::<Vec<RoutingRule>>(&s).ok())
            .unwrap_or_else(|| default_rules(&default_dir));

        let rss_path = db_path.as_ref().map(|p| p.with_file_name("rss.json"));
        let loaded_rss = rss_path
            .as_ref()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .and_then(|s| serde_json::from_str::<Vec<RssFeed>>(&s).ok())
            .unwrap_or_default();

        // Profiles are cheap to read and are only a starting point, so a failure
        // here degrades to measuring the host again rather than to an error.
        let mut host_profiles = HashMap::new();
        match store.load_host_profiles() {
            Ok(rows) => {
                for row in rows.values() {
                    let Some(kind) = ProfileKind::parse(&row.kind) else {
                        continue;
                    };
                    let Ok(updated) = chrono::DateTime::parse_from_rfc3339(&row.updated_at) else {
                        continue;
                    };
                    // Stale knowledge is worse than none: a CDN changes its metering.
                    let age = chrono::Utc::now().signed_duration_since(updated);
                    if age > chrono::Duration::days(7) {
                        continue;
                    }
                    host_profiles.insert(row.host.clone(), (kind, row.limit));
                }
            }
            Err(e) => tracing::warn!("host profiles unreadable: {e}"),
        }

        let existing = store.load_all().unwrap_or_default();
        let mut map = HashMap::new();
        for mut task in existing {
            if task.status == DownloadStatus::Active || task.status == DownloadStatus::Verifying {
                task.status = DownloadStatus::Paused;
                task.speed_bps = 0;
            }
            map.insert(task.id.clone(), task);
        }

        let settings_path = if use_saved_settings {
            db_path.as_deref().map(settings::settings_path_for)
        } else {
            None
        };
        let (saved, settings_error) = match &settings_path {
            Some(p) => settings::load(p),
            None => (settings::SavedSettings::default(), None),
        };
        if let Some(e) = &settings_error {
            tracing::warn!("{e}");
        }

        // The proxy is part of the client, so the client has to be built after
        // the preferences are read.
        let proxy = saved.proxy.clone();
        let client = build_http_client(proxy.as_deref())?;

        let (telemetry_tx, _) = broadcast::channel(64);

        let engine = Self {
            client: Arc::new(RwLock::new(client)),
            task_clients: Arc::new(RwLock::new(HashMap::new())),
            store,
            tasks: Arc::new(RwLock::new(map)),
            tokens: Arc::new(RwLock::new(HashMap::new())),
            rules: Arc::new(RwLock::new(loaded_rules)),
            rules_path,
            rss_feeds: Arc::new(RwLock::new(loaded_rss)),
            rss_path,
            queue_config: Arc::new(RwLock::new(saved.queue.clone())),
            limiter: BandwidthLimiter::new(saved.speed_limit_bps),
            call_mode: Arc::new(AtomicBool::new(false)),
            user_speed_limit_bps: Arc::new(AtomicU64::new(saved.speed_limit_bps.unwrap_or(0))),
            auto_call_mode: Arc::new(AtomicBool::new(saved.auto_call_mode)),
            queue_held: Arc::new(AtomicBool::new(saved.queue_held)),
            proxy: Arc::new(RwLock::new(proxy)),
            stream_cookie_browser: Arc::new(RwLock::new(saved.stream_cookie_browser.clone())),
            stream_playlist: Arc::new(AtomicBool::new(saved.stream_playlist)),
            settings_path,
            settings_write: Arc::new(tokio::sync::Mutex::new(())),
            settings_error,
            detected_call_app: Arc::new(RwLock::new(None)),
            default_dir,
            bridge_port: bridge::DEFAULT_BRIDGE_PORT,
            bridge_token,
            bridge_status: Arc::new(std::sync::RwLock::new(BridgeStatus::NotStarted)),
            sidecars: detect_sidecars(),
            space_probe: Arc::new(available_at),
            schedule_notify: Arc::new(Notify::new()),
            telemetry_tx,
            host_budgets: Arc::new(RwLock::new(HashMap::new())),
            host_profiles_saved: Arc::new(RwLock::new(HashMap::new())),
            unattributable: Arc::new(RwLock::new(HashSet::new())),
            checksums_pending: Default::default(),
            host_profiles: Arc::new(RwLock::new(host_profiles)),
        };

        if tokio::runtime::Handle::try_current().is_ok() {
            engine.start_background_loops();
        }
        Ok(engine)
    }

    pub fn start_background_loops(&self) {
        self.finish_missing_checksums();
        #[cfg(target_os = "macos")]
        stream::warm_up();
        self.spawn_telemetry_and_scheduler_loop();
        self.spawn_auto_call_monitor();
        self.spawn_rss_poller();
    }

    pub async fn grab_page_links(&self, page_url: &str) -> Result<Vec<GrabbedLink>, String> {
        let client = self.http().await;
        grab_links_from_page(&client, page_url).await
    }

    pub async fn check_update(&self) -> Result<UpdateCheckResult, String> {
        let client = self.http().await;
        check_for_update(&client).await
    }

    pub async fn get_rss_feeds(&self) -> Vec<RssFeed> {
        self.rss_feeds.read().await.clone()
    }

    pub async fn save_rss_feeds(&self, feeds: Vec<RssFeed>) -> Result<(), String> {
        let written = match &self.rss_path {
            Some(p) => serde_json::to_string_pretty(&feeds)
                .map_err(|e| e.to_string())
                .and_then(|json| settings::write_atomically(p, &json)),
            None => Ok(()),
        };
        *self.rss_feeds.write().await = feeds;
        written.map_err(|e| format!("Feeds applied, but they will reset on restart: {e}"))
    }

    pub async fn poll_rss_feeds(&self) -> usize {
        let feeds = self.rss_feeds.read().await.clone();
        let mut queued_count = 0;
        let mut updated_feeds = feeds.clone();

        for (idx, feed) in feeds.iter().enumerate() {
            if !feed.enabled {
                continue;
            }
            let client = self.http().await;
            if let Ok(entries) = fetch_feed_entries(&client, &feed.url).await {
                for entry in entries.into_iter().take(10) {
                    if let Some(flt) = feed.filter_contains.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                        let low = flt.to_lowercase();
                        if !entry.title.to_lowercase().contains(&low)
                            && !entry.download_url.to_lowercase().contains(&low)
                        {
                            continue;
                        }
                    }
                    if self.check_duplicate(&entry.download_url).await.is_some() {
                        continue;
                    }
                    if self
                        .add_download(AddDownloadRequest {
                            url: entry.download_url,
                            mirrors: Vec::new(),
                            destination_dir: None,
                            filename: None,
                            segments: Some(8),
                            expected_sha256: None,
                            headers: HashMap::new(),
                            format_id: None,
                            stream: false,
                            proxy: None,
                        })
                        .await
                        .is_ok()
                    {
                        queued_count += 1;
                    }
                }
                updated_feeds[idx].last_checked = Some(Utc::now());
            }
        }

        if let Err(e) = self.save_rss_feeds(updated_feeds).await {
            tracing::warn!("RSS poll: {e}");
        }
        queued_count
    }

    fn spawn_rss_poller(&self) {
        let engine = self.clone();
        tokio::spawn(async move {
            let mut ticker = interval(Duration::from_secs(900));
            ticker.tick().await; // skip immediate boot tick
            loop {
                ticker.tick().await;
                let _ = engine.poll_rss_feeds().await;
            }
        });
    }

    pub async fn set_auto_call_mode(&self, enabled: bool) -> Result<(), String> {
        self.auto_call_mode.store(enabled, Ordering::Relaxed);
        if !enabled {
            *self.detected_call_app.write().await = None;
        }
        self.persist_settings().await
    }

    /// Hold or release the queue. Releasing starts whatever is waiting, within the usual
    /// concurrency limits and active hours.
    /// Change how the engine reaches the network. `None` and "system" follow the
    /// OS and environment; `http://`, `https://`, `socks5://` and `socks5h://`
    /// are explicit. The client is rebuilt, so in-flight transfers keep the route
    /// they started on and the next request uses the new one.
    pub async fn set_proxy(&self, proxy: Option<String>) -> Result<(), String> {
        let sanitized = settings::SavedSettings {
            proxy,
            ..Default::default()
        }
        .sanitized()
        .proxy;
        let client = build_http_client(sanitized.as_deref())?;
        *self.client.write().await = client;
        *self.proxy.write().await = sanitized;
        self.persist_settings().await
    }

    /// Make one real request through a route and say what happened.
    ///
    /// Without this the only feedback on a wrong proxy is a download that dies
    /// twenty seconds in, which says nothing about *which* half is wrong. A
    /// 204 from a host that answers with no body is the smallest honest test;
    /// the host is reported back so nobody has to guess who just saw them.
    pub async fn test_route(&self, proxy: Option<&str>) -> RouteTest {
        const TARGETS: [&str; 2] = [
            "http://cp.cloudflare.com/generate_204",
            "http://connectivitycheck.gstatic.com/generate_204",
        ];
        let normalized = normalize_task_proxy(proxy);
        // A diagnostic must not answer a question the user did not ask: a typo'd
        // scheme used to fall through to "follow Settings" and report the *default*
        // route as healthy, which reads as "your ftp:// proxy works".
        if normalized.is_none() {
            if let Some(raw) = proxy.map(str::trim).filter(|r| !r.is_empty()) {
                if !raw.eq_ignore_ascii_case("system") {
                    return RouteTest::failed(
                        raw.to_string(),
                        "—",
                        0,
                        format!(
                            "not a route this build can use: {raw} (http://, https://, socks5://, socks5h://, or direct)"
                        ),
                    );
                }
            }
        }
        let direct = normalized.as_deref() == Some("direct");
        let resolved = if direct {
            None
        } else {
            effective_route(normalized.as_deref()).url
        };
        let via = match (direct, resolved.as_deref()) {
            (true, _) => "direct".to_string(),
            (_, Some(url)) => url.to_string(),
            _ => "direct (nothing configured)".to_string(),
        };

        let client = if direct {
            match Client::builder().no_proxy().build() {
                Ok(c) => c,
                Err(e) => return RouteTest::failed(via, TARGETS[0], 0, format!("client init: {e}")),
            }
        } else {
            match build_http_client(normalized.as_deref()) {
                Ok(c) => c,
                Err(e) => return RouteTest::failed(via, TARGETS[0], 0, e),
            }
        };

        let mut first_error: Option<(String, String, u64)> = None;
        for target in TARGETS {
            let started = std::time::Instant::now();
            match client
                .get(target)
                .timeout(std::time::Duration::from_secs(8))
                .send()
                .await
            {
                Ok(resp) => {
                    let ms = started.elapsed().as_millis() as u64;
                    let status = resp.status().as_u16();
                    // Any answer means the route carried the request. A proxy
                    // that answers 407 is working and asking for credentials,
                    // which is a different problem from "cannot connect".
                    return RouteTest {
                        via,
                        target: target.to_string(),
                        ok: true,
                        status: Some(status),
                        ms,
                        error: None,
                    };
                }
                Err(e) => {
                    let ms = started.elapsed().as_millis() as u64;
                    if first_error.is_none() {
                        first_error = Some((describe_reqwest(&e), target.to_string(), ms));
                    }
                }
            }
        }
        let (error, target, ms) = first_error.unwrap_or_default();
        RouteTest::failed(via, &target, ms, error)
    }

    pub async fn proxy(&self) -> Option<String> {
        self.proxy.read().await.clone()
    }

    /// The proxy that will actually be used, after `system` is resolved against
    /// the machine. Subprocesses (yt-dlp, aria2, rqbit) cannot inherit the reqwest
    /// client's configuration, so they need this rather than the raw setting.
    pub async fn effective_proxy(&self) -> Option<String> {
        effective_route(self.proxy.read().await.as_deref()).url
    }

    /// The route a subprocess should be told about. `direct` means "no proxy",
    /// which for a subprocess is the absence of the flag.
    async fn route_for_task(&self, task: &DownloadTask) -> Option<String> {
        match task.proxy.as_deref().map(str::trim).filter(|p| !p.is_empty()) {
            Some(p) if p.eq_ignore_ascii_case("direct") => None,
            Some(p) => Some(p.to_string()),
            None => self.effective_proxy().await,
        }
    }

    /// The client a task should use: the global one when it has no route of its
    /// own, otherwise one built for that route and cached. A task that says
    /// `direct` gets a client with proxying switched off entirely — not merely one
    /// with no proxy set, which reqwest would fill in from the environment.
    async fn client_for_task(&self, task_proxy: Option<&str>) -> Result<Client, String> {
        let Some(raw) = task_proxy.map(str::trim).filter(|p| !p.is_empty()) else {
            return Ok(self.http().await);
        };
        if raw.eq_ignore_ascii_case("direct") {
            if let Some(c) = self.task_clients.read().await.get("direct") {
                return Ok(c.clone());
            }
            let c = Client::builder()
                .user_agent("KestremDM/0.1 (Rust; Multi-Segment Engine)")
                .pool_max_idle_per_host(32)
                .no_proxy()
                .build()
                .map_err(|e| format!("HTTP client init failed: {e}"))?;
            self.task_clients
                .write()
                .await
                .insert("direct".to_string(), c.clone());
            return Ok(c);
        }
        if let Some(c) = self.task_clients.read().await.get(raw) {
            return Ok(c.clone());
        }
        let c = build_http_client(Some(raw))?;
        self.task_clients
            .write()
            .await
            .insert(raw.to_string(), c.clone());
        Ok(c)
    }

    pub async fn set_queue_held(&self, held: bool) -> Result<(), String> {
        self.queue_held.store(held, Ordering::Relaxed);
        let saved = self.persist_settings().await;
        if !held {
            self.dispatch_queued().await;
        }
        saved
    }

    pub async fn check_duplicate(&self, url: &str) -> Option<DownloadTask> {
        let guard = self.tasks.read().await;
        guard
            .values()
            .find(|t| t.url == url && t.status != DownloadStatus::Failed)
            .cloned()
    }

    pub fn start_extension_bridge(&self) {
        bridge::spawn_extension_bridge(
            self.clone(),
            self.bridge_port,
            self.bridge_token.clone(),
        );
    }

    pub fn subscribe_telemetry(&self) -> broadcast::Receiver<TelemetrySnapshot> {
        self.telemetry_tx.subscribe()
    }

    /// The connection budget for a host, created on first use.
    async fn budget_for(&self, host: &str) -> Arc<HostBudget> {
        let key = if host.is_empty() { "unknown" } else { host };
        {
            let guard = self.host_budgets.read().await;
            if let Some(b) = guard.get(key) {
                return b.clone();
            }
        }
        let mut guard = self.host_budgets.write().await;
        let mut created = false;
        let budget = guard
            .entry(key.to_string())
            .or_insert_with(|| {
                created = true;
                Arc::new(HostBudget::new())
            })
            .clone();
        // Sampling starts with the first transfer on this host and stops when the
        // last handle is dropped.
        budget.start_probe();
        if created {
            let known = self.host_profiles.read().await.get(key).copied();
            if let Some((kind, limit)) = known {
                budget.seed(kind, limit);
            }
        }
        budget
    }

    /// How many connections the engine is currently willing to open to a host.
    pub async fn host_connection_limit(&self, host: &str) -> u32 {
        self.budget_for(host).await.limit()
    }

    pub async fn probe(&self, url: &str) -> Result<UrlProbeResult, String> {
        let client = self.http().await;
        probe_url(&client, url, &HashMap::new()).await
    }

    pub async fn probe_stream(&self, url: &str) -> Result<StreamProbeResult, String> {
        let proxy = self.effective_proxy().await;
        let cookies = self.stream_cookie_browser.read().await.clone();
        probe_stream(url, proxy.as_deref(), cookies.as_deref()).await
    }

    /// Which browser's cookie jar stream downloads may borrow, and whether a
    /// playlist URL means the whole list. Both are read at task start, not at
    /// queue time, so a setting changed while a link waits still applies.
    pub async fn set_stream_options(
        &self,
        cookie_browser: Option<String>,
        playlist: bool,
    ) -> Result<(), String> {
        let sanitized = settings::SavedSettings {
            stream_cookie_browser: cookie_browser,
            ..Default::default()
        }
        .sanitized()
        .stream_cookie_browser;
        *self.stream_cookie_browser.write().await = sanitized;
        self.stream_playlist.store(playlist, Ordering::Relaxed);
        self.persist_settings().await
    }

    pub fn sidecar_status(&self) -> SidecarStatus {
        self.sidecars.clone()
    }

    pub async fn get_rules(&self) -> Vec<RoutingRule> {
        self.rules.read().await.clone()
    }

    pub async fn save_rules(&self, new_rules: Vec<RoutingRule>) -> Result<(), String> {
        let written = match &self.rules_path {
            Some(p) => serde_json::to_string_pretty(&new_rules)
                .map_err(|e| e.to_string())
                .and_then(|json| settings::write_atomically(p, &json)),
            None => Ok(()),
        };
        *self.rules.write().await = new_rules;
        written.map_err(|e| format!("Rules applied, but they will reset on restart: {e}"))
    }

    pub async fn get_queue_config(&self) -> QueueConfig {
        self.queue_config.read().await.clone()
    }

    pub async fn set_queue_config(&self, cfg: QueueConfig) -> Result<(), String> {
        *self.queue_config.write().await = cfg;
        self.dispatch_queued().await;
        self.persist_settings().await
    }

    /// Write the current preferences to disk. The change is already in effect;
    /// an error here only means it will not survive a restart, and says so.
    async fn persist_settings(&self) -> Result<(), String> {
        let Some(path) = &self.settings_path else {
            return Ok(());
        };
        let _guard = self.settings_write.lock().await;
        let current = settings::SavedSettings {
            speed_limit_bps: self.user_speed_limit(),
            queue: self.queue_config.read().await.clone(),
            auto_call_mode: self.auto_call_mode.load(Ordering::Relaxed),
            queue_held: self.queue_held.load(Ordering::Relaxed),
            proxy: self.proxy.read().await.clone(),
            stream_cookie_browser: self.stream_cookie_browser.read().await.clone(),
            stream_playlist: self.stream_playlist.load(Ordering::Relaxed),
        };
        settings::save(path, &current)
            .map_err(|e| format!("Applied, but it will reset when KestremDM restarts: {e}"))
    }

    pub fn expand_batch(&self, input: &str) -> Vec<String> {
        batch::expand_batch_input(input)
    }

    pub async fn add_batch_downloads(
        &self,
        urls: Vec<String>,
        segments: Option<usize>,
    ) -> Vec<Result<DownloadTask, String>> {
        let mut results = Vec::with_capacity(urls.len());
        for url in urls {
            let res = self
                .add_download(AddDownloadRequest {
                    url,
                    mirrors: Vec::new(),
                    destination_dir: None,
                    filename: None,
                    segments,
                    expected_sha256: None,
                    headers: HashMap::new(),
                    format_id: None,
                    stream: false,
                    proxy: None,
                })
                .await;
            results.push(res);
        }
        results
    }

    pub async fn snapshot(&self) -> TelemetrySnapshot {
        let guard = self.tasks.read().await;
        let mut downloads: Vec<DownloadTask> = guard.values().cloned().collect();
        downloads.sort_by(|a, b| b.created_at.cmp(&a.created_at));

        let mut total_speed_bps = 0;
        let mut active_downloads = 0;
        let mut active_sockets = 0;

        for d in &mut downloads {
            d.file_exists = d.destination.exists();
            if d.status == DownloadStatus::Active {
                active_downloads += 1;
                total_speed_bps += d.speed_bps;
                active_sockets += d.segments.iter().filter(|s| !s.completed).count().max(1);
            }
        }

        let ctx = diagnose::DiagnoseContext {
            speed_limit_bps: self.limiter.limit_bps(),
            call_mode: self.call_mode.load(Ordering::Relaxed),
            active_downloads,
        };
        let diagnoses = downloads
            .iter()
            .filter_map(|d| diagnose::diagnose(d, &ctx).map(|v| (d.id.clone(), v)))
            .collect();

        // Write back what this run learned, but only when the verdict changed: a
        // probe that keeps deciding "shared, four sockets" must not rewrite a row
        // four times a second for the life of the download.
        let learned: Vec<(String, (ProfileKind, u32))> = self
            .host_budgets
            .read()
            .await
            .iter()
            .filter_map(|(host, b)| b.profile().map(|p| (host.clone(), p)))
            .collect();
        if !learned.is_empty() {
            let held_out = self.unattributable.read().await.clone();
            let learned: Vec<(String, (ProfileKind, u32))> = learned
                .into_iter()
                .filter(|(host, _)| !held_out.contains(host))
                .collect();
            let mut saved = self.host_profiles_saved.write().await;
            let mut known = self.host_profiles.write().await;
            for (host, profile) in learned {
                if saved.get(&host) == Some(&profile) {
                    continue;
                }
                let stamp = chrono::Utc::now().to_rfc3339();
                match self.store.save_host_profile(host.as_str(), profile.0.as_str(), profile.1, &stamp) {
                    Ok(()) => {
                        saved.insert(host.clone(), profile);
                        known.insert(host, profile);
                    }
                    Err(e) => tracing::warn!("host profile not saved for {host}: {e}"),
                }
            }
        }

        let mut host_budgets = HashMap::new();
        for (host, b) in self.host_budgets.read().await.iter() {
            host_budgets.insert(
                host.clone(),
                {
                    let r = b.probe_report();
                    models::HostBudgetView {
                        limit: b.limit(),
                        in_flight: b.in_flight(),
                        probe: Some(models::ProbeView {
                            phase: r.phase.to_string(),
                            yield_cap: r.yield_cap,
                            probes: r.probes,
                            ceiling: r.ceiling,
                            max: r.max,
                            bw_bps: r.bw_bps,
                            history: r
                                .history
                                .iter()
                                .map(|e| models::ProbeEventView {
                                    kind: e.kind.to_string(),
                                    from: e.from,
                                    to: e.to,
                                    bw_bps: e.bw_bps,
                                })
                                .collect(),
                        }),
                    }
                },
            );
        }

        TelemetrySnapshot {
            total_speed_bps,
            active_downloads,
            active_sockets,
            speed_limit_bps: self.limiter.limit_bps(),
            settings_error: self.settings_error.clone(),
            queue_held: self.queue_held.load(Ordering::Relaxed),
            proxy: self.proxy.read().await.clone(),
            user_speed_limit_bps: self.user_speed_limit(),
            call_mode: self.call_mode.load(Ordering::Relaxed),
            auto_call_mode: self.auto_call_mode.load(Ordering::Relaxed),
            detected_call_app: self.detected_call_app.read().await.clone(),
            bridge_port: self.bridge_port,
            bridge_listening: matches!(self.bridge_status(), BridgeStatus::Listening),
            bridge_error: match self.bridge_status() {
                BridgeStatus::Failed(e) => Some(e),
                _ => None,
            },
            bridge_token: self.bridge_token.clone(),
            stream_cookie_browser: self.stream_cookie_browser.read().await.clone(),
            stream_playlist: self.stream_playlist.load(Ordering::Relaxed),
            sidecars: self.sidecars.clone(),
            queue_config: self.queue_config.read().await.clone(),
            rules: self.rules.read().await.clone(),
            rss_feeds: self.rss_feeds.read().await.clone(),
            downloads,
            diagnoses,
            host_budgets,
        }
    }

    pub fn set_call_mode(&self, enabled: bool) {
        self.call_mode.store(enabled, Ordering::Relaxed);
        self.apply_effective_limit();
    }

    /// Set the user's own bandwidth cap (`None` or `Some(0)` = unlimited). Call Mode, when on,
    /// still wins if it is stricter; turning it off falls back to this cap, not to unlimited.
    pub async fn set_speed_limit_bps(&self, limit_bps: Option<u64>) -> Result<(), String> {
        self.user_speed_limit_bps
            .store(limit_bps.unwrap_or(0), Ordering::Relaxed);
        self.apply_effective_limit();
        self.persist_settings().await
    }

    pub fn user_speed_limit(&self) -> Option<u64> {
        match self.user_speed_limit_bps.load(Ordering::Relaxed) {
            0 => None,
            v => Some(v),
        }
    }

    fn apply_effective_limit(&self) {
        let user = self.user_speed_limit();
        let effective = if self.call_mode.load(Ordering::Relaxed) {
            Some(user.map_or(CALL_MODE_CAP_BPS, |u| u.min(CALL_MODE_CAP_BPS)))
        } else {
            user
        };
        self.limiter.set_limit_bps(effective);
    }

    pub fn bridge_status(&self) -> BridgeStatus {
        self.bridge_status
            .read()
            .map(|s| s.clone())
            .unwrap_or(BridgeStatus::NotStarted)
    }

    pub(crate) fn set_bridge_status(&self, status: BridgeStatus) {
        if let Ok(mut s) = self.bridge_status.write() {
            *s = status;
        }
    }

    pub async fn add_download(&self, req: AddDownloadRequest) -> Result<DownloadTask, String> {
        let rules_snapshot = self.rules.read().await.clone();
        let now = Utc::now();
        let task_proxy = normalize_task_proxy(req.proxy.as_deref());

        let task = if is_torrent_or_magnet(&req.url) {
            let (filename, total_bytes, host) = if req.url.starts_with("magnet:?") {
                let meta = parse_magnet(&req.url)?;
                (meta.display_name, meta.exact_length, "BitTorrent DHT".to_string())
            } else {
                ("download.torrent".to_string(), None, "BitTorrent".to_string())
            };
            let dir = req
                .destination_dir
                .clone()
                .unwrap_or_else(|| self.default_dir.join("Torrents"));
            let _ = std::fs::create_dir_all(&dir);

            DownloadTask {
                id: Uuid::new_v4().to_string(),
                url: req.url,
                mirrors: Vec::new(),
                filename,
                host,
                destination: dir,
                file_exists: false,
                total_bytes,
                downloaded_bytes: 0,
                speed_bps: 0,
                resumable: true,
                protocol: None,
                status: DownloadStatus::Queued,
                kind: DownloadKind::Torrent,
                proxy: task_proxy.clone(),
                segments: (0..8)
                    .map(|i| SegmentState {
                        index: i,
                        start_byte: 0,
                        end_byte: 0,
                        downloaded_bytes: 0,
                        speed_bps: 0,
                        completed: false,
                        retries: 0,
                        stolen: false,
                        ..Default::default()
                    })
                    .collect(),
                headers: req.headers,
                format_id: None,
                output_name: None,
                matched_rule_id: None,
                pipeline_note: None,
                peers: Some(0),
                sha256: None,
                expected_sha256: req.expected_sha256,
                error: None,
                created_at: now,
                updated_at: now,
            }
        } else if req.stream || req.format_id.is_some() || is_stream_url(&req.url) {
            let host = url::Url::parse(&req.url)
                .ok()
                .and_then(|u| u.host_str().map(String::from))
                .unwrap_or_else(|| "stream".to_string());
            let output_name = req
                .filename
                .as_deref()
                .map(sanitize_filename)
                .map(|f| match f.rsplit_once('.') {
                    Some((stem, _)) if !stem.is_empty() => stem.to_string(),
                    _ => f,
                });
            let filename = match &output_name {
                Some(stem) => format!("{stem}.mp4"),
                None => format!("{host}_stream.mp4"),
            };
            let matched = match_rule(&req.url, &filename, &rules_snapshot);
            let dir = req
                .destination_dir
                .clone()
                .or_else(|| matched.map(|r| r.destination_dir.clone()))
                .unwrap_or_else(|| self.default_dir.clone());
            let _ = std::fs::create_dir_all(&dir);

            DownloadTask {
                id: Uuid::new_v4().to_string(),
                url: req.url,
                mirrors: Vec::new(),
                filename,
                host,
                destination: dir,
                file_exists: false,
                total_bytes: None,
                downloaded_bytes: 0,
                speed_bps: 0,
                resumable: true,
                protocol: None,
                status: DownloadStatus::Queued,
                kind: DownloadKind::Stream,
                proxy: task_proxy.clone(),
                segments: vec![SegmentState {
                    index: 0,
                    start_byte: 0,
                    end_byte: 0,
                    downloaded_bytes: 0,
                    speed_bps: 0,
                    completed: false,
                    retries: 0,
                    stolen: false,
                    ..Default::default()
                }],
                headers: req.headers,
                format_id: req.format_id,
                output_name,
                matched_rule_id: matched.map(|r| r.id.clone()),
                pipeline_note: None,
                peers: None,
                sha256: None,
                expected_sha256: req.expected_sha256,
                error: None,
                created_at: now,
                updated_at: now,
            }
        } else {
            // Both lookups are independent network round trips. Running them
            // together keeps the sidecar probe off the critical path, so a slow or
            // absent ".sha256" cannot delay the first byte of the download.
            let sidecar_url = req.url.clone();
            let sidecar_client = self.client_for_task(task_proxy.as_deref()).await?;
            let sidecar = tokio::spawn(async move {
                probe_auto_sha256(&sidecar_client, &sidecar_url).await
            });
            // The primary URL is what the user pasted, not necessarily what is
            // reachable. If a mirror answers, the file is still downloadable, so
            // probe the primary first and then fall back rather than failing on
            // the one URL that happens to be dead.
            let client = self.client_for_task(task_proxy.as_deref()).await?;
            let probe = match probe_url(&client, &req.url, &req.headers).await {
                Ok(p) => p,
                Err(primary_err) => {
                    let mut found = None;
                    for mirror in req.mirrors.iter().map(|m| m.trim()).filter(|m| !m.is_empty()) {
                        match probe_url(&client, mirror, &req.headers).await {
                            Ok(p) => {
                                found = Some(p);
                                break;
                            }
                            Err(e) => tracing::warn!("mirror probe failed for {mirror}: {e}"),
                        }
                    }
                    match found {
                        Some(p) => p,
                        None => return Err(primary_err),
                    }
                }
            };
            let filename = sanitize_filename(&req.filename.unwrap_or(probe.filename));
            let matched = match_rule(&req.url, &filename, &rules_snapshot);
            let dir = req
                .destination_dir
                .clone()
                .or_else(|| matched.map(|r| r.destination_dir.clone()))
                .unwrap_or_else(|| self.default_dir.clone());
            let _ = std::fs::create_dir_all(&dir);
            let destination = dir.join(&filename);
            let requested_segs = req.segments.unwrap_or(16);

            let segments = match (probe.total_bytes, probe.resumable) {
                (Some(total), true) => plan_segments(total, requested_segs),
                (Some(total), false) => plan_segments(total, 1),
                (None, _) => vec![SegmentState {
                    index: 0,
                    start_byte: 0,
                    end_byte: 0,
                    downloaded_bytes: 0,
                    speed_bps: 0,
                    completed: false,
                    retries: 0,
                    stolen: false,
                    ..Default::default()
                }],
            };

            let expected_sha256 = match req.expected_sha256 {
                Some(h) => Some(h),
                None => sidecar.await.ok().flatten(),
            };

            let fresh = DownloadTask {
                id: Uuid::new_v4().to_string(),
                url: req.url,
                mirrors: req.mirrors,
                filename,
                host: probe.host,
                destination,
                file_exists: false,
                total_bytes: probe.total_bytes,
                downloaded_bytes: 0,
                speed_bps: 0,
                resumable: probe.resumable,
                protocol: probe.protocol.clone(),
                status: DownloadStatus::Queued,
                kind: DownloadKind::Http,
                proxy: task_proxy.clone(),
                segments,
                headers: req.headers,
                format_id: None,
                output_name: None,
                matched_rule_id: matched.map(|r| r.id.clone()),
                pipeline_note: None,
                peers: None,
                sha256: None,
                expected_sha256,
                error: None,
                created_at: now,
                updated_at: now,
            };

            // Same file, same size, a partial file on disk: this is an interrupted
            // download, not a new one. Picking it up again is the difference between
            // resuming at 70% and paying for the whole file twice.
            let previous = {
                let guard = self.tasks.read().await;
                pick_resume_candidate(guard.values(), &fresh.destination, fresh.total_bytes)
            };

            let resumed = match previous.and_then(|prev| resume_from(prev, &fresh)) {
                Some(task) => task,
                None => fresh,
            };
            // Only now, once the file is confirmed to be the right length, is it
            // worth reading parts of it back.
            let mut resumed = resumed;
            verify_resumed_segments(&mut resumed).await;
            resumed
        };

        {
            let mut guard = self.tasks.write().await;
            guard.insert(task.id.clone(), task.clone());
        }
        let _ = self.store.upsert(&task);

        self.dispatch_queued().await;
        Ok(task)
    }

    /// Change which exit a download that is not currently transferring uses.
    ///
    /// Only a task that is paused, queued, failed or done can be re-routed: the
    /// segment workers already in flight hold a client built for the old route,
    /// and swapping half of them would split one file across two exits with no
    /// way to say which bytes came from where. Returns the value that was
    /// actually applied (`None` = follow Settings, `Some("direct")`, or a URL),
    /// so a caller can show what happened instead of what it typed.
    pub async fn reroute(&self, id: &str, route: Option<&str>) -> Result<Option<String>, String> {
        let applied = normalize_task_proxy(route);
        if applied.is_none() {
            if let Some(raw) = route.map(str::trim).filter(|r| !r.is_empty()) {
                return Err(format!(
                    "not a route this build can use: {raw} (http://, https://, socks5://, socks5h://, or direct)"
                ));
            }
        }

        let mut guard = self.tasks.write().await;
        let task = guard
            .get_mut(id)
            .ok_or_else(|| format!("no download with id {id}"))?;
        if task.status == DownloadStatus::Active {
            return Err(
                "this download is transferring — pause it first, then change its route".to_string(),
            );
        }
        task.proxy = applied.clone();
        task.updated_at = Utc::now();
        let _ = self.store.upsert(task);
        Ok(applied)
    }

    pub async fn pause(&self, id: &str) -> Result<(), String> {
        if let Some(tok) = self.tokens.write().await.remove(id) {
            tok.cancel();
        }
        let mut guard = self.tasks.write().await;
        if let Some(task) = guard.get_mut(id) {
            if task.status == DownloadStatus::Active || task.status == DownloadStatus::Queued {
                task.status = DownloadStatus::Paused;
                task.speed_bps = 0;
                task.updated_at = Utc::now();
                let _ = self.store.upsert(task);
            }
        }
        drop(guard);
        self.dispatch_queued().await;
        Ok(())
    }

    pub async fn resume(&self, id: &str) -> Result<(), String> {
        let requeued = {
            let mut guard = self.tasks.write().await;
            match guard.get_mut(id) {
                Some(task)
                    if task.status == DownloadStatus::Paused
                        || task.status == DownloadStatus::Failed =>
                {
                    task.status = DownloadStatus::Queued;
                    task.error = None;
                    task.updated_at = Utc::now();
                    let _ = self.store.upsert(task);
                    true
                }
                _ => false,
            }
        };
        // A held queue starts nothing on its own, but resuming a download by hand is
        // the user saying "this one, now".
        if requeued && self.queue_held.load(Ordering::Relaxed) {
            return self.start_task(id).await;
        }
        self.dispatch_queued().await;
        Ok(())
    }

    pub async fn pause_all(&self) {
        let ids: Vec<String> = self.tasks.read().await.keys().cloned().collect();
        for id in ids {
            let _ = self.pause(&id).await;
        }
    }

    pub async fn remove(&self, id: &str) -> Result<(), String> {
        let _ = self.pause(id).await;
        self.tasks.write().await.remove(id);
        let _ = self.store.delete(id);
        Ok(())
    }

    /// Replace an expired signed URL (e.g. HTTP 403/410) while keeping all downloaded segment
    /// byte offsets intact, then immediately queue/resume the transfer.
    pub async fn refresh_url(&self, id: &str, new_url: String) -> Result<(), String> {
        let _ = self.pause(id).await;
        let parsed = url::Url::parse(&new_url).map_err(|e| format!("Invalid URL: {e}"))?;
        let new_host = parsed.host_str().unwrap_or("unknown").to_string();

        {
            let mut guard = self.tasks.write().await;
            let task = guard.get_mut(id).ok_or_else(|| "Task not found".to_string())?;
            task.url = new_url;
            task.host = new_host;
            task.error = None;
            task.status = DownloadStatus::Queued;
            for seg in &mut task.segments {
                seg.retries = 0;
            }
            task.updated_at = Utc::now();
            let _ = self.store.upsert(task);
        }

        self.schedule_notify.notify_one();
        Ok(())
    }

    async fn dispatch_queued(&self) {
        if self.queue_held.load(Ordering::Relaxed) {
            return;
        }
        let cfg = self.queue_config.read().await.clone();
        if !within_schedule(&cfg) {
            return;
        }

        let (to_start, space_holds): (Vec<String>, Vec<(String, String)>) = {
            let guard = self.tasks.read().await;
            let mut active_total = 0usize;
            let mut active_per_host: HashMap<String, usize> = HashMap::new();
            // Bytes already promised to running tasks, per destination folder. A
            // per-task pre-flight is not enough: four tasks that each fit alone can
            // still exceed the volume together, and then all four fail mid-write.
            // Keyed by volume, not by folder: two folders on one disk share one
            // pool of free space. The free figure is still read from a real path
            // on that volume, which is why the map holds the path too.
            let mut reserved: HashMap<String, u64> = HashMap::new();
            let mut free: HashMap<String, Option<u64>> = HashMap::new();
            for t in guard.values() {
                if t.status == DownloadStatus::Active {
                    active_total += 1;
                    *active_per_host.entry(t.host.clone()).or_insert(0) += 1;
                    if let (Some(total), Some(dir)) = (t.total_bytes, t.destination.parent()) {
                        let owed = total.saturating_sub(t.downloaded_bytes);
                        *reserved.entry(volume_key(dir)).or_insert(0) += owed;
                    }
                }
            }

            let mut queued: Vec<&DownloadTask> = guard
                .values()
                .filter(|t| t.status == DownloadStatus::Queued)
                .collect();
            queued.sort_by(|a, b| a.created_at.cmp(&b.created_at));

            let mut ids = Vec::new();
            let mut holds = Vec::new();
            for t in queued {
                if active_total >= cfg.max_concurrent_downloads.max(1) {
                    break;
                }
                let host_count = active_per_host.get(&t.host).copied().unwrap_or(0);
                if host_count >= cfg.max_per_host.max(1) {
                    continue;
                }

                // Only a known size can be promised. An unknown one goes ahead and
                // meets the volume when it gets there.
                if let (Some(total), Some(dir)) = (t.total_bytes, t.destination.parent()) {
                    let dir = dir.to_path_buf();
                    let owed = total.saturating_sub(t.downloaded_bytes);
                    let key = volume_key(&dir);
                    let free_here = *free
                        .entry(key.clone())
                        .or_insert_with(|| (self.space_probe)(&dir));
                    if let Some(free_here) = free_here {
                        let spoken = reserved.get(&key).copied().unwrap_or(0);
                        if owed > free_here.saturating_sub(spoken) {
                            holds.push((
                                t.id.clone(),
                                format!(
                                    "Waiting for space: {} needed, {} free after what is already running",
                                    human_bytes(owed),
                                    human_bytes(free_here.saturating_sub(spoken))
                                ),
                            ));
                            // Do not consume a slot: another task may still fit.
                            continue;
                        }
                    }
                    *reserved.entry(key).or_insert(0) += owed;
                }

                active_total += 1;
                *active_per_host.entry(t.host.clone()).or_insert(0) += 1;
                ids.push(t.id.clone());
            }
            (ids, holds)
        };

        for id in to_start {
            let _ = self.start_task(&id).await;
        }

        if !space_holds.is_empty() {
            // The scheduler re-plans every 500 ms, so only write when the message
            // actually changed rather than touching the database twice a second.
            let mut guard = self.tasks.write().await;
            let mut touched: Vec<DownloadTask> = Vec::new();
            for (id, msg) in space_holds {
                if let Some(t) = guard.get_mut(&id) {
                    if t.error.as_deref() != Some(msg.as_str()) {
                        t.error = Some(msg);
                        t.updated_at = Utc::now();
                        touched.push(t.clone());
                    }
                }
            }
            for t in &touched {
                let _ = self.store.upsert(t);
            }
        }
    }

    async fn start_task(&self, id: &str) -> Result<(), String> {
        let task = {
            let mut guard = self.tasks.write().await;
            let t = guard.get_mut(id).ok_or_else(|| "Task not found".to_string())?;
            if t.status == DownloadStatus::Completed || t.status == DownloadStatus::Active {
                return Ok(());
            }
            t.status = DownloadStatus::Active;
            t.error = None;
            t.updated_at = Utc::now();
            t.clone()
        };

        let cancel = CancellationToken::new();
        self.tokens
            .write()
            .await
            .insert(task.id.clone(), cancel.clone());

        let engine = self.clone();
        tokio::spawn(async move {
            match task.kind {
                DownloadKind::Http => engine.run_http_task(task, cancel).await,
                DownloadKind::Stream => engine.run_stream_task(task, cancel).await,
                DownloadKind::Torrent => engine.run_torrent_task(task, cancel).await,
            }
            engine.schedule_notify.notify_one();
        });

        Ok(())
    }

    async fn run_torrent_task(&self, task: DownloadTask, cancel: CancellationToken) {
        let tasks_ref = self.tasks.clone();
        let task_id = task.id.clone();

        let proxy = self.route_for_task(&task).await;
        let res = download_torrent(&task.url, &task.destination, proxy.as_deref(), cancel.clone(), |p| {
            if let Ok(mut guard) = tasks_ref.try_write() {
                if let Some(t) = guard.get_mut(&task_id) {
                    t.downloaded_bytes = p.downloaded_bytes;
                    t.total_bytes = p.total_bytes.or(t.total_bytes);
                    t.speed_bps = p.speed_bps;
                    t.peers = Some(p.peers);
                    // The real piece map when the backend reports one. Each cell
                    // is a run of pieces and its fill is the share of that run
                    // that is complete, so a half-filled cell means half of those
                    // pieces are actually on disk.
                    if let Some(pieces) = p.pieces.as_deref().filter(|p| !p.is_empty()) {
                        let buckets = PIECE_BUCKETS.min(pieces.len());
                        let cells = crate::piece::bucket_pieces(pieces, buckets);
                        if t.segments.len() != cells.len() {
                            t.segments = cells
                                .iter()
                                .enumerate()
                                .map(|(idx, _)| {
                                    let mut seg = SegmentState::default();
                                    seg.index = idx;
                                    seg.start_byte = 0;
                                    seg.end_byte = 99;
                                    seg
                                })
                                .collect();
                        }
                        for (seg, pct) in t.segments.iter_mut().zip(cells.iter()) {
                            seg.downloaded_bytes = *pct as u64;
                            seg.completed = *pct == 100;
                            seg.speed_bps = 0;
                        }
                        if let Some(last) = t.segments.last_mut() {
                            last.speed_bps = p.speed_bps;
                        }
                    } else if let Some(total) = t.total_bytes.filter(|&v| v > 0) {
                        // No bitfield (rqbit, or a magnet before metadata): fall
                        // back to slicing the overall ratio, and say so by
                        // leaving the piece counters empty.
                        let ratio = (p.downloaded_bytes as f64 / total as f64).clamp(0.0, 1.0);
                        let buckets = t.segments.len().max(1);
                        let filled = (ratio * buckets as f64) as usize;
                        for (idx, seg) in t.segments.iter_mut().enumerate() {
                            seg.start_byte = 0;
                            seg.end_byte = 99;
                            seg.downloaded_bytes = if idx < filled {
                                100
                            } else if idx == filled {
                                ((ratio * buckets as f64 - filled as f64) * 100.0) as u64
                            } else {
                                0
                            };
                            seg.completed = idx < filled;
                            seg.speed_bps = if idx == filled { p.speed_bps } else { 0 };
                        }
                    }
                    t.updated_at = Utc::now();
                }
            }
        })
        .await;

        self.tokens.write().await.remove(&task.id);
        let mut guard = self.tasks.write().await;
        if let Some(t) = guard.get_mut(&task.id) {
            t.speed_bps = 0;
            if cancel.is_cancelled() {
                t.status = DownloadStatus::Paused;
            } else {
                match res {
                    Ok(()) => {
                        t.status = DownloadStatus::Completed;
                        for seg in &mut t.segments {
                            seg.completed = true;
                            seg.speed_bps = 0;
                        }
                    }
                    Err(e) => {
                        t.status = DownloadStatus::Failed;
                        t.error = Some(e);
                    }
                }
            }
            t.updated_at = Utc::now();
            let _ = self.store.upsert(t);
        }
    }

    async fn run_stream_task(&self, task: DownloadTask, cancel: CancellationToken) {
        let tasks_ref = self.tasks.clone();
        let task_id = task.id.clone();

        let proxy = self.route_for_task(&task).await;
        let res = download_stream(
            &task.url,
            proxy.as_deref(),
            &task.destination,
            task.format_id.as_deref(),
            &task.headers,
            task.output_name.as_deref(),
            self.stream_cookie_browser.read().await.as_deref(),
            self.stream_playlist.load(Ordering::Relaxed),
            cancel.clone(),
            |p| {
                if let Ok(mut guard) = tasks_ref.try_write() {
                    if let Some(t) = guard.get_mut(&task_id) {
                        t.downloaded_bytes = p.downloaded_bytes;
                        t.total_bytes = p.total_bytes.or(t.total_bytes);
                        t.speed_bps = p.speed_bps;
                        if let Some(seg) = t.segments.first_mut() {
                            seg.downloaded_bytes = p.downloaded_bytes;
                            seg.end_byte = p.total_bytes.unwrap_or(p.downloaded_bytes).saturating_sub(1);
                            seg.speed_bps = p.speed_bps;
                        }
                        t.updated_at = Utc::now();
                    }
                }
            },
        )
        .await;

        self.tokens.write().await.remove(&task.id);
        let mut guard = self.tasks.write().await;
        if let Some(t) = guard.get_mut(&task.id) {
            t.speed_bps = 0;
            if cancel.is_cancelled() {
                t.status = DownloadStatus::Paused;
            } else {
                match res {
                    Ok(produced) => {
                        t.status = DownloadStatus::Completed;
                        // Report the file that exists, not the pre-merge stream: yt-dlp's
                        // progress line counts the video track alone, so a 476 KB video
                        // would otherwise settle at 252 KB, under a name nobody can open.
                        if produced.is_file() {
                            if let Some(name) = produced.file_name().and_then(|n| n.to_str()) {
                                t.filename = name.to_string();
                            }
                            if let Ok(meta) = std::fs::metadata(&produced) {
                                t.total_bytes = Some(meta.len());
                                t.downloaded_bytes = meta.len();
                            }
                            // Reveal and Open both act on `destination`; a folder would
                            // select whatever is newest in it, not this video.
                            t.destination = produced;
                        }
                        if let Some(seg) = t.segments.first_mut() {
                            seg.completed = true;
                        }
                    }
                    Err(e) => {
                        t.status = DownloadStatus::Failed;
                        t.error = Some(e);
                    }
                }
            }
            t.updated_at = Utc::now();
            let _ = self.store.upsert(t);
        }
    }

    /// Mark a task failed and persist it. Used where an error is knowable before
    /// any bytes move and returning `?` is not available.
    async fn fail_task(&self, task_id: &str, msg: String) {
        let mut guard = self.tasks.write().await;
        if let Some(t) = guard.get_mut(task_id) {
            t.status = DownloadStatus::Failed;
            t.error = Some(msg);
            t.speed_bps = 0;
            t.updated_at = Utc::now();
            let _ = self.store.upsert(t);
        }
    }

    async fn run_http_task(&self, task: DownloadTask, cancel: CancellationToken) {
        // Pre-flight: a known size that cannot fit is knowable now. Failing here
        // costs one syscall; failing at 97% costs the whole transfer and the bytes
        // already written. Resumed tasks only owe what is still missing.
        if let Some(total) = task.total_bytes {
            let owed = total.saturating_sub(task.downloaded_bytes);
            if owed > 0 {
                if let Some(free) = (self.space_probe)(&task.destination) {
                    if owed > free {
                        let msg = format!(
                            "Not enough disk space: {} still to download, {} free where this file goes",
                            human_bytes(owed),
                            human_bytes(free)
                        );
                        let mut guard = self.tasks.write().await;
                        if let Some(t) = guard.get_mut(&task.id) {
                            t.status = DownloadStatus::Failed;
                            t.error = Some(msg);
                            t.speed_bps = 0;
                            t.updated_at = Utc::now();
                            let _ = self.store.upsert(t);
                        }
                        return;
                    }
                }
            }
        }

        if let Some(total) = task.total_bytes {
            if let Ok(file) = OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(false)
                .open(&task.destination)
                .await
            {
                let _ = file.set_len(total).await;
            }
        }

        let shared_segs = Arc::new(RwLock::new(task.segments.clone()));
        let use_range = task.resumable && task.total_bytes.is_some();

        // The free number from pre-flight ages: other apps write, other tasks in
        // this queue land on the same volume. Watch it while we run and stop with
        // the real reason instead of letting the last writes hit ENOSPC.
        let space_trip: Arc<RwLock<Option<String>>> = Arc::new(RwLock::new(None));
        let space_watch = if let Some(total) = task.total_bytes {
            let segs = shared_segs.clone();
            let trip = space_trip.clone();
            let tok = cancel.clone();
            let dest = task.destination.clone();
            let probe = self.space_probe.clone();
            Some(tokio::spawn(async move {
                let mut ticker = interval(Duration::from_secs(2));
                ticker.tick().await;
                loop {
                    ticker.tick().await;
                    if tok.is_cancelled() {
                        return;
                    }
                    let downloaded: u64 = segs.read().await.iter().map(|s| s.downloaded_bytes).sum();
                    let remaining = total.saturating_sub(downloaded);
                    if remaining == 0 {
                        continue;
                    }
                    if let Some(free) = probe(&dest) {
                        if remaining > free {
                            *trip.write().await = Some(format!(
                                "Disk filled while downloading: {} still to fetch, {} free",
                                human_bytes(remaining),
                                human_bytes(free)
                            ));
                            tok.cancel();
                            return;
                        }
                    }
                }
            }))
        } else {
            None
        };
        let extra_headers = build_header_map(&task.headers);

        let sync_cancel = cancel.clone();
        let sync_segs = shared_segs.clone();
        let sync_tasks = self.tasks.clone();
        let sync_store = self.store.clone();
        let task_id = task.id.clone();

        let sync_handle = tokio::spawn(async move {
            let mut ticker = interval(Duration::from_millis(300));
            let mut rate = TransferRate::default();
            loop {
                tokio::select! {
                    _ = sync_cancel.cancelled() => break,
                    _ = ticker.tick() => {
                        let segs = sync_segs.read().await.clone();
                        let downloaded: u64 = segs.iter().map(|s| s.downloaded_bytes).sum();
                        let speed = rate.sample(tokio::time::Instant::now(), downloaded);
                        let mut guard = sync_tasks.write().await;
                        if let Some(t) = guard.get_mut(&task_id) {
                            t.segments = segs;
                            t.downloaded_bytes = downloaded;
                            t.speed_bps = speed;
                            t.updated_at = Utc::now();
                            let _ = sync_store.upsert(t);
                        }
                    }
                }
            }
        });

        let mut url_pool = vec![task.url.clone()];
        url_pool.extend(
            task.mirrors
                .iter()
                .map(|m| m.trim().to_string())
                .filter(|m| !m.is_empty()),
        );

        // On HTTP/1.1 a request owns its connection, so the pool below is not
        // needed: concurrent requests already each get a socket. On HTTP/2 they
        // would all share one, which is either exactly right or exactly wrong
        // depending on how the server meters bandwidth — so it gets measured.
        let pool = if task.protocol.as_deref() == Some("h2") && task.segments.len() > 1 {
            let wanted = task.segments.len().min(16);
            // Extra sockets must travel the same way as the first one, or half the
            // segments would try to reach the origin directly.
            // A task with its own route uses that route for every socket, including
            // the extra ones; `None` falls back to the global setting.
            let proxy_hint = match task.proxy.as_deref() {
                Some(p) if !p.is_empty() => Some(p.to_string()),
                _ => self.proxy.read().await.clone(),
            };
            let first = match self.client_for_task(task.proxy.as_deref()).await {
                Ok(c) => c,
                Err(e) => {
                    self.fail_task(&task.id, format!("Proxy for this download failed: {e}"))
                        .await;
                    return;
                }
            };
            let mut clients = vec![first];
            for _ in 1..wanted {
                // reqwest pools connections per Client, so a second Client is a
                // second socket and never a shared one.
                match build_http_client(proxy_hint.as_deref()) {
                    Ok(c) => clients.push(c),
                    Err(e) => {
                        tracing::warn!("extra connection unavailable: {e}");
                        break;
                    }
                }
            }
            Some(connpool::ConnPool::new(clients, wanted))
        } else {
            None
        };

        let distinct_hosts = {
            let mut seen = HashSet::new();
            url_pool.iter().filter_map(|u| Url::parse(u).ok())
                .filter_map(|u| u.host_str().map(|h| h.to_string()))
                .filter(|h| seen.insert(h.clone()))
                .count()
        };

        // One health record per distinct URL, shared by every worker, so a host
        // that just reset a connection is skipped by the other fifteen too.
        let mirror_health = Arc::new(mirrors::MirrorHealth::new(url_pool.len()));
        // Shared by every task on this host, not just this one: the ceiling a CDN
        // enforces is per client address, so sixteen connections per task and four
        // tasks is one budget, not four.
        let budget = self.budget_for(&task.host).await;
        // Tell the probe how much work is queued, so it only spends a 0.7 s window
        // on transfers long enough to earn it back.
        let task_bytes: u64 = task.total_bytes.unwrap_or(0);
        if task_bytes > 0 {
            budget.note_task(task_bytes as i64);
        }
        // With somewhere else to go, a URL that fails does not deserve five
        // retries: rotate first, and only spend the full budget when there is no
        // alternative. A dead mirror then costs one short delay, not four seconds.
        // One immediate retry, then rotate. The backoff exists to give a single
        // flaky route time to recover; when other routes exist, rotating is the
        // faster recovery, so waiting is the wrong move.
        let retry_budget = if url_pool.len() > 1 { 1 } else { segment::MAX_RETRIES };

        let mut handles = Vec::new();
        // Shared by every worker: sixteen sockets go quiet together, and the
        // patience for that is a property of the transfer, not of a segment.
        let silence = std::sync::Arc::new(SilenceWatch::default());
        // Resolved once: every worker on this task talks the task's own route.
        let task_client = match self.client_for_task(task.proxy.as_deref()).await {
            Ok(c) => c,
            Err(e) => {
                self.fail_task(&task.id, format!("Proxy for this download failed: {e}"))
                    .await;
                return;
            }
        };
        for i in 0..task.segments.len() {
            let client = task_client.clone();
            let urls = url_pool.clone();
            let budget = budget.clone();
            let dest = task.destination.clone();
            let segs = shared_segs.clone();
            let hdrs = extra_headers.clone();
            let limiter = self.limiter.clone();
            let tok = cancel.clone();
            let pool = pool.clone();
            let health = mirror_health.clone();
            let silence = silence.clone();
            handles.push(tokio::spawn(async move {
                run_segment_worker(
                    client, pool, urls, health, budget, &dest, i, segs, hdrs, limiter, tok,
                    silence, use_range, retry_budget,
                )
                    .await
            }));
        }

        let mut first_err: Option<String> = None;
        for h in handles {
            match h.await {
                Ok(Ok(())) => {}
                Ok(Err(e)) => {
                    if first_err.is_none() {
                        first_err = Some(e);
                    }
                }
                Err(e) => {
                    if first_err.is_none() {
                        first_err = Some(format!("Worker panicked: {e}"));
                    }
                }
            }
        }

        segment::seg_trace(|| "all workers joined".to_string());
        sync_handle.abort();
        if let Some(w) = space_watch {
            w.abort();
        }
        self.tokens.write().await.remove(&task.id);
        // Whatever happened, this task no longer contributes expected bytes to the
        // host's probe budget.
        if task_bytes > 0 {
            budget.note_task(-(task_bytes as i64));
        }

        // Is what this budget just learned worth storing? Two ways it is not:
        // the transfer failed — a host that blocked us mid-flight is evidence
        // about its patience, not about its connection policy — and the bytes
        // came from another host, which would file a mirror's verdict under the
        // dead primary's name.
        {
            let served = mirror_health.served_counts();
            let own_bytes = distinct_hosts <= 1 || served.first().copied().unwrap_or(0) > 0;
            let clean = first_err.is_none();
            let mut held = self.unattributable.write().await;
            if clean && own_bytes {
                held.remove(&task.host);
            } else {
                held.insert(task.host.clone());
            }
        }

        let final_segs = shared_segs.read().await.clone();
        let downloaded: u64 = final_segs.iter().map(|s| s.downloaded_bytes).sum();

        // A disk-full stop cancels the workers, but it is not a pause: the task
        // must land in Failed with the reason, or the user will hit resume and
        // watch it die again.
        if let Some(msg) = space_trip.read().await.clone() {
            let mut guard = self.tasks.write().await;
            if let Some(t) = guard.get_mut(&task.id) {
                t.segments = final_segs;
                t.downloaded_bytes = downloaded;
                t.speed_bps = 0;
                t.status = DownloadStatus::Failed;
                t.error = Some(msg);
                t.updated_at = Utc::now();
                let _ = self.store.upsert(t);
            }
            return;
        }

        if cancel.is_cancelled() {
            let mut guard = self.tasks.write().await;
            if let Some(t) = guard.get_mut(&task.id) {
                t.segments = final_segs;
                t.downloaded_bytes = downloaded;
                t.speed_bps = 0;
                t.status = DownloadStatus::Paused;
                t.updated_at = Utc::now();
                let _ = self.store.upsert(t);
            }
            return;
        }

        if let Some(err) = first_err {
            let mut guard = self.tasks.write().await;
            if let Some(t) = guard.get_mut(&task.id) {
                t.segments = final_segs;
                t.downloaded_bytes = downloaded;
                t.speed_bps = 0;
                t.status = DownloadStatus::Failed;
                t.error = Some(err);
                t.updated_at = Utc::now();
                let _ = self.store.upsert(t);
            }
            return;
        }

        // With no published hash to compare against and no rule waiting for one, the
        // checksum is a detail to look up later, not a condition for using the file.
        // Reading 4 GiB back takes 2.6 s here and 100 GB would take a minute, all of
        // it after the last byte arrived.
        if task.expected_sha256.is_none() && task.matched_rule_id.is_none() {
            self.mark_checksum_pending(&task.id, true);
            {
                let mut guard = self.tasks.write().await;
                if let Some(t) = guard.get_mut(&task.id) {
                    t.status = DownloadStatus::Completed;
                    t.speed_bps = 0;
                    t.segments = final_segs;
                    t.downloaded_bytes = downloaded;
                    t.updated_at = Utc::now();
                    let _ = self.store.upsert(t);
                }
            }
            self.push_telemetry().await;
            let engine = self.clone();
            tokio::spawn(async move { engine.fill_in_checksum(&task.id, &task.destination).await });
            return;
        }

        {
            let mut guard = self.tasks.write().await;
            if let Some(t) = guard.get_mut(&task.id) {
                t.status = DownloadStatus::Verifying;
                t.speed_bps = 0;
                t.segments = final_segs.clone();
                t.downloaded_bytes = downloaded;
            }
        }

        let computed = hash::compute_sha256(&task.destination).await.ok();

        // Run matched routing rule post-download pipeline (extract / hook)
        let mut pipeline_note = None;
        let mut pipeline_err = None;
        if let Some(rule_id) = &task.matched_rule_id {
            let matched_rule = self
                .rules
                .read()
                .await
                .iter()
                .find(|r| &r.id == rule_id)
                .cloned();
            if let Some(rule) = matched_rule {
                match run_post_pipeline(&rule, &task.destination, &task.url, computed.as_deref()).await {
                    Ok(note) => pipeline_note = note,
                    Err(e) => pipeline_err = Some(e),
                }
            }
        }

        let mut guard = self.tasks.write().await;
        if let Some(t) = guard.get_mut(&task.id) {
            t.sha256 = computed.clone();
            t.pipeline_note = pipeline_note;
            if let (Some(exp), Some(got)) = (&t.expected_sha256, &computed) {
                if !exp.eq_ignore_ascii_case(got) {
                    t.status = DownloadStatus::Failed;
                    // The bytes on disk are not the file we asked for. Keeping the
                    // offsets would make every retry fail the same check, so drop
                    // them: the next attempt starts from a clean slate.
                    for seg in &mut t.segments {
                        seg.downloaded_bytes = 0;
                        seg.completed = false;
                        seg.speed_bps = 0;
                        seg.retries = 0;
                        seg.slow_ms = 0;
                    }
                    t.downloaded_bytes = 0;
                    t.sha256 = None;
                    t.error = Some(format!("SHA-256 mismatch: expected {exp}, got {got}"));
                } else {
                    t.status = DownloadStatus::Completed;
                }
            } else if let Some(perr) = pipeline_err {
                t.status = DownloadStatus::Completed;
                t.error = Some(perr);
            } else {
                t.status = DownloadStatus::Completed;
            }
            t.updated_at = Utc::now();
            let _ = self.store.upsert(t);
        }
        drop(guard);
        // The periodic snapshot runs every 500 ms. Waiting for it after the last
        // byte means a finished download still looks unfinished for up to half a
        // second: the UI shows "downloading" while the file is done, and the CLI
        // holds the process open. Terminal states are pushed immediately.
        self.push_telemetry().await;
    }

    fn mark_checksum_pending(&self, id: &str, pending: bool) {
        let mut ids = self.checksums_pending.lock().unwrap_or_else(|e| e.into_inner());
        if pending {
            ids.insert(id.to_string());
        } else {
            ids.remove(id);
        }
    }

    /// Work out the checksum of a file that is already in use.
    async fn fill_in_checksum(&self, id: &str, path: &Path) {
        let computed = hash::compute_sha256(path).await;
        {
            let mut guard = self.tasks.write().await;
            match (guard.get_mut(id), computed) {
                // Still the finished download it was: a file fetched again meanwhile
                // is not the one that was just read.
                (Some(t), Ok(sha)) if t.status == DownloadStatus::Completed => {
                    t.sha256 = Some(sha);
                    let _ = self.store.upsert(t);
                }
                (_, Err(e)) => tracing::warn!("checksum of {} not available: {e}", path.display()),
                _ => {}
            }
            self.mark_checksum_pending(id, false);
        }
        self.push_telemetry().await;
    }

    /// The checksum of a finished download, waiting for it if it is being worked out.
    pub async fn final_checksum(&self, id: &str) -> Option<String> {
        loop {
            let pending = self
                .checksums_pending
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .contains(id);
            if !pending {
                return self.tasks.read().await.get(id).and_then(|t| t.sha256.clone());
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    /// Checksums that were cut off by closing the app, one file at a time.
    fn finish_missing_checksums(&self) {
        let engine = self.clone();
        tokio::spawn(async move {
            let missing: Vec<(String, PathBuf)> = engine
                .tasks
                .read()
                .await
                .values()
                .filter(|t| {
                    t.kind == DownloadKind::Http
                        && t.status == DownloadStatus::Completed
                        && t.sha256.is_none()
                        && std::fs::metadata(&t.destination)
                            .is_ok_and(|m| m.len() == t.downloaded_bytes)
                })
                .map(|t| (t.id.clone(), t.destination.clone()))
                .collect();
            for (id, path) in missing {
                engine.mark_checksum_pending(&id, true);
                engine.fill_in_checksum(&id, &path).await;
            }
        });
    }

    /// Send a snapshot now, if anyone is listening.
    async fn push_telemetry(&self) {
        if self.telemetry_tx.receiver_count() > 0 {
            let snap = self.snapshot().await;
            let _ = self.telemetry_tx.send(snap);
        }
    }

    fn spawn_auto_call_monitor(&self) {
        let engine = self.clone();
        tokio::spawn(async move {
            let mut ticker = interval(Duration::from_secs(5));
            let mut auto_engaged = false;
            loop {
                ticker.tick().await;
                if !engine.auto_call_mode.load(Ordering::Relaxed) {
                    if auto_engaged {
                        engine.set_call_mode(false);
                        auto_engaged = false;
                    }
                    continue;
                }
                let detected = tokio::task::spawn_blocking(autocall::detect_active_call_app)
                    .await
                    .ok()
                    .flatten();
                *engine.detected_call_app.write().await = detected.clone();
                if detected.is_some() && !engine.call_mode.load(Ordering::Relaxed) {
                    engine.set_call_mode(true);
                    auto_engaged = true;
                } else if detected.is_none() && auto_engaged {
                    engine.set_call_mode(false);
                    auto_engaged = false;
                }
            }
        });
    }

    fn spawn_telemetry_and_scheduler_loop(&self) {
        let engine = self.clone();
        tokio::spawn(async move {
            let mut ticker = interval(Duration::from_millis(500));
            loop {
                tokio::select! {
                    _ = engine.schedule_notify.notified() => {
                        engine.dispatch_queued().await;
                    }
                    _ = ticker.tick() => {
                        engine.dispatch_queued().await;
                        if engine.telemetry_tx.receiver_count() > 0 {
                            let snap = engine.snapshot().await;
                            let _ = engine.telemetry_tx.send(snap);
                        }
                    }
                }
            }
        });
    }
}

fn within_schedule(cfg: &QueueConfig) -> bool {
    match (cfg.schedule_start_hour, cfg.schedule_end_hour) {
        (Some(start), Some(end)) => {
            let h = Local::now().hour() as u8;
            if start <= end {
                h >= start && h < end
            } else {
                h >= start || h < end
            }
        }
        _ => true,
    }
}

fn load_or_create_token(db_path: Option<&PathBuf>) -> String {
    if let Some(p) = db_path {
        let tok_path = p.with_file_name("bridge.token");
        if let Ok(existing) = std::fs::read_to_string(&tok_path) {
            let trimmed = existing.trim();
            if !trimmed.is_empty() {
                return trimmed.to_string();
            }
        }
        let generated = format!("ks_{}", Uuid::new_v4().simple());
        if let Some(parent) = tok_path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let _ = std::fs::write(&tok_path, &generated);
        return generated;
    }
    format!("ks_{}", Uuid::new_v4().simple())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_task_route_is_the_three_things_it_can_be() {
        // Unset and blank both mean "whatever Settings says", not "no proxy".
        assert_eq!(normalize_task_proxy(None), None);
        assert_eq!(normalize_task_proxy(Some("   ")), None);
        // Direct is a word, not a URL: it has to survive as itself so the client
        // can switch proxying off entirely instead of inheriting the environment.
        assert_eq!(normalize_task_proxy(Some("Direct")), Some("direct".into()));
        assert_eq!(
            normalize_task_proxy(Some("http://proxy.corp:3128")),
            Some("http://proxy.corp:3128".into())
        );
        // A typo loses the route, not the download: it falls back to Settings
        // rather than building a client that fails on every request.
        assert_eq!(normalize_task_proxy(Some("proxy.corp:3128")), None);
        assert_eq!(normalize_task_proxy(Some("ftp://nope")), None);
    }

    #[test]
    fn human_bytes_reads_like_a_person_wrote_it() {
        assert_eq!(human_bytes(0), "0 B");
        assert_eq!(human_bytes(999), "999 B");
        assert_eq!(human_bytes(1_500), "1.5 KB");
        assert_eq!(human_bytes(4_400_000_000), "4.4 GB");
    }

    // The volume matters, not the exact number: this runs on whatever the CI
    // machine has, so it only asserts that a real directory answers with a total
    // larger than zero and a free figure that fits inside it.
    #[test]
    fn available_at_answers_for_a_real_directory() {
        let dir = std::env::temp_dir();
        let free = available_at(&dir).expect("temp dir must have a volume");
        assert!(free > 0);
    }

    // A routing rule can name a folder that does not exist yet; the walk upward
    // is what stops that from reading as "no space information".
    #[test]
    fn available_at_walks_up_to_an_existing_ancestor() {
        let dir = std::env::temp_dir().join("kestrem-not-created-yet").join("deeper");
        assert!(available_at(&dir).is_some());
    }
    use crate::batch::expand_batch_input;
    use crate::segment::try_steal_segment;
    use crate::stream::parse_progress_line;
    use crate::torrent::parse_aria2_progress;

    #[test]
    fn test_plan_segments_splits_evenly() {
        let segs = plan_segments(16 * 1024 * 1024, 8);
        assert_eq!(segs.len(), 8);
        assert_eq!(segs[0].start_byte, 0);
        assert_eq!(segs[7].end_byte, 16 * 1024 * 1024 - 1);
        let total: u64 = segs.iter().map(|s| s.total_bytes()).sum();
        assert_eq!(total, 16 * 1024 * 1024);
    }

    #[test]
    fn test_plan_segments_respects_min_size() {
        let segs = plan_segments(100 * 1024, 16);
        assert_eq!(segs.len(), 1);
    }

    #[test]
    fn test_work_stealing_bisects_largest_remaining_with_zero_gaps() {
        let total = 10 * 1024 * 1024;
        let mut segs = plan_segments(total, 2);
        // seg 0 finished at 8 MiB/s; seg 1 has moved 1 MiB but is stalled. That
        // contrast is the reason to steal — without it there is no evidence that
        // seg 1 is slow, only that it is large.
        segs[0].downloaded_bytes = segs[0].total_bytes();
        segs[0].completed = true;
        segs[0].speed_bps = 8 << 20;
        segs[1].downloaded_bytes = 1024 * 1024;
        segs[1].slow_ms = 1000;

        let stolen_idx = try_steal_segment(&mut segs, 0).expect("should steal from seg 1");
        assert_eq!(stolen_idx, 2);
        assert!(segs[2].stolen);
        assert_eq!(segs[1].end_byte + 1, segs[2].start_byte);
        assert_eq!(segs[2].end_byte, total - 1);

        let covered: u64 = segs.iter().map(|s| s.total_bytes()).sum();
        assert_eq!(covered, total);
    }

    #[test]
    fn test_stream_url_detection_and_progress_parser() {
        assert!(is_stream_url("https://www.youtube.com/watch?v=dQw4w9WgXcQ"));
        assert!(is_stream_url("https://cdn.example.com/live/master.m3u8"));
        assert!(!is_stream_url("https://releases.ubuntu.com/26.04/ubuntu.iso"));

        let p = parse_progress_line("KESTREM|5242880|10485760|NA|1048576.5")
            .expect("should parse progress");
        assert_eq!(p.downloaded_bytes, 5242880);
        assert_eq!(p.total_bytes, Some(10485760));
        assert_eq!(p.speed_bps, 1048576);
    }

    #[test]
    fn test_batch_pattern_expander() {
        let urls = expand_batch_input(
            "Check out https://cdn.example.com/img_[001-003].png and https://site.io/part_[a-c].bin",
        );
        assert_eq!(
            urls,
            vec![
                "https://cdn.example.com/img_001.png",
                "https://cdn.example.com/img_002.png",
                "https://cdn.example.com/img_003.png",
                "https://site.io/part_a.bin",
                "https://site.io/part_b.bin",
                "https://site.io/part_c.bin",
            ]
        );
    }

    #[test]
    fn test_routing_rules_matching() {
        let rules = default_rules(std::path::Path::new("/tmp/Downloads"));
        let r = match_rule("https://blender.org/blender.dmg", "blender.dmg", &rules)
            .expect("should match installer rule");
        assert_eq!(r.id, "installers");
        assert_eq!(r.destination_dir, PathBuf::from("/tmp/Downloads/Installers"));
    }

    #[test]
    fn test_magnet_and_aria2_parser() {
        let meta = parse_magnet(
            "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567&dn=Ubuntu+26.04&xl=2147483648",
        )
        .expect("should parse magnet");
        assert_eq!(meta.display_name, "Ubuntu 26.04");
        assert_eq!(meta.exact_length, Some(2147483648));

        let prog = parse_aria2_progress("[#a1b2c3 10MiB/100MiB(10%) CN:12 SD:4 DL:5MiB]")
            .expect("should parse aria2 progress");
        assert_eq!(prog.peers, 12);
        assert_eq!(prog.speed_bps, 5 * 1024 * 1024);
    }

    #[test]
    fn test_sanitize_filename_blocks_traversal() {
        assert_eq!(sanitize_filename("../../.zshrc"), "zshrc");
        assert_eq!(sanitize_filename("/etc/passwd"), "passwd");
        assert_eq!(sanitize_filename("..\\..\\Windows\\evil.dll"), "evil.dll");
        assert_eq!(sanitize_filename(".."), "download.bin");
        assert_eq!(sanitize_filename(""), "download.bin");
        assert_eq!(sanitize_filename("a/"), "download.bin");
        assert_eq!(sanitize_filename("bad\0name:?.iso"), "bad_name__.iso");
        assert_eq!(sanitize_filename("ubuntu-26.04.iso"), "ubuntu-26.04.iso");
        let long = "é".repeat(200);
        assert!(sanitize_filename(&long).len() <= 255);
    }

    #[tokio::test]
    async fn test_stream_flag_routes_any_page_to_ytdlp_with_requested_name() {
        let dir = std::env::temp_dir().join(format!("kestrem-test-{}", Uuid::new_v4().simple()));
        let engine = DownloadEngine::new(None, Some(dir.clone())).expect("engine init");
        let mut headers = HashMap::new();
        headers.insert("Referer".to_string(), "https://news.example.com/story".to_string());
        let task = engine
            .add_download(AddDownloadRequest {
                url: "https://news.example.com/story".into(),
                mirrors: Vec::new(),
                destination_dir: Some(dir.clone()),
                filename: Some("Launch Day: Recap.mp4".into()),
                segments: None,
                expected_sha256: None,
                headers,
                format_id: None,
                proxy: None,
                stream: true,
            })
            .await
            .expect("stream task queued without probing the page");
        let _ = engine.remove(&task.id).await;
        let _ = std::fs::remove_dir_all(&dir);

        assert_eq!(task.kind, DownloadKind::Stream);
        assert_eq!(task.output_name.as_deref(), Some("Launch Day_ Recap"));
        assert_eq!(task.filename, "Launch Day_ Recap.mp4");
        assert_eq!(task.headers.get("Referer").map(String::as_str), Some("https://news.example.com/story"));
    }

    #[test]
    #[test]
    fn sidecar_status_names_the_path_it_found() {
        let s = crate::stream::detect_sidecars();
        // A boolean without a path is the state that made "missing" unactionable.
        assert_eq!(s.yt_dlp_available, s.yt_dlp_path.is_some());
        assert_eq!(s.ffmpeg_available, s.ffmpeg_path.is_some());
    }

    fn test_ytdlp_output_template_and_header_args() {
        use crate::stream::{header_args, output_template_name};
        assert_eq!(output_template_name(None), "%(title)s.%(ext)s");
        assert_eq!(output_template_name(Some("  ")), "%(title)s.%(ext)s");
        assert_eq!(output_template_name(Some("100% Real")), "100%% Real.%(ext)s");

        let mut h = HashMap::new();
        h.insert("Referer".to_string(), "https://site.example/watch".to_string());
        h.insert("Cookie".to_string(), "a=1; b=2".to_string());
        h.insert("X-Evil\r\nInjected".to_string(), "x".to_string());
        h.insert("User-Agent".to_string(), "UA\r\nX-Injected: 1".to_string());
        assert_eq!(
            header_args(&h),
            vec!["Cookie:a=1; b=2".to_string(), "Referer:https://site.example/watch".to_string()]
        );
    }

    #[test]
    fn test_auto_sha256_parser() {
        let sample = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855  ubuntu.iso\n";
        assert_eq!(
            crate::segment::parse_sha256_token(sample).as_deref(),
            Some("e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855")
        );
    }

    #[test]
    fn test_link_grabber_rss_and_semver() {
        let base = url::Url::parse("https://releases.example.com/v1/").unwrap();
        let html = r#"<a href="app.dmg">Mac</a><a href="/files/archive.zip">Zip</a><a href="page.html">Ignore</a>"#;
        let links = crate::grabber::extract_links_from_html(&base, html);
        assert_eq!(links.len(), 2);
        assert_eq!(links[0].filename, "app.dmg");
        assert_eq!(links[1].url, "https://releases.example.com/files/archive.zip");

        let xml = r#"<rss><channel><item><title>Episode 1</title><enclosure url="https://cdn.example.com/ep1.mp3" /></item></channel></rss>"#;
        let entries = crate::rss::parse_rss_xml(xml);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].download_url, "https://cdn.example.com/ep1.mp3");

        assert!(crate::updater::is_newer_semver("0.2.0", "0.3.0"));
        assert!(!crate::updater::is_newer_semver("0.3.0", "0.3.0"));
    }

    #[tokio::test]
    async fn test_engine_store_and_call_mode() {
        let engine = DownloadEngine::new(None, None).expect("engine init");
        assert!(!engine.snapshot().await.call_mode);
        engine.set_call_mode(true);
        let snap = engine.snapshot().await;
        assert!(snap.call_mode);
        assert_eq!(snap.speed_limit_bps, Some(CALL_MODE_CAP_BPS));
    }

    #[test]
    fn transfer_rate_is_bytes_over_the_last_two_seconds() {
        let t = tokio::time::Instant::now();
        let ms = |n| t + Duration::from_millis(n);
        let mut r = TransferRate::default();
        assert_eq!(r.sample(t, 0), 0);
        // A 4 MiB opening burst, then a steady 1 MiB/s
        assert_eq!(r.sample(ms(300), 4 << 20), (4u64 << 20) * 10 / 3);
        let mut got = 0;
        for i in 1..=10u64 {
            got = r.sample(ms(300 + i * 300), (4 << 20) + i * 300 * (1 << 20) / 1000);
        }
        // Three seconds on, the burst has left the window entirely.
        let mib = 1u64 << 20;
        assert!(got > mib * 95 / 100 && got < mib * 105 / 100, "{got}");
        // Paused: no new bytes, the rate falls to zero within the window.
        let total = (4 << 20) + 3000 * (1 << 20) / 1000;
        for i in 1..=8u64 {
            got = r.sample(ms(3300 + i * 300), total);
        }
        assert_eq!(got, 0);
        // A segment reset moves the total backwards: no garbage, just a fresh start.
        assert_eq!(r.sample(ms(6000), 1000), 0);
    }

    /// Re-routing is a change for the next attempt, and the refusals matter more
    /// than the success: a task mid-transfer, an unknown id, and a value that is
    /// not a route must all come back as errors rather than silently doing nothing.
    /// A route test has to fail *honestly*: the address it tried, how long it
    /// waited, and the reason. `127.0.0.1:1` refuses instantly, so this asserts
    /// the shape without touching the network.
    #[tokio::test]
    async fn route_test_names_the_proxy_that_failed() {
        let engine = DownloadEngine::new(None, None).expect("engine init");
        let r = engine.test_route(Some("http://127.0.0.1:1")).await;
        assert!(!r.ok);
        assert_eq!(r.via, "http://127.0.0.1:1");
        assert!(r.status.is_none());
        assert!(r.error.is_some(), "a failure without a reason is useless");
        assert!(r.target.starts_with("http://"), "the test says who it contacted: {}", r.target);
    }

    #[tokio::test]
    async fn reroute_changes_the_next_attempt_only() {
        let engine = DownloadEngine::new(None, None).expect("engine init");
        let mut task = task_fixture(std::path::Path::new("/tmp/kestrem-reroute.bin"));
        task.id = "reroute-1".into();
        engine.tasks.write().await.insert(task.id.clone(), task);

        // Paused: allowed, and the value comes back normalised, not as typed.
        let applied = engine.reroute("reroute-1", Some("  DIRECT ")).await.unwrap();
        assert_eq!(applied.as_deref(), Some("direct"));
        assert_eq!(
            engine.tasks.read().await.get("reroute-1").unwrap().proxy.as_deref(),
            Some("direct")
        );

        // Back to following Settings, spelled as an empty string.
        assert_eq!(engine.reroute("reroute-1", Some("  ")).await.unwrap(), None);
        assert_eq!(
            engine.tasks.read().await.get("reroute-1").unwrap().proxy.as_deref(),
            None
        );

        // A real address is kept verbatim; a bare host:port is refused.
        assert_eq!(
            engine.reroute("reroute-1", Some("socks5h://127.0.0.1:1080")).await.unwrap().as_deref(),
            Some("socks5h://127.0.0.1:1080")
        );
        let err = engine.reroute("reroute-1", Some("127.0.0.1:1080")).await.unwrap_err();
        assert!(err.contains("not a route"), "{err}");
        // The refusal must not have changed what was there.
        assert_eq!(
            engine.tasks.read().await.get("reroute-1").unwrap().proxy.as_deref(),
            Some("socks5h://127.0.0.1:1080")
        );

        assert!(engine.reroute("nope", Some("direct")).await.unwrap_err().contains("no download"));

        // Mid-transfer: refused, because half the segments already hold a client
        // built for the old route.
        engine.tasks.write().await.get_mut("reroute-1").unwrap().status = DownloadStatus::Active;
        let err = engine.reroute("reroute-1", Some("direct")).await.unwrap_err();
        assert!(err.contains("pause it first"), "{err}");
    }

    #[tokio::test]
    async fn test_settings_survive_a_restart() {
        let dir = std::env::temp_dir().join(format!("kestrem-restart-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let db = dir.join("kestremdm.sqlite");
        let mb = 1024 * 1024;
        let queue = QueueConfig {
            max_concurrent_downloads: 2,
            max_per_host: 3,
            schedule_start_hour: Some(1),
            schedule_end_hour: Some(6),
        };

        {
            let engine = DownloadEngine::with_saved_settings(db.clone(), Some(dir.clone())).unwrap();
            engine.set_speed_limit_bps(Some(5 * mb)).await.unwrap();
            engine.set_queue_config(queue.clone()).await.unwrap();
            engine.set_auto_call_mode(true).await.unwrap();
            engine.set_queue_held(true).await.unwrap();
            // Forced Call Mode is a "right now" switch and is not carried over.
            engine.set_call_mode(true);
        }

        let engine = DownloadEngine::with_saved_settings(db.clone(), Some(dir.clone())).unwrap();
        let snap = engine.snapshot().await;
        assert_eq!(snap.user_speed_limit_bps, Some(5 * mb));
        assert_eq!(snap.speed_limit_bps, Some(5 * mb), "the cap is enforced, not just remembered");
        assert_eq!(snap.queue_config, queue);
        assert!(snap.auto_call_mode);
        assert!(
            snap.queue_held,
            "a held queue must not start everything on the next launch"
        );
        assert!(!snap.call_mode);
        assert!(snap.settings_error.is_none());

        // A one-shot engine on the same database must not inherit any of it:
        // a shell download outside active hours would otherwise never start.
        let oneshot = DownloadEngine::new(Some(db.clone()), Some(dir.clone())).unwrap();
        let snap = oneshot.snapshot().await;
        assert_eq!(snap.speed_limit_bps, None);
        assert_eq!(snap.queue_config, QueueConfig::default());
        assert!(!snap.auto_call_mode);
        assert!(!snap.queue_held);

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Two tasks that each fit alone must not both start. Without the
    /// reservation both go Active, both pass their own pre-flight, and both die
    /// mid-write — the case a per-task check cannot see.
    /// Two folders on one disk share one pool of free space. Reserving per
    /// folder would pass both checks and fail the disk — the same bug one level up.
    #[tokio::test]
    async fn queue_reserves_space_across_folders_on_one_volume() {
        let root = std::env::temp_dir().join(format!("kestrem-vol-{}", Uuid::new_v4().simple()));
        let videos = root.join("Videos");
        let archives = root.join("Archives");
        std::fs::create_dir_all(&videos).unwrap();
        std::fs::create_dir_all(&archives).unwrap();
        assert_eq!(
            volume_key(&videos),
            volume_key(&archives),
            "both folders are on the temp volume"
        );

        let mut engine = DownloadEngine::new(None, Some(root.clone())).expect("engine init");
        engine
            .set_queue_config(QueueConfig {
                max_concurrent_downloads: 4,
                max_per_host: 4,
                schedule_start_hour: None,
                schedule_end_hour: None,
            })
            .await
            .unwrap();
        let free = Arc::new(AtomicU64::new(100 * 1024 * 1024));
        let seen = free.clone();
        engine.space_probe = Arc::new(move |_| Some(seen.load(Ordering::Relaxed)));

        let make = |name: &str, dir: &std::path::Path, offset: i64| DownloadTask {
            id: Uuid::new_v4().simple().to_string(),
            url: "http://127.0.0.1:9/never".into(),
            mirrors: Vec::new(),
            filename: name.into(),
            host: "127.0.0.1".into(),
            destination: dir.join(name),
            file_exists: false,
            total_bytes: Some(60 * 1024 * 1024),
            downloaded_bytes: 0,
            speed_bps: 0,
            resumable: true,
            protocol: None,
            status: DownloadStatus::Queued,
            kind: DownloadKind::Http,
            segments: Vec::new(),
            headers: HashMap::new(),
            format_id: None,
            output_name: None,
            matched_rule_id: None,
            pipeline_note: None,
            peers: None,
            sha256: None,
            expected_sha256: None,
            error: None,
            created_at: Utc::now() + chrono::Duration::milliseconds(offset),
            updated_at: Utc::now(),
            proxy: None,
        };

        let a = make("movie.mp4", &videos, 0);
        let b = make("dataset.zip", &archives, 10);
        {
            let mut guard = engine.tasks.write().await;
            guard.insert(a.id.clone(), a.clone());
            guard.insert(b.id.clone(), b.clone());
        }
        engine.store.upsert(&a).unwrap();
        engine.store.upsert(&b).unwrap();

        engine.dispatch_queued().await;
        let got = {
            let guard = engine.tasks.read().await;
            (
                guard.get(&a.id).map(|t| t.status),
                guard.get(&b.id).map(|t| (t.status, t.error.clone())),
            )
        };
        assert_eq!(got.0, Some(DownloadStatus::Active));
        let (bs, berr) = got.1.unwrap();
        assert_eq!(
            bs,
            DownloadStatus::Queued,
            "a different folder on the same disk must not buy extra space"
        );
        assert!(berr.unwrap_or_default().starts_with("Waiting for space:"));

        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn queue_reserves_space_across_tasks() {
        let dir = std::env::temp_dir().join(format!("kestrem-space-{}", Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut engine = DownloadEngine::new(None, Some(dir.clone())).expect("engine init");
        engine
            .set_queue_config(QueueConfig {
                max_concurrent_downloads: 4,
                max_per_host: 4,
                schedule_start_hour: None,
                schedule_end_hour: None,
            })
            .await
            .unwrap();

        // 100 MB free, both tasks 60 MB, both landing in the same folder.
        let free = Arc::new(AtomicU64::new(100 * 1024 * 1024));
        let seen = free.clone();
        engine.space_probe = Arc::new(move |_| Some(seen.load(Ordering::Relaxed)));

        let make = |name: &str, offset: i64| DownloadTask {
            id: Uuid::new_v4().simple().to_string(),
            url: "http://127.0.0.1:9/never".into(),
            mirrors: Vec::new(),
            filename: name.into(),
            host: "127.0.0.1".into(),
            destination: dir.join(name),
            file_exists: false,
            total_bytes: Some(60 * 1024 * 1024),
            downloaded_bytes: 0,
            speed_bps: 0,
            resumable: true,
            protocol: None,
            status: DownloadStatus::Queued,
            kind: DownloadKind::Http,
            segments: Vec::new(),
            headers: HashMap::new(),
            format_id: None,
            output_name: None,
            matched_rule_id: None,
            pipeline_note: None,
            peers: None,
            sha256: None,
            expected_sha256: None,
            error: None,
            created_at: Utc::now() + chrono::Duration::milliseconds(offset),
            updated_at: Utc::now(),
            proxy: None,
        };
        let first = make("first.bin", 0);
        let second = make("second.bin", 10);
        {
            let mut guard = engine.tasks.write().await;
            guard.insert(first.id.clone(), first.clone());
            guard.insert(second.id.clone(), second.clone());
        }
        engine.store.upsert(&first).unwrap();
        engine.store.upsert(&second).unwrap();

        engine.dispatch_queued().await;
        let status_of = |engine: &DownloadEngine, id: String| {
            let (e, id) = (engine.clone(), id);
            async move { e.tasks.read().await.get(&id).map(|t| (t.status, t.error.clone())) }
        };
        let (a, _) = status_of(&engine, first.id.clone()).await.unwrap();
        assert_eq!(a, DownloadStatus::Active, "the first task fits and starts");
        let (b, err) = status_of(&engine, second.id.clone()).await.unwrap();
        assert_eq!(b, DownloadStatus::Queued, "the second must wait, not start and die");
        let err = err.expect("a held task says why");
        assert!(err.starts_with("Waiting for space:"), "{err}");

        // Room arrives (the first task is gone, or the user deleted something):
        // the next plan lets it through and clears the note.
        free.store(200 * 1024 * 1024, Ordering::Relaxed);
        {
            let mut guard = engine.tasks.write().await;
            guard.remove(&first.id);
        }
        engine.dispatch_queued().await;
        let (b, err) = status_of(&engine, second.id.clone()).await.unwrap();
        assert_eq!(b, DownloadStatus::Active, "held task starts once there is room");
        assert!(err.is_none(), "the waiting note clears when it starts");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn test_held_queue_starts_nothing_until_released() {
        let dir = std::env::temp_dir().join(format!("kestrem-hold-{}", Uuid::new_v4().simple()));
        let engine = DownloadEngine::new(None, Some(dir.clone())).expect("engine init");
        engine.set_queue_held(true).await.unwrap();

        // A stream task is queued without touching the network, so the only thing
        // that can move it out of Queued is the scheduler.
        let task = engine
            .add_download(AddDownloadRequest {
                url: "https://video.example.com/watch?v=held".into(),
                mirrors: Vec::new(),
                destination_dir: Some(dir.clone()),
                filename: None,
                segments: None,
                expected_sha256: None,
                headers: HashMap::new(),
                format_id: None,
                proxy: None,
                stream: true,
            })
            .await
            .expect("queued");
        engine.dispatch_queued().await;
        tokio::time::sleep(Duration::from_millis(150)).await;
        let status = |e: &DownloadEngine, id: &str| {
            let (e, id) = (e.clone(), id.to_string());
            async move { e.tasks.read().await.get(&id).map(|t| t.status) }
        };
        assert_eq!(
            status(&engine, &task.id).await,
            Some(DownloadStatus::Queued)
        );
        assert!(engine.snapshot().await.queue_held);

        engine.set_queue_held(false).await.unwrap();
        assert_ne!(
            status(&engine, &task.id).await,
            Some(DownloadStatus::Queued),
            "releasing the queue starts what was waiting"
        );

        let _ = engine.remove(&task.id).await;
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn test_failed_save_is_reported_but_still_applied() {
        let dir = std::env::temp_dir().join(format!("kestrem-ro-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let db = dir.join("kestremdm.sqlite");
        let engine = DownloadEngine::with_saved_settings(db, Some(dir.clone())).unwrap();
        // A directory where the file should be makes every write fail, on any OS.
        std::fs::create_dir_all(dir.join("settings.json")).unwrap();

        let err = engine.set_speed_limit_bps(Some(1 << 20)).await.unwrap_err();
        assert!(err.contains("reset when KestremDM restarts"), "{err}");
        assert_eq!(engine.snapshot().await.speed_limit_bps, Some(1 << 20));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn test_user_speed_limit_survives_call_mode() {
        let engine = DownloadEngine::new(None, None).expect("engine init");
        let mb = 1024 * 1024;

        // A user cap looser than Call Mode: Call Mode tightens it, then hands it back
        engine.set_speed_limit_bps(Some(50 * mb)).await.unwrap();
        assert_eq!(engine.snapshot().await.speed_limit_bps, Some(50 * mb));
        engine.set_call_mode(true);
        let snap = engine.snapshot().await;
        assert_eq!(snap.speed_limit_bps, Some(CALL_MODE_CAP_BPS));
        assert_eq!(snap.user_speed_limit_bps, Some(50 * mb));
        engine.set_call_mode(false);
        assert_eq!(engine.snapshot().await.speed_limit_bps, Some(50 * mb));

        // A user cap stricter than Call Mode always wins
        engine.set_speed_limit_bps(Some(2 * mb)).await.unwrap();
        engine.set_call_mode(true);
        assert_eq!(engine.snapshot().await.speed_limit_bps, Some(2 * mb));
        engine.set_call_mode(false);

        // Clearing the cap means unlimited
        engine.set_speed_limit_bps(None).await.unwrap();
        let snap = engine.snapshot().await;
        assert_eq!(snap.speed_limit_bps, None);
        assert_eq!(snap.user_speed_limit_bps, None);
    }

    #[tokio::test]
    async fn test_bridge_status_reflects_real_bind() {
        // Occupy a port first, so the bridge must report failure instead of pretending
        let squatter = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let busy = squatter.local_addr().unwrap().port();

        let engine = DownloadEngine::new(None, None).expect("engine init");
        assert!(!engine.snapshot().await.bridge_listening);
        bridge::spawn_extension_bridge(engine.clone(), busy, "t".into());
        let mut snap = engine.snapshot().await;
        for _ in 0..50 {
            if snap.bridge_error.is_some() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            snap = engine.snapshot().await;
        }
        assert!(!snap.bridge_listening);
        assert!(snap.bridge_error.unwrap().contains("already in use"));

        // A free port: listening becomes true
        let free = {
            let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            l.local_addr().unwrap().port()
        };
        let engine = DownloadEngine::new(None, None).expect("engine init");
        bridge::spawn_extension_bridge(engine.clone(), free, "t".into());
        for _ in 0..50 {
            if engine.snapshot().await.bridge_listening {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        let snap = engine.snapshot().await;
        assert!(snap.bridge_listening);
        assert_eq!(snap.bridge_error, None);
    }

    // ---- resume verification -------------------------------------------------

    fn task_fixture(path: &Path) -> DownloadTask {
        DownloadTask {
            id: "t".into(),
            url: "http://127.0.0.1/x.bin".into(),
            mirrors: Vec::new(),
            filename: "x.bin".into(),
            host: "127.0.0.1".into(),
            destination: path.to_path_buf(),
            file_exists: false,
            total_bytes: None,
            downloaded_bytes: 0,
            speed_bps: 0,
            resumable: true,
            segments: Vec::new(),
            status: DownloadStatus::Paused,
            error: None,
            kind: DownloadKind::Http,
            peers: None,
            sha256: None,
            expected_sha256: None,
            headers: Default::default(),
            protocol: None,
            created_at: chrono::Utc::now(),
            updated_at: chrono::Utc::now(),
            format_id: None,
            matched_rule_id: None,
            output_name: None,
            pipeline_note: None,
            proxy: None,
        }
    }

    fn task_with_segments(path: &Path, bytes: &[u8], seg_len: usize) -> DownloadTask {
        let mut segments = Vec::new();
        let mut start = 0usize;
        let mut index = 0;
        while start < bytes.len() {
            let end = (start + seg_len).min(bytes.len());
            let hash = {
                use sha2::{Digest, Sha256};
                let mut h = Sha256::new();
                h.update(&bytes[start..end]);
                hex::encode(h.finalize())
            };
            segments.push(crate::models::SegmentState {
                index,
                start_byte: start as u64,
                end_byte: end as u64 - 1,
                downloaded_bytes: (end - start) as u64,
                completed: true,
                hash: Some(hash),
                hash_bytes: (end - start) as u64,
                ..Default::default()
            });
            start = end;
            index += 1;
        }
        let mut task = task_fixture(path);
        task.total_bytes = Some(bytes.len() as u64);
        task.segments = segments;
        task
    }

    #[tokio::test]
    async fn resume_keeps_segments_that_still_match_the_disk() {
        let dir = std::env::temp_dir().join(format!("kdm-verify-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("file.bin");
        let bytes: Vec<u8> = (0..4096u32).map(|i| (i % 251) as u8).collect();
        std::fs::write(&path, &bytes).unwrap();

        let mut task = task_with_segments(&path, &bytes, 1024);
        verify_resumed_segments(&mut task).await;

        assert!(task.segments.iter().all(|s| s.completed && s.downloaded_bytes > 0));
        assert!(task.segments.iter().all(|s| s.last_error.is_none()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn resume_refetches_only_the_segment_that_disagrees() {
        let dir = std::env::temp_dir().join(format!("kdm-verify-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("file.bin");
        let bytes: Vec<u8> = (0..4096u32).map(|i| (i % 251) as u8).collect();
        std::fs::write(&path, &bytes).unwrap();

        let mut task = task_with_segments(&path, &bytes, 1024);
        // Corrupt one byte inside the second segment.
        let mut on_disk = bytes.clone();
        on_disk[1500] ^= 0xFF;
        std::fs::write(&path, &on_disk).unwrap();

        verify_resumed_segments(&mut task).await;

        let reset: Vec<usize> = task
            .segments
            .iter()
            .filter(|s| s.downloaded_bytes == 0 && !s.completed)
            .map(|s| s.index)
            .collect();
        assert_eq!(reset, vec![1], "only the damaged segment must be dropped");
        assert_eq!(task.segments[1].hash, None);
        assert!(task.segments[1]
            .last_error
            .as_deref()
            .unwrap()
            .contains("hash"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn resume_ignores_segments_without_a_recorded_hash() {
        // Rows written before per-segment hashing existed must not be treated as
        // corrupt: there is nothing to compare them against.
        let dir = std::env::temp_dir().join(format!("kdm-verify-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("file.bin");
        let bytes = vec![7u8; 2048];
        std::fs::write(&path, &bytes).unwrap();

        let mut task = task_with_segments(&path, &bytes, 1024);
        for seg in &mut task.segments {
            seg.hash = None;
            seg.hash_bytes = 0;
        }
        verify_resumed_segments(&mut task).await;
        assert!(task.segments.iter().all(|s| s.downloaded_bytes > 0 && s.completed));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[derive(Clone, Copy, PartialEq)]
    enum Server {
        /// No ranges; the first answer is cut in half.
        NoRanges,
        /// Honours the first range, cuts it in half, then sends the whole file
        /// whatever is asked.
        ForgetsRanges,
        /// Answers every range except the one that ends the file.
        LosesTheEnd,
    }

    async fn odd_server(body: Arc<Vec<u8>>, kind: Server) -> String {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/f.bin", listener.local_addr().unwrap());
        let gets = Arc::new(AtomicU64::new(0));
        tokio::spawn(async move {
            loop {
                let (mut sock, _) = listener.accept().await.unwrap();
                let (body, gets) = (body.clone(), gets.clone());
                tokio::spawn(async move {
                    let mut req = Vec::new();
                    while !req.ends_with(b"\r\n\r\n") {
                        let mut byte = [0u8; 1];
                        if sock.read(&mut byte).await.unwrap_or(0) == 0 {
                            return;
                        }
                        req.push(byte[0]);
                    }
                    let req = String::from_utf8_lossy(&req).to_string();
                    let accept = if kind != Server::NoRanges { "Accept-Ranges: bytes\r\n" } else { "" };
                    let end = "Connection: close\r\n\r\n";
                    if !req.contains(" /f.bin ") {
                        let _ = sock
                            .write_all(format!("HTTP/1.1 404 No\r\nContent-Length: 0\r\n{end}").as_bytes())
                            .await;
                        return;
                    }
                    let len = body.len();
                    if kind == Server::LosesTheEnd && !req.starts_with("HEAD") {
                        let range = req
                            .lines()
                            .find_map(|l| l.to_lowercase().strip_prefix("range: bytes=").map(str::to_string))
                            .expect("a ranged request");
                        let (from, to) = range.split_once('-').unwrap();
                        let (from, to): (usize, usize) = (from.parse().unwrap(), to.parse().unwrap());
                        let head = if to == len - 1 {
                            format!("HTTP/1.1 500 No\r\nContent-Length: 0\r\n{end}")
                        } else {
                            format!(
                                "HTTP/1.1 206 Partial\r\nContent-Range: bytes {from}-{to}/{len}\r\nContent-Length: {}\r\n{end}",
                                to - from + 1
                            )
                        };
                        let _ = sock.write_all(head.as_bytes()).await;
                        if to != len - 1 {
                            let _ = sock.write_all(&body[from..=to]).await;
                        }
                        return;
                    }
                    let first = !req.starts_with("HEAD") && gets.fetch_add(1, Ordering::SeqCst) == 0;
                    let head = if first && kind == Server::ForgetsRanges {
                        format!(
                            "HTTP/1.1 206 Partial\r\nContent-Range: bytes 0-{}/{len}\r\nContent-Length: {len}\r\n{end}",
                            len - 1
                        )
                    } else {
                        format!("HTTP/1.1 200 OK\r\n{accept}Content-Length: {len}\r\n{end}")
                    };
                    let _ = sock.write_all(head.as_bytes()).await;
                    if !req.starts_with("HEAD") {
                        let _ = sock.write_all(&body[..if first { len / 2 } else { len }]).await;
                    }
                });
            }
        });
        url
    }

    async fn download_from(kind: Server, segments: usize) -> (DownloadEngine, DownloadTask, Arc<Vec<u8>>) {
        let body: Arc<Vec<u8>> =
            Arc::new((0..4u32 << 20).map(|i| (i.wrapping_mul(2_654_435_761) >> 24) as u8).collect());
        let url = odd_server(body.clone(), kind).await;
        let dir = std::env::temp_dir().join(format!("kestrem-cut-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let engine = DownloadEngine::new(None, Some(dir.clone())).expect("engine");
        let task = engine
            .add_download(AddDownloadRequest {
                url,
                mirrors: Vec::new(),
                destination_dir: Some(dir.clone()),
                filename: None,
                segments: Some(segments),
                expected_sha256: None,
                headers: HashMap::new(),
                format_id: None,
                proxy: Some("direct".into()),
                stream: false,
            })
            .await
            .expect("added");
        let done = tokio::time::timeout(Duration::from_secs(20), async {
            loop {
                let t = engine.tasks.read().await[&task.id].clone();
                if matches!(t.status, DownloadStatus::Completed | DownloadStatus::Failed) {
                    return t;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("must end, one way or the other");
        (engine, done, body)
    }

    async fn assert_intact(kind: Server) {
        let (engine, done, body) = download_from(kind, 1).await;
        assert_eq!(done.status, DownloadStatus::Completed, "{:?}", done.error);
        let on_disk = std::fs::read(&done.destination).unwrap();
        assert!(on_disk == *body, "the file on disk is not the file the server has");
        // The checksum may arrive after the file is ready, and is that of the file.
        use sha2::{Digest, Sha256};
        assert_eq!(
            engine.final_checksum(&done.id).await,
            Some(hex::encode(Sha256::digest(&*body)))
        );
        let _ = std::fs::remove_dir_all(done.destination.parent().unwrap());
    }

    #[tokio::test]
    async fn a_drop_without_range_support_starts_the_file_over() {
        // The retry gets the file from byte zero. It used to be written after the half
        // already on disk: right length, wrong contents, reported as Completed.
        assert_intact(Server::NoRanges).await;
    }

    #[tokio::test]
    async fn a_server_that_stops_honouring_ranges_does_not_corrupt_the_file() {
        assert_intact(Server::ForgetsRanges).await;
    }

    #[tokio::test]
    async fn a_segment_that_fails_for_good_ends_the_download() {
        // Idle workers wait to help the ones still connecting. A segment whose worker
        // gave up looks just like that, and must not be waited for.
        let (_, done, _) = download_from(Server::LosesTheEnd, 4).await;
        assert_eq!(done.status, DownloadStatus::Failed);
        assert!(done.error.unwrap_or_default().contains("500"));
        let _ = std::fs::remove_dir_all(done.destination.parent().unwrap());
    }
}
