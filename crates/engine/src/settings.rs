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
}

impl SavedSettings {
    /// A hand-edited or older file must not be able to stall the queue: zero
    /// concurrent downloads would mean nothing ever starts.
    pub fn sanitized(mut self) -> Self {
        self.speed_limit_bps = self.speed_limit_bps.filter(|v| *v > 0);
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
