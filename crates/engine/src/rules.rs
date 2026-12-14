use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use tokio::process::Command;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RoutingRule {
    pub id: String,
    pub name: String,
    pub enabled: bool,
    pub domain_contains: Option<String>,
    pub extensions: Vec<String>,
    pub destination_dir: PathBuf,
    pub auto_extract: bool,
    pub trash_archive: bool,
    pub post_command: Option<String>,
}

pub fn default_rules(base_download_dir: &Path) -> Vec<RoutingRule> {
    vec![
        RoutingRule {
            id: "installers".into(),
            name: "Apps & Installers".into(),
            enabled: true,
            domain_contains: None,
            extensions: vec![
                "dmg".into(),
                "pkg".into(),
                "exe".into(),
                "msi".into(),
                "deb".into(),
                "appimage".into(),
            ],
            destination_dir: base_download_dir.join("Installers"),
            auto_extract: false,
            trash_archive: false,
            post_command: None,
        },
        RoutingRule {
            id: "archives".into(),
            name: "Archives (Auto-Extract)".into(),
            enabled: true,
            domain_contains: None,
            extensions: vec![
                "zip".into(),
                "tar".into(),
                "gz".into(),
                "tgz".into(),
                "xz".into(),
                "7z".into(),
            ],
            destination_dir: base_download_dir.join("Archives"),
            auto_extract: false,
            trash_archive: false,
            post_command: None,
        },
        RoutingRule {
            id: "videos".into(),
            name: "Videos & Streams".into(),
            enabled: true,
            domain_contains: None,
            extensions: vec!["mp4".into(), "mkv".into(), "webm".into(), "mov".into()],
            destination_dir: base_download_dir.join("Videos"),
            auto_extract: false,
            trash_archive: false,
            post_command: None,
        },
        RoutingRule {
            id: "documents".into(),
            name: "Documents & Papers".into(),
            enabled: true,
            domain_contains: None,
            extensions: vec!["pdf".into(), "epub".into(), "docx".into()],
            destination_dir: base_download_dir.join("Documents"),
            auto_extract: false,
            trash_archive: false,
            post_command: None,
        },
        RoutingRule {
            id: "isos".into(),
            name: "OS Images & ISOs".into(),
            enabled: true,
            domain_contains: None,
            extensions: vec!["iso".into(), "img".into()],
            destination_dir: base_download_dir.join("ISOs"),
            auto_extract: false,
            trash_archive: false,
            post_command: None,
        },
    ]
}

/// Match the first enabled routing rule by domain and/or file extension.
pub fn match_rule<'a>(
    url: &str,
    filename: &str,
    rules: &'a [RoutingRule],
) -> Option<&'a RoutingRule> {
    let lower_url = url.to_lowercase();
    let ext = Path::new(filename)
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_lowercase())
        .unwrap_or_default();

    for rule in rules {
        if !rule.enabled {
            continue;
        }
        let domain_ok = match &rule.domain_contains {
            Some(d) if !d.trim().is_empty() => lower_url.contains(&d.to_lowercase()),
            _ => true,
        };
        let ext_ok = if rule.extensions.is_empty() {
            true
        } else {
            rule.extensions.iter().any(|e| e.eq_ignore_ascii_case(&ext))
        };

        let has_criteria = rule
            .domain_contains
            .as_deref()
            .map(|s| !s.trim().is_empty())
            .unwrap_or(false)
            || !rule.extensions.is_empty();

        if has_criteria && domain_ok && ext_ok {
            return Some(rule);
        }
    }
    None
}

/// Run post-download actions (archive extraction, optional archive deletion, custom shell hook).
pub async fn run_post_pipeline(
    rule: &RoutingRule,
    file_path: &Path,
    url: &str,
    sha256: Option<&str>,
) -> Result<Option<String>, String> {
    let mut notes = Vec::new();

    if rule.auto_extract {
        if let Some(extract_note) = try_extract_archive(file_path, rule.trash_archive).await? {
            notes.push(extract_note);
        }
    }

    if let Some(cmd_str) = rule.post_command.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        #[cfg(target_os = "windows")]
        let mut cmd = {
            let mut c = Command::new("cmd");
            c.args(["/C", cmd_str]);
            c
        };
        #[cfg(not(target_os = "windows"))]
        let mut cmd = {
            let mut c = Command::new("/bin/sh");
            c.args(["-c", cmd_str]);
            c
        };

        // New names, with the pre-rename ones kept as aliases so existing hooks do not break.
        cmd.env("KESTREM_FILE", file_path);
        cmd.env("VORTEX_FILE", file_path);
        cmd.env("KESTREM_URL", url);
        cmd.env("VORTEX_URL", url);
        if let Some(h) = sha256 {
            cmd.env("KESTREM_SHA256", h);
            cmd.env("VORTEX_SHA256", h);
        }

        let status = cmd
            .status()
            .await
            .map_err(|e| format!("Post-hook failed to start: {e}"))?;
        if !status.success() {
            return Err(format!("Post-hook exited with status {status}"));
        }
        notes.push("Post-hook OK".into());
    }

    if notes.is_empty() {
        Ok(None)
    } else {
        Ok(Some(notes.join(" · ")))
    }
}

async fn try_extract_archive(file_path: &Path, trash_archive: bool) -> Result<Option<String>, String> {
    let fname = file_path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_lowercase();

    let stem = file_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("extracted");
    let target_dir = file_path
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join(stem);

    let extracted = if fname.ends_with(".zip") {
        let _ = std::fs::create_dir_all(&target_dir);
        let status = Command::new("unzip")
            .args(["-o", "-q"])
            .arg(file_path)
            .arg("-d")
            .arg(&target_dir)
            .status()
            .await
            .map_err(|e| format!("unzip failed: {e}"))?;
        status.success()
    } else if fname.ends_with(".tar.gz")
        || fname.ends_with(".tgz")
        || fname.ends_with(".tar.xz")
        || fname.ends_with(".tar")
    {
        let _ = std::fs::create_dir_all(&target_dir);
        let status = Command::new("tar")
            .arg("-xf")
            .arg(file_path)
            .arg("-C")
            .arg(&target_dir)
            .status()
            .await
            .map_err(|e| format!("tar extract failed: {e}"))?;
        status.success()
    } else {
        return Ok(None);
    };

    if !extracted {
        return Err(format!("Archive extraction failed for {fname}"));
    }

    if trash_archive {
        let _ = tokio::fs::remove_file(file_path).await;
        Ok(Some(format!("Extracted → {stem}/ (archive removed)")))
    } else {
        Ok(Some(format!("Extracted → {stem}/")))
    }
}
