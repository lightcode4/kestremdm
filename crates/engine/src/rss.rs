use chrono::{DateTime, Utc};
use reqwest::Client;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RssFeed {
    pub id: String,
    pub name: String,
    pub url: String,
    pub filter_contains: Option<String>,
    pub enabled: bool,
    pub last_checked: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone)]
pub struct RssEntry {
    pub title: String,
    pub download_url: String,
}

pub async fn fetch_feed_entries(client: &Client, feed_url: &str) -> Result<Vec<RssEntry>, String> {
    let resp = client
        .get(feed_url)
        .timeout(std::time::Duration::from_secs(12))
        .send()
        .await
        .map_err(|e| format!("RSS fetch failed: {e}"))?;

    if !resp.status().is_success() {
        return Err(format!("RSS HTTP error {}", resp.status()));
    }

    let xml = resp
        .text()
        .await
        .map_err(|e| format!("RSS read failed: {e}"))?;

    Ok(parse_rss_xml(&xml))
}

/// Lightweight zero-dependency RSS 2.0 & Atom entry extractor.
pub fn parse_rss_xml(xml: &str) -> Vec<RssEntry> {
    let mut entries = Vec::new();

    for (open_tag, close_tag) in [("<item", "</item>"), ("<entry", "</entry>")] {
        let mut rest = xml;
        while let Some(start) = rest.find(open_tag) {
            rest = &rest[start..];
            let Some(end) = rest.find(close_tag) else {
                break;
            };
            let block = &rest[..end];
            rest = &rest[end + close_tag.len()..];

            let title = extract_tag_text(block, "title").unwrap_or_else(|| "rss_item".into());
            let download_url = extract_enclosure_url(block)
                .or_else(|| extract_atom_link_href(block))
                .or_else(|| extract_tag_text(block, "link"));

            if let Some(url) = download_url {
                let trimmed = url.trim().to_string();
                if trimmed.starts_with("http://")
                    || trimmed.starts_with("https://")
                    || trimmed.starts_with("magnet:?")
                {
                    entries.push(RssEntry {
                        title,
                        download_url: trimmed,
                    });
                }
            }
        }
    }

    entries
}

fn extract_tag_text(block: &str, tag: &str) -> Option<String> {
    let open = format!("<{tag}");
    let close = format!("</{tag}>");
    let s = block.find(&open)?;
    let after_open = &block[s + open.len()..];
    let gt = after_open.find('>')?;
    let inner = &after_open[gt + 1..];
    let e = inner.find(&close)?;
    let raw = inner[..e].trim();
    let clean = raw
        .strip_prefix("<![CDATA[")
        .and_then(|v| v.strip_suffix("]]>"))
        .unwrap_or(raw);
    Some(clean.trim().to_string())
}

fn extract_enclosure_url(block: &str) -> Option<String> {
    let idx = block.find("<enclosure")?;
    let after = &block[idx..];
    let end = after.find('>')?;
    let tag_str = &after[..end];
    extract_attr(tag_str, "url")
}

fn extract_atom_link_href(block: &str) -> Option<String> {
    let idx = block.find("<link")?;
    let after = &block[idx..];
    let end = after.find('>')?;
    let tag_str = &after[..end];
    extract_attr(tag_str, "href")
}

fn extract_attr(tag: &str, name: &str) -> Option<String> {
    for q in ['"', '\''] {
        let needle = format!("{name}={q}");
        if let Some(i) = tag.find(&needle) {
            let after = &tag[i + needle.len()..];
            if let Some(e) = after.find(q) {
                return Some(after[..e].to_string());
            }
        }
    }
    None
}
