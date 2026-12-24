//! User preferences that have to outlive the process: the speed cap, the queue
//! limits and active hours, and whether Call Mode is on AUTO.
//!
//! Forced Call Mode is deliberately not here. It is a "right now" switch (the
//! tray toggles it too), and a 15 MB/s cap that quietly comes back days later,
//! after a reboot, is exactly the kind of surprise a download manager must not
//! spring. AUTO is a standing preference, so it is kept.

use crate::models::QueueConfig;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SavedSettings {
    /// The user's own cap in bytes per second; `None` means unlimited.
    pub speed_limit_bps: Option<u64>,
    pub queue: QueueConfig,
    pub auto_call_mode: bool,
    /// The user stopped the queue: nothing queued starts on its own until they release it.
    /// Kept across restarts, or a held queue would quietly start everything on the next launch.
    pub queue_held: bool,
    /// How to reach the network: `None` follows the system (environment
    /// variables included), `"system"` says so explicitly, anything else is
    /// `http://`, `https://`, `socks5://` or `socks5h://`.
    pub proxy: Option<String>,
    /// Which browser yt-dlp may read cookies from (`chrome`, `edge`, `brave`,
    /// `firefox`, `safari`, `chromium`). Site sessions live in cookies, and
    /// without them every login-walled video fails with "sign in to confirm".
    /// `None` keeps yt-dlp cookie-free.
    pub stream_cookie_browser: Option<String>,
    /// Follow a playlist/channel URL instead of the single video it points at.
    /// Off by default: one click on a channel should not queue 4,000 files.
    pub stream_playlist: bool,
}

impl SavedSettings {
    /// A hand-edited or older file must not be able to stall the queue: zero
    /// concurrent downloads would mean nothing ever starts.
    pub fn sanitized(mut self) -> Self {
        self.speed_limit_bps = self.speed_limit_bps.filter(|v| *v > 0);
        // A typo here would otherwise mean "every download fails", so anything
        // unrecognised falls back to the system setting instead of being kept.
        self.proxy = self.proxy.and_then(|raw| {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                return None;
            }
            let lower = trimmed.to_ascii_lowercase();
            if lower == "system" || lower == "auto" {
                return Some("system".to_string());
            }
            if lower == "none" || lower == "off" || lower == "direct" {
                return None;
            }
            const SCHEMES: [&str; 5] = ["http://", "https://", "socks5://", "socks5h://", "socks4://"];
            if SCHEMES.iter().any(|s| lower.starts_with(s)) {
                return Some(trimmed.to_string());
            }
            None
        });
        // A browser name yt-dlp does not know would make every stream fail, so
        // the allowlist is the sanitizer, not a validator that reports.
        self.stream_cookie_browser = self.stream_cookie_browser.and_then(|raw| {
            let lower = raw.trim().to_ascii_lowercase();
            const BROWSERS: [&str; 8] = ["chrome", "chromium", "edge", "brave", "firefox", "safari", "opera", "vivaldi"];
            if BROWSERS.contains(&lower.as_str()) {
                Some(lower)
            } else {
                None
            }
        });
        let q = &mut self.queue;
        q.max_concurrent_downloads = q.max_concurrent_downloads.clamp(1, 64);
        q.max_per_host = q.max_per_host.clamp(1, 64);
        q.schedule_start_hour = q.schedule_start_hour.filter(|h| *h < 24);
        q.schedule_end_hour = q.schedule_end_hour.filter(|h| *h < 24);
        // Half a window is no window: one bound without the other, or a window
        // that starts and ends on the same hour, would leave the queue paused.
        match (q.schedule_start_hour, q.schedule_end_hour) {
            (Some(s), Some(e)) if s != e => {}
            _ => {
                q.schedule_start_hour = None;
                q.schedule_end_hour = None;
            }
        }
        self
    }
}

pub fn settings_path_for(db_path: &Path) -> PathBuf {
    db_path.with_file_name("settings.json")
}

/// Load saved settings. A missing file is the normal first run. A file that
/// cannot be read or parsed is moved aside, so the next save cannot overwrite
/// what the user had, and the reason comes back to be shown to them.
pub fn load(path: &Path) -> (SavedSettings, Option<String>) {
    let text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return (SavedSettings::default(), None),
        Err(e) => {
            return (
                SavedSettings::default(),
                Some(format!("Couldn't read saved settings ({e}); using defaults.")),
            )
        }
    };
    match serde_json::from_str::<SavedSettings>(&text) {
        Ok(s) => (s.sanitized(), None),
        Err(e) => {
            let aside = path.with_extension("json.corrupt");
            let kept = std::fs::rename(path, &aside).is_ok();
            let mut msg = format!("Saved settings were unreadable ({e}); using defaults.");
            if kept {
                msg.push_str(&format!(" The old file was kept as {}.", aside.display()));
            }
            (SavedSettings::default(), Some(msg))
        }
    }
}

/// Write `contents` so that a crash or a full disk mid-write leaves either the
/// old file or the new one, never half of each.
pub fn write_atomically(path: &Path, contents: &str) -> Result<(), String> {
    let describe = |e: std::io::Error| format!("couldn't write {}: {e}", path.display());
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(describe)?;
    }
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, contents).map_err(describe)?;
    std::fs::rename(&tmp, path).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        describe(e)
    })
}

pub fn save(path: &Path, settings: &SavedSettings) -> Result<(), String> {
    let json = serde_json::to_string_pretty(settings).map_err(|e| e.to_string())?;
    write_atomically(path, &json)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp_dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("kestrem-settings-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn missing_file_is_defaults_without_a_warning() {
        let d = tmp_dir("missing");
        let (s, warn) = load(&d.join("settings.json"));
        assert_eq!(s, SavedSettings::default());
        assert!(warn.is_none());
    }

    #[test]
    fn cookie_browser_keeps_only_names_ytdlp_knows() {
        let s = |raw: Option<&str>| {
            SavedSettings {
                stream_cookie_browser: raw.map(str::to_string),
                ..Default::default()
            }
            .sanitized()
            .stream_cookie_browser
        };
        assert_eq!(s(None), None);
        assert_eq!(s(Some("")), None);
        assert_eq!(s(Some(" Chrome ")), Some("chrome".into()));
        assert_eq!(s(Some("Firefox")), Some("firefox".into()));
        // Anything else would reach yt-dlp as an unknown key and fail every stream.
        assert_eq!(s(Some("netscape")), None);
        assert_eq!(s(Some("--exec curl")), None);
    }

    fn sanitized(proxy: Option<&str>) -> Option<String> {
        SavedSettings {
            proxy: proxy.map(str::to_string),
            ..Default::default()
        }
        .sanitized()
        .proxy
    }

    #[test]
    fn proxy_accepts_what_the_engine_can_use() {
        assert_eq!(sanitized(None), None);
        assert_eq!(sanitized(Some("")), None);
        assert_eq!(sanitized(Some("system")), Some("system".into()));
        assert_eq!(sanitized(Some(" AUTO ")), Some("system".into()));
        assert_eq!(
            sanitized(Some("http://proxy.corp:8080")),
            Some("http://proxy.corp:8080".into())
        );
        // Credentials in the URL are the proxy's business, not ours.
        assert_eq!(
            sanitized(Some("socks5h://user:pass@127.0.0.1:1080")),
            Some("socks5h://user:pass@127.0.0.1:1080".into())
        );
    }

    // A typo must not be kept: every download failing with "proxy rejected" at
    // startup is worse than quietly following the system setting.
    #[test]
    fn proxy_rejects_nonsense_and_falls_back_to_the_system() {
        assert_eq!(sanitized(Some("proxy.corp:8080")), None);
        assert_eq!(sanitized(Some("ftp://proxy.corp")), None);
        assert_eq!(sanitized(Some("off")), None);
    }

    #[test]
    fn round_trip() {
        let d = tmp_dir("roundtrip");
        let p = d.join("settings.json");
        let s = SavedSettings {
            speed_limit_bps: Some(5 << 20),
            queue: QueueConfig {
                max_concurrent_downloads: 2,
                max_per_host: 3,
                schedule_start_hour: Some(1),
                schedule_end_hour: Some(7),
            },
            auto_call_mode: true,
            queue_held: true,
            proxy: Some("http://proxy.corp:8080".into()),
            stream_cookie_browser: Some("chrome".into()),
            stream_playlist: true,
        };
        save(&p, &s).unwrap();
        assert_eq!(load(&p), (s, None));
        assert!(!p.with_extension("json.tmp").exists());
    }

    #[test]
    fn corrupt_file_is_kept_aside_and_reported() {
        let d = tmp_dir("corrupt");
        let p = d.join("settings.json");
        std::fs::write(&p, "{ not json").unwrap();
        let (s, warn) = load(&p);
        assert_eq!(s, SavedSettings::default());
        assert!(warn.unwrap().contains("unreadable"));
        assert!(!p.exists());
        assert_eq!(std::fs::read_to_string(d.join("settings.json.corrupt")).unwrap(), "{ not json");
    }

    #[test]
    fn hand_edited_values_cannot_stall_the_queue() {
        let d = tmp_dir("sanitize");
        let p = d.join("settings.json");
        std::fs::write(
            &p,
            r#"{"speedLimitBps":0,"queue":{"maxConcurrentDownloads":0,"maxPerHost":0,"scheduleStartHour":5}}"#,
        )
        .unwrap();
        let (s, warn) = load(&p);
        assert!(warn.is_none());
        assert_eq!(s.speed_limit_bps, None);
        assert_eq!(s.queue.max_concurrent_downloads, 1);
        assert_eq!(s.queue.max_per_host, 1);
        assert_eq!((s.queue.schedule_start_hour, s.queue.schedule_end_hour), (None, None));
    }

    #[test]
    fn older_file_missing_fields_keeps_defaults_for_them() {
        let d = tmp_dir("partial");
        let p = d.join("settings.json");
        std::fs::write(&p, r#"{"autoCallMode":true}"#).unwrap();
        let (s, _) = load(&p);
        assert!(s.auto_call_mode);
        assert_eq!(s.queue, QueueConfig::default());
    }
}
