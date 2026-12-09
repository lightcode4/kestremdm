use reqwest::Client;
use serde::{Deserialize, Serialize};

const GITHUB_LATEST_RELEASE_API: &str =
    "https://api.github.com/repos/lightcode4/kestremdm/releases/latest";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateCheckResult {
    pub current_version: String,
    pub latest_version: String,
    pub update_available: bool,
    pub release_url: String,
}

pub async fn check_for_update(client: &Client) -> Result<UpdateCheckResult, String> {
    let current = env!("CARGO_PKG_VERSION").to_string();
    let resp = client
        .get(GITHUB_LATEST_RELEASE_API)
        .header("Accept", "application/vnd.github+json")
        .timeout(std::time::Duration::from_secs(6))
        .send()
        .await
        .map_err(|e| format!("Update check failed: {e}"))?;

    if !resp.status().is_success() {
        return Err(format!("GitHub API HTTP {}", resp.status()));
    }

    let body = resp
        .text()
        .await
        .map_err(|e| format!("Failed to read GitHub response: {e}"))?;
    let json: serde_json::Value =
        serde_json::from_str(&body).map_err(|e| format!("Invalid GitHub JSON: {e}"))?;

    let raw_tag = json["tag_name"].as_str().unwrap_or(&current);
    let latest = raw_tag.trim_start_matches('v').to_string();
    let release_url = json["html_url"]
        .as_str()
        .unwrap_or("https://github.com/lightcode4/kestremdm/releases/latest")
        .to_string();

    Ok(UpdateCheckResult {
        update_available: is_newer_semver(&current, &latest),
        current_version: current,
        latest_version: latest,
        release_url,
    })
}

pub fn is_newer_semver(current: &str, latest: &str) -> bool {
    let parse = |s: &str| -> (u64, u64, u64) {
        let mut p = s.split('.').map(|x| x.parse::<u64>().unwrap_or(0));
        (
            p.next().unwrap_or(0),
            p.next().unwrap_or(0),
            p.next().unwrap_or(0),
        )
    };
    parse(latest) > parse(current)
}
