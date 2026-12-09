use std::process::Command;

const CALL_PROCESS_PATTERNS: &[&str] = &[
    "zoom.us",
    "CptHost",
    "FaceTime",
    "Discord",
    "Microsoft Teams",
    "Webex",
];

/// Lightweight check for active voice/video call apps on the host OS.
/// Returns the name of the first detected call app, if any.
pub fn detect_active_call_app() -> Option<String> {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    {
        for pat in CALL_PROCESS_PATTERNS {
            if let Ok(out) = Command::new("pgrep").args(["-if", pat]).output() {
                if out.status.success() && !out.stdout.is_empty() {
                    return Some((*pat).to_string());
                }
            }
        }
        None
    }

    #[cfg(target_os = "windows")]
    {
        if let Ok(out) = Command::new("tasklist").output() {
            let text = String::from_utf8_lossy(&out.stdout).to_lowercase();
            for pat in ["zoom.exe", "discord.exe", "ms-teams.exe", "teams.exe"] {
                if text.contains(pat) {
                    return Some(pat.to_string());
                }
            }
        }
        None
    }
}
