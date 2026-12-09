use reqwest::Client;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use url::Url;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GrabbedLink {
    pub url: String,
    pub filename: String,
    pub extension: String,
    pub category: String,
}

const DOWNLOADABLE_EXTS: &[(&str, &str)] = &[
    ("zip", "Archive"),
    ("tar", "Archive"),
    ("gz", "Archive"),
    ("tgz", "Archive"),
    ("xz", "Archive"),
    ("7z", "Archive"),
    ("rar", "Archive"),
    ("dmg", "App"),
    ("pkg", "App"),
    ("exe", "App"),
    ("msi", "App"),
    ("deb", "App"),
    ("rpm", "App"),
    ("appimage", "App"),
    ("iso", "Image"),
    ("img", "Image"),
    ("pdf", "Document"),
    ("epub", "Document"),
    ("docx", "Document"),
    ("mp4", "Media"),
    ("mkv", "Media"),
    ("webm", "Media"),
    ("mov", "Media"),
    ("mp3", "Media"),
    ("flac", "Media"),
    ("wav", "Media"),
    ("png", "Picture"),
    ("jpg", "Picture"),
    ("jpeg", "Picture"),
    ("webp", "Picture"),
    ("torrent", "Torrent"),
];

pub async fn grab_links_from_page(client: &Client, page_url: &str) -> Result<Vec<GrabbedLink>, String> {
    let base = Url::parse(page_url).map_err(|e| format!("Invalid page URL: {e}"))?;
    let resp = client
        .get(page_url)
        .timeout(std::time::Duration::from_secs(12))
        .send()
        .await
        .map_err(|e| format!("Failed to fetch page: {e}"))?;

    if !resp.status().is_success() {
        return Err(format!("HTTP error {}", resp.status()));
    }

    let html = resp
        .text()
        .await
        .map_err(|e| format!("Failed to read page HTML: {e}"))?;

    Ok(extract_links_from_html(&base, &html))
}

/// Extract and classify downloadable links (`href=` / `src=` / `magnet:?`) from HTML.
pub fn extract_links_from_html(base: &Url, html: &str) -> Vec<GrabbedLink> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();

    for attr in ["href=\"", "href='", "src=\"", "src='"] {
        let quote = attr.chars().last().unwrap_or('"');
        let mut rest = html;
        while let Some(idx) = rest.find(attr) {
            rest = &rest[idx + attr.len()..];
            if let Some(end) = rest.find(quote) {
                let raw = rest[..end].trim();
                rest = &rest[end + 1..];
                if raw.is_empty() || raw.starts_with('#') || raw.starts_with("javascript:") {
                    continue;
                }

                if raw.starts_with("magnet:?") {
                    if seen.insert(raw.to_string()) {
                        out.push(GrabbedLink {
                            url: raw.to_string(),
                            filename: "magnet_link".into(),
                            extension: "magnet".into(),
                            category: "Torrent".into(),
                        });
                    }
                    continue;
                }

                let Ok(resolved) = base.join(raw) else {
                    continue;
                };
                if resolved.scheme() != "http" && resolved.scheme() != "https" {
                    continue;
                }

                let filename = resolved
                    .path_segments()
                    .and_then(|s| s.filter(|p| !p.is_empty()).next_back())
                    .unwrap_or("")
                    .to_string();

                let ext = filename
                    .rsplit_once('.')
                    .map(|(_, e)| e.to_lowercase())
                    .unwrap_or_default();

                if let Some((_, cat)) = DOWNLOADABLE_EXTS.iter().find(|(e, _)| *e == ext) {
                    let full_url = resolved.to_string();
                    if seen.insert(full_url.clone()) {
                        out.push(GrabbedLink {
                            url: full_url,
                            filename,
                            extension: ext,
                            category: (*cat).to_string(),
                        });
                    }
                }
            } else {
                break;
            }
        }
    }

    out
}
