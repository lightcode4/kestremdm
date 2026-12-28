//! "Why is this slow?" — turns the per-connection measurements the segment workers record into
//! a plain verdict: what is limiting this download right now, and what (if anything) would help.
//!
//! Every rule here works from data the engine actually measured. When nothing stands out, the
//! verdict says so instead of guessing.

use crate::models::{DownloadKind, DownloadStatus, DownloadTask, SegmentState};
use serde::{Deserialize, Serialize};

/// What is holding the download back, most decisive first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Bottleneck {
    /// Waiting on the user's bandwidth cap.
    SpeedCap,
    /// Waiting on Call Mode's temporary cap.
    CallMode,
    /// Writing to disk takes a large share of each connection's time.
    Disk,
    /// The server answers with errors (429/503/resets) and connections keep retrying.
    ServerPushback,
    /// The server does not support byte ranges, so only one connection is possible.
    SingleConnection,
    /// Every connection runs at about the same speed: the server caps each one.
    PerConnectionCap,
    /// The server takes a long time to start sending.
    SlowServer,
    /// Nothing on this machine or server side stands out: likely the network itself.
    Network,
    /// Too early or too little data to say.
    Measuring,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Diagnosis {
    pub bottleneck: Bottleneck,
    /// One sentence: the cause, and the fix when there is one.
    pub headline: String,
    /// Short measured facts, e.g. "16 connections", "disk is not the bottleneck (3%)".
    pub facts: Vec<String>,
    /// Connections currently receiving data.
    pub active_connections: usize,
    /// Connections that spent most of the last window waiting on a speed cap.
    pub throttled_connections: usize,
    pub median_ttfb_ms: Option<u32>,
    /// Share of measured time spent on network / disk / waiting for a cap, 0–100.
    pub network_pct: u8,
    pub disk_pct: u8,
    pub throttle_pct: u8,
}

/// Engine-wide facts that affect every download.
#[derive(Debug, Clone, Default)]
pub struct DiagnoseContext {
    /// The cap in force right now (user cap or Call Mode, whichever is stricter).
    pub speed_limit_bps: Option<u64>,
    pub call_mode: bool,
    pub active_downloads: usize,
}

const MIN_ACTIVE_FOR_CAP_DETECTION: usize = 3;
/// Coefficient of variation below which connection speeds count as "the same".
const SAME_SPEED_CV: f64 = 0.2;
const SLOW_TTFB_MS: u32 = 1_000;
const DISK_BOUND_SHARE: f64 = 0.30;
const THROTTLE_BOUND_SHARE: f64 = 0.40;
const PUSHBACK_RETRIES: u32 = 3;
/// Most connections the engine will plan for a download (see the add dialog).
const MAX_CONNECTIONS: usize = 32;

pub fn diagnose(task: &DownloadTask, ctx: &DiagnoseContext) -> Option<Diagnosis> {
    if task.status != DownloadStatus::Active || task.kind != DownloadKind::Http {
        return None;
    }

    let open: Vec<&SegmentState> = task.segments.iter().filter(|s| !s.completed).collect();
    let receiving: Vec<&SegmentState> = open.iter().copied().filter(|s| s.speed_bps > 0).collect();

    let (net_ms, disk_ms, throttle_ms) = open.iter().fold((0u64, 0u64, 0u64), |acc, s| {
        (
            acc.0 + s.net_ms as u64,
            acc.1 + s.disk_ms as u64,
            acc.2 + s.throttle_ms as u64,
        )
    });
    let measured = net_ms + disk_ms + throttle_ms;
    let pct = |part: u64| -> u8 {
        if measured == 0 {
            0
        } else {
            ((part as f64 / measured as f64) * 100.0).round().min(100.0) as u8
        }
    };
    let (network_pct, disk_pct, throttle_pct) = (pct(net_ms), pct(disk_ms), pct(throttle_ms));

    let throttled_connections = open
        .iter()
        .filter(|s| {
            let total = s.net_ms + s.disk_ms + s.throttle_ms;
            total > 0 && s.throttle_ms * 2 > total
        })
        .count();

    let median_ttfb_ms = median(open.iter().filter_map(|s| s.ttfb_ms).collect());
    let retries: u32 = task.segments.iter().map(|s| s.retries).sum();
    let last_error = task
        .segments
        .iter()
        .filter_map(|s| s.last_error.as_deref())
        .last()
        .map(str::to_string);

    let speeds: Vec<f64> = receiving.iter().map(|s| s.speed_bps as f64).collect();
    let per_conn_avg = mean(&speeds);
    let speeds_uniform = speeds.len() >= MIN_ACTIVE_FOR_CAP_DETECTION
        && per_conn_avg > 0.0
        && coefficient_of_variation(&speeds) < SAME_SPEED_CV;

    let share = |part: u64| if measured == 0 { 0.0 } else { part as f64 / measured as f64 };
    let near_cap = ctx
        .speed_limit_bps
        .is_some_and(|cap| task.speed_bps.saturating_mul(10) >= cap.saturating_mul(8) / ctx.active_downloads.max(1) as u64);

    // Pick the single most decisive cause, in order of how certain the evidence is.
    let (bottleneck, headline) = if ctx.speed_limit_bps.is_some()
        && (share(throttle_ms) >= THROTTLE_BOUND_SHARE || near_cap)
    {
        let cap = fmt_speed(ctx.speed_limit_bps.unwrap_or(0));
        let shared = if ctx.active_downloads > 1 {
            format!(", shared by {} downloads", ctx.active_downloads)
        } else {
            String::new()
        };
        if ctx.call_mode {
            (
                Bottleneck::CallMode,
                format!("Held to {cap} by Call Mode{shared}. Full speed returns when the call ends."),
            )
        } else {
            (
                Bottleneck::SpeedCap,
                format!("Held to {cap} by your speed cap{shared}. Raise or remove it in Settings for more."),
            )
        }
    } else if share(disk_ms) >= DISK_BOUND_SHARE {
        (
            Bottleneck::Disk,
            format!(
                "The disk is the bottleneck: {disk_pct}% of the time goes to writing. A faster or less busy drive would help."
            ),
        )
    } else if retries >= PUSHBACK_RETRIES && open.len() > 1 {
        let why = last_error
            .as_deref()
            .map(|e| format!(" (last: {e})"))
            .unwrap_or_default();
        (
            Bottleneck::ServerPushback,
            format!(
                "The server is pushing back: {retries} retries{why}. Fewer connections may be faster on this server."
            ),
        )
    } else if !task.resumable || task.segments.len() <= 1 {
        (
            Bottleneck::SingleConnection,
            "The server doesn't support byte ranges, so only one connection is possible. A mirror could help."
                .to_string(),
        )
    } else if speeds_uniform {
        let more = if task.segments.len() < MAX_CONNECTIONS {
            " More connections or a mirror would go faster."
        } else {
            " A mirror would go faster."
        };
        (
            Bottleneck::PerConnectionCap,
            format!(
                "The server caps each connection at about {}.{more}",
                fmt_speed(per_conn_avg as u64)
            ),
        )
    } else if median_ttfb_ms.is_some_and(|t| t >= SLOW_TTFB_MS) {
        (
            Bottleneck::SlowServer,
            format!(
                "The server is slow to respond: about {} ms before data starts.",
                median_ttfb_ms.unwrap_or(0)
            ),
        )
    } else if receiving.is_empty() || measured == 0 {
        (Bottleneck::Measuring, "Measuring…".to_string())
    } else {
        (
            Bottleneck::Network,
            "No server, disk or cap limit found. This is likely your connection's speed.".to_string(),
        )
    };

    let mut facts = Vec::new();
    if speeds_uniform && bottleneck != Bottleneck::PerConnectionCap {
        facts.push(format!("about {} per connection", fmt_speed(per_conn_avg as u64)));
    }
    facts.push(plural(receiving.len(), "connection", "connections"));
    if throttled_connections > 0 {
        facts.push(format!("{throttled_connections} throttled"));
    }
    if let Some(t) = median_ttfb_ms {
        facts.push(format!("first byte after {t} ms"));
    }
    if retries > 0 && bottleneck != Bottleneck::ServerPushback {
        facts.push(plural(retries as usize, "retry", "retries"));
    }
    if measured > 0 && bottleneck != Bottleneck::Disk {
        facts.push(format!("disk is not the bottleneck ({disk_pct}%)"));
    }

    Some(Diagnosis {
        bottleneck,
        headline,
        facts,
        active_connections: receiving.len(),
        throttled_connections,
        median_ttfb_ms,
        network_pct,
        disk_pct,
        throttle_pct,
    })
}

fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

fn mean(v: &[f64]) -> f64 {
    if v.is_empty() {
        0.0
    } else {
        v.iter().sum::<f64>() / v.len() as f64
    }
}

fn coefficient_of_variation(v: &[f64]) -> f64 {
    let m = mean(v);
    if m == 0.0 {
        return f64::INFINITY;
    }
    let var = v.iter().map(|x| (x - m).powi(2)).sum::<f64>() / v.len() as f64;
    var.sqrt() / m
}

fn median(mut v: Vec<u32>) -> Option<u32> {
    if v.is_empty() {
        return None;
    }
    v.sort_unstable();
    Some(v[v.len() / 2])
}

fn fmt_speed(bps: u64) -> String {
    let b = bps as f64;
    if b >= 1024.0 * 1024.0 {
        format!("{:.1} MB/s", b / (1024.0 * 1024.0))
    } else if b >= 1024.0 {
        format!("{:.0} KB/s", b / 1024.0)
    } else {
        format!("{bps} B/s")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;
    use std::path::PathBuf;

    const MB: u64 = 1024 * 1024;

    fn seg(i: usize, speed: u64, net: u32, disk: u32, throttle: u32) -> SegmentState {
        SegmentState {
            index: i,
            start_byte: i as u64 * 100 * MB,
            end_byte: (i as u64 + 1) * 100 * MB - 1,
            downloaded_bytes: 10 * MB,
            speed_bps: speed,
            completed: false,
            retries: 0,
            stolen: false,
            ttfb_ms: Some(120),
            last_error: None,
            hash: None,
            hash_bytes: 0,
            net_ms: net,
            disk_ms: disk,
            throttle_ms: throttle,
            slow_ms: 0,
            claimed_bytes: 0,
        }
    }

    fn task(segments: Vec<SegmentState>) -> DownloadTask {
        let speed = segments.iter().map(|s| s.speed_bps).sum();
        DownloadTask {
            id: "t".into(),
            url: "https://example.com/f.iso".into(),
            mirrors: vec![],
            filename: "f.iso".into(),
            host: "example.com".into(),
            destination: PathBuf::from("/tmp/f.iso"),
            file_exists: false,
            total_bytes: Some(1600 * MB),
            downloaded_bytes: 0,
            speed_bps: speed,
            resumable: true,
            protocol: Some("http/1.1".into()),
            status: DownloadStatus::Active,
            kind: DownloadKind::Http,
            segments,
            format_id: None,
            output_name: None,
            matched_rule_id: None,
            pipeline_note: None,
            peers: None,
            sha256: None,
            expected_sha256: None,
            error: None,
            headers: Default::default(),
            created_at: Utc::now(),
            updated_at: Utc::now(),
            proxy: None,
        }
    }

    fn one() -> DiagnoseContext {
        DiagnoseContext { active_downloads: 1, ..Default::default() }
    }

    #[test]
    fn uniform_speeds_mean_the_server_caps_each_connection() {
        let segs = (0..8).map(|i| seg(i, 1_400 * 1024 + i as u64 * 10_000, 240, 5, 0)).collect();
        let d = diagnose(&task(segs), &one()).unwrap();
        assert_eq!(d.bottleneck, Bottleneck::PerConnectionCap);
        assert!(d.headline.contains("1.4 MB/s"), "{}", d.headline);
        assert!(d.headline.contains("More connections"), "{}", d.headline);
        assert!(d.facts.iter().any(|f| f == "8 connections"));
        assert!(d.facts.iter().any(|f| f.starts_with("disk is not the bottleneck")));
    }

    #[test]
    fn speed_cap_wins_when_connections_wait_on_it() {
        let segs = (0..4).map(|i| seg(i, MB, 50, 2, 200)).collect();
        let ctx = DiagnoseContext { speed_limit_bps: Some(4 * MB), active_downloads: 1, call_mode: false };
        let d = diagnose(&task(segs), &ctx).unwrap();
        assert_eq!(d.bottleneck, Bottleneck::SpeedCap);
        assert!(d.headline.contains("4.0 MB/s"), "{}", d.headline);
        assert_eq!(d.throttled_connections, 4);
        assert!(d.facts.contains(&"4 throttled".to_string()));
    }

    #[test]
    fn call_mode_is_named_instead_of_the_user_cap() {
        let segs = (0..4).map(|i| seg(i, MB, 50, 2, 200)).collect();
        let ctx = DiagnoseContext { speed_limit_bps: Some(4 * MB), active_downloads: 2, call_mode: true };
        let d = diagnose(&task(segs), &ctx).unwrap();
        assert_eq!(d.bottleneck, Bottleneck::CallMode);
        assert!(d.headline.contains("shared by 2 downloads"), "{}", d.headline);
    }

    #[test]
    fn a_cap_far_above_current_speed_is_not_blamed() {
        let segs = vec![seg(0, 900_000, 250, 2, 0), seg(1, 300_000, 250, 2, 0), seg(2, 2_000_000, 250, 2, 0)];
        let ctx = DiagnoseContext { speed_limit_bps: Some(500 * MB), active_downloads: 1, call_mode: false };
        let d = diagnose(&task(segs), &ctx).unwrap();
        assert_eq!(d.bottleneck, Bottleneck::Network);
    }

    #[test]
    fn slow_disk_is_detected() {
        let segs = (0..4).map(|i| seg(i, (i as u64 + 1) * 500_000, 120, 130, 0)).collect();
        let d = diagnose(&task(segs), &one()).unwrap();
        assert_eq!(d.bottleneck, Bottleneck::Disk);
        assert!(d.disk_pct >= 50);
    }

    #[test]
    fn retries_with_errors_mean_pushback() {
        let mut segs: Vec<_> = (0..4).map(|i| seg(i, (i as u64 + 1) * 400_000, 250, 2, 0)).collect();
        segs[1].retries = 2;
        segs[2].retries = 2;
        segs[2].last_error = Some("HTTP 503".into());
        let d = diagnose(&task(segs), &one()).unwrap();
        assert_eq!(d.bottleneck, Bottleneck::ServerPushback);
        assert!(d.headline.contains("4 retries (last: HTTP 503)"), "{}", d.headline);
    }

    #[test]
    fn no_range_support_means_single_connection() {
        let mut t = task(vec![seg(0, 2 * MB, 250, 2, 0)]);
        t.resumable = false;
        let d = diagnose(&t, &one()).unwrap();
        assert_eq!(d.bottleneck, Bottleneck::SingleConnection);
    }

    #[test]
    fn slow_first_byte_is_reported() {
        let mut segs: Vec<_> = (0..3).map(|i| seg(i, (i as u64 + 1) * 700_000, 250, 2, 0)).collect();
        for s in &mut segs {
            s.ttfb_ms = Some(2_400);
        }
        let d = diagnose(&task(segs), &one()).unwrap();
        assert_eq!(d.bottleneck, Bottleneck::SlowServer);
        assert!(d.headline.contains("2400 ms"), "{}", d.headline);
    }

    #[test]
    fn varied_speeds_with_no_limits_point_at_the_network() {
        let segs = vec![seg(0, 3 * MB, 250, 4, 0), seg(1, 500_000, 250, 4, 0), seg(2, MB, 250, 4, 0)];
        let d = diagnose(&task(segs), &one()).unwrap();
        assert_eq!(d.bottleneck, Bottleneck::Network);
    }

    #[test]
    fn nothing_measured_yet_says_measuring() {
        let segs = (0..4).map(|i| seg(i, 0, 0, 0, 0)).collect();
        let d = diagnose(&task(segs), &one()).unwrap();
        assert_eq!(d.bottleneck, Bottleneck::Measuring);
    }

    #[test]
    fn only_active_http_downloads_are_diagnosed() {
        let mut t = task(vec![seg(0, MB, 250, 2, 0)]);
        t.status = DownloadStatus::Paused;
        assert!(diagnose(&t, &one()).is_none());
        t.status = DownloadStatus::Active;
        t.kind = DownloadKind::Stream;
        assert!(diagnose(&t, &one()).is_none());
    }
}
