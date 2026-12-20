//! What "system" means, actually.
//!
//! reqwest's default reads `http_proxy`-style environment variables and nothing
//! else. On a desktop that is the wrong answer: people set the proxy in System
//! Settings or the Windows control panel, launch the app from Finder or a
//! desktop shortcut, and inherit a process environment with no proxy in it. The
//! result is an app that claims to follow the system, ignores the only place the
//! system actually stores it, and downloads direct.
//!
//! So we read the OS setting ourselves and hand reqwest an explicit proxy.
//! Nothing here mutates system state; it is a read of `scutil` / `reg query`.

use std::collections::HashMap;

/// A résumé of what the machine's own settings say.
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize)]
pub struct SystemProxy {
    /// A proxy URL the engine can use, if the OS has one enabled.
    pub url: Option<String>,
    /// Hosts that should skip the proxy, in reqwest's `NoProxy` syntax
    /// (comma-separated).
    pub bypass: Option<String>,
    /// A PAC file URL, when that is all the OS has. We cannot execute
    /// JavaScript, so a machine with only a PAC set gets no proxy and this
    /// explains why rather than looking like nothing was found.
    pub pac: Option<String>,
    /// Where the answer came from, for the UI to show.
    pub source: String,
}

impl SystemProxy {
    fn none(source: &str) -> Self {
        Self {
            source: source.to_string(),
            ..Default::default()
        }
    }
}

/// Read the machine's proxy setting. Never fails: "no proxy" is an answer.
pub fn detect() -> SystemProxy {
    #[cfg(target_os = "macos")]
    {
        if let Some(found) = detect_macos() {
            return found;
        }
    }
    #[cfg(target_os = "windows")]
    {
        if let Some(found) = detect_windows() {
            return found;
        }
    }
    detect_env(|key| std::env::var(key).ok())
}

// ---------------------------------------------------------------------------
// macOS
// ---------------------------------------------------------------------------

#[cfg(target_os = "macos")]
fn detect_macos() -> Option<SystemProxy> {
    // `scutil --proxy` prints the SystemConfiguration proxy dictionary for the
    // active network service. It needs no privileges, unlike reading the store.
    let out = std::process::Command::new("/usr/sbin/scutil")
        .arg("--proxy")
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let parsed = parse_scutil(&String::from_utf8_lossy(&out.stdout));
    // Nothing in System Settings is not the end of the story: a shell that
    // exported http_proxy still counts, and reqwest would honour it. Fall through
    // so the reported source names the thing that is actually in force.
    if parsed.url.is_none() && parsed.pac.is_none() {
        return None;
    }
    Some(parsed)
}

/// Parse the `<dictionary> { … }` block `scutil --proxy` prints.
///
/// Keys we care about: `HTTPEnable`/`HTTPProxy`/`HTTPPort`, the HTTPS trio, the
/// SOCKS trio, `ExceptionsList` and `ProxyAutoConfigEnable`/`ProxyAutoConfigURLString`.
pub fn parse_scutil(text: &str) -> SystemProxy {
    let mut entries: HashMap<String, String> = HashMap::new();
    let mut exceptions: Vec<String> = Vec::new();
    let mut in_exceptions = false;

    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        if in_exceptions {
            if line == "}" {
                in_exceptions = false;
                continue;
            }
            // `0 : *.local`
            if let Some((_, value)) = line.split_once(':') {
                let v = value.trim();
                if !v.is_empty() {
                    exceptions.push(v.to_string());
                }
            }
            continue;
        }
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let key = key.trim();
        let value = value.trim();
        if key == "ExceptionsList" && value.starts_with("<array>") {
            in_exceptions = true;
            continue;
        }
        if !key.is_empty() && !value.is_empty() {
            entries.insert(key.to_string(), value.to_string());
        }
    }

    let bypass = if exceptions.is_empty() {
        None
    } else {
        Some(exceptions.join(","))
    };

    for (enable, host, port, scheme, default_port) in [
        ("HTTPEnable", "HTTPProxy", "HTTPPort", "http", 80u16),
        ("HTTPSEnable", "HTTPSProxy", "HTTPSPort", "http", 80),
        ("SOCKSEnable", "SOCKSProxy", "SOCKSPort", "socks5h", 1080),
    ] {
        if entries.get(enable).map(|v| v.as_str()) != Some("1") {
            continue;
        }
        let Some(host) = entries.get(host) else { continue };
        if host.is_empty() {
            continue;
        }
        let port = entries
            .get(port)
            .and_then(|p| p.parse::<u16>().ok())
            .unwrap_or(default_port);
        return SystemProxy {
            url: Some(format!("{scheme}://{host}:{port}")),
            bypass,
            pac: None,
            source: "macOS network settings".to_string(),
        };
    }

    // No explicit proxy. A PAC file is still a proxy the user turned on, and
    // saying "nothing configured" would be wrong.
    if entries.get("ProxyAutoConfigEnable").map(|v| v.as_str()) == Some("1") {
        return SystemProxy {
            url: None,
            bypass,
            pac: entries.get("ProxyAutoConfigURLString").cloned(),
            source: "macOS network settings".to_string(),
        };
    }

    SystemProxy {
        url: None,
        bypass,
        pac: None,
        source: "macOS network settings".to_string(),
    }
}

// ---------------------------------------------------------------------------
// Windows
// ---------------------------------------------------------------------------

#[cfg(target_os = "windows")]
fn detect_windows() -> Option<SystemProxy> {
    // `reg query` rather than a registry crate: one read, no dependency, and the
    // output is stable across Windows versions.
    let key = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Internet Settings";
    let read = |name: &str| -> Option<String> {
        let out = std::process::Command::new("reg")
            .args(["query", key, "/v", name])
            .output()
            .ok()?;
        if !out.status.success() {
            return None;
        }
        parse_reg_value(&String::from_utf8_lossy(&out.stdout), name)
    };
    let enabled = read("ProxyEnable").unwrap_or_default();
    let server = read("ProxyServer").unwrap_or_default();
    let override_list = read("ProxyOverride").unwrap_or_default();
    let pac = read("AutoConfigURL");
    if enabled.trim().is_empty() && server.trim().is_empty() && pac.is_none() {
        return None;
    }
    let parsed = parse_windows(&enabled, &server, &override_list, pac.as_deref());
    if parsed.url.is_none() && parsed.pac.is_none() {
        return None;
    }
    Some(parsed)
}

/// Pull the value out of `    ProxyServer    REG_SZ    host:8080`.
#[cfg(target_os = "windows")]
fn parse_reg_value(text: &str, name: &str) -> Option<String> {
    for line in text.lines() {
        let line = line.trim();
        if !line.starts_with(name) {
            continue;
        }
        // Split on whitespace runs: name, type, value.
        let mut parts = line.split_whitespace();
        parts.next()?;
        parts.next()?;
        let value = parts.collect::<Vec<_>>().join(" ");
        if value.is_empty() {
            return None;
        }
        return Some(value);
    }
    None
}

/// `ProxyEnable` is `0x1`, `ProxyServer` is either `host:port` or
/// `http=host:port;https=host:port;socks=host:port`, and `ProxyOverride` is
/// `;`-separated with `<local>` meaning "skip local addresses".
pub fn parse_windows(enable: &str, server: &str, override_list: &str, pac: Option<&str>) -> SystemProxy {
    let bypass = {
        let parts: Vec<String> = override_list
            .split(';')
            .map(str::trim)
            // `<local>` is not a host list; reqwest has no equivalent token, and
            // guessing at one would silently skip a proxy the user chose.
            .filter(|p| !p.is_empty() && *p != "<local>")
            .map(str::to_string)
            .collect();
        if parts.is_empty() {
            None
        } else {
            Some(parts.join(","))
        }
    };
    let source = "Windows internet settings".to_string();

    let enabled = enable.contains('1');
    if enabled && !server.trim().is_empty() {
        let picked = pick_windows_server(server);
        if let Some(url) = picked {
            return SystemProxy {
                url: Some(url),
                bypass,
                pac: None,
                source,
            };
        }
    }
    if let Some(pac) = pac.filter(|p| !p.trim().is_empty()) {
        return SystemProxy {
            url: None,
            bypass,
            pac: Some(pac.to_string()),
            source,
        };
    }
    SystemProxy {
        url: None,
        bypass,
        pac: None,
        source,
    }
}

fn pick_windows_server(server: &str) -> Option<String> {
    // Plain `host:port`.
    if !server.contains('=') {
        let s = server.trim();
        return if s.is_empty() {
            None
        } else {
            Some(format!("http://{s}"))
        };
    }
    let mut map = HashMap::new();
    for pair in server.split(';') {
        if let Some((k, v)) = pair.split_once('=') {
            map.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        }
    }
    // http first: it is the one a CONNECT can carry everything through.
    for scheme in ["http", "https", "socks"] {
        if let Some(host) = map.get(scheme).filter(|h| !h.is_empty()) {
            let prefix = if scheme == "socks" { "socks5h" } else { "http" };
            return Some(format!("{prefix}://{host}"));
        }
    }
    None
}

// ---------------------------------------------------------------------------
// Environment (all platforms, and the fallback everywhere)
// ---------------------------------------------------------------------------

/// The convention curl follows: lowercase wins, uppercase is the fallback. A
/// set-but-empty variable means "explicitly no proxy" and is treated as absent
/// here, because there is nothing to connect to.
pub fn detect_env(get: impl Fn(&str) -> Option<String>) -> SystemProxy {
    let read = |name: &str| -> Option<String> {
        get(&name.to_ascii_lowercase())
            .or_else(|| get(name))
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty())
    };
    for (var, scheme) in [
        ("all_proxy", None),
        ("https_proxy", Some("http")),
        ("http_proxy", Some("http")),
    ] {
        if let Some(value) = read(var) {
            let url = if value.contains("://") {
                value
            } else {
                format!("{}://{value}", scheme.unwrap_or("http"))
            };
            return SystemProxy {
                url: Some(url),
                bypass: read("no_proxy").map(|v| v.replace(';', ",")),
                pac: None,
                source: format!("environment ({var})"),
            };
        }
    }
    SystemProxy::none("nothing configured")
}

#[cfg(test)]
mod tests {
    use super::*;

    // Captured from `scutil --proxy` on a Mac with no proxy set: an exceptions
    // list and nothing else. This is the common case and it must read as "no
    // proxy", not as a proxy pointing at an empty host.
    const SCUTIL_EMPTY: &str = "<dictionary> {
  ExceptionsList : <array> {
    0 : *.local
    1 : 169.254/16
  }
  FTPPassive : 1
}
";

    const SCUTIL_HTTP: &str = "<dictionary> {
  ExceptionsList : <array> {
    0 : *.local
    1 : 169.254/16
  }
  HTTPEnable : 1
  HTTPPort : 3128
  HTTPProxy : proxy.corp.example
  HTTPSEnable : 1
  HTTPSPort : 3128
  HTTPSProxy : proxy.corp.example
  ProxyAutoConfigEnable : 0
  SOCKSEnable : 0
}
";

    const SCUTIL_SOCKS: &str = "<dictionary> {
  HTTPEnable : 0
  SOCKSEnable : 1
  SOCKSPort : 1080
  SOCKSProxy : 127.0.0.1
}
";

    const SCUTIL_PAC: &str = "<dictionary> {
  ProxyAutoConfigEnable : 1
  ProxyAutoConfigURLString : http://wpad.corp/proxy.pac
}
";

    #[test]
    fn a_mac_with_nothing_set_has_no_proxy() {
        let p = parse_scutil(SCUTIL_EMPTY);
                assert_eq!(p.url, None);
        assert_eq!(p.pac, None);
        assert_eq!(p.bypass.as_deref(), Some("*.local,169.254/16"));
    }

    #[test]
    fn a_mac_http_proxy_becomes_a_url_and_keeps_the_exceptions() {
        let p = parse_scutil(SCUTIL_HTTP);
        assert_eq!(p.url.as_deref(), Some("http://proxy.corp.example:3128"));
        assert_eq!(p.bypass.as_deref(), Some("*.local,169.254/16"));
        assert_eq!(p.source, "macOS network settings");
    }

    #[test]
    fn a_mac_socks_proxy_is_used_when_it_is_the_only_one() {
        let p = parse_scutil(SCUTIL_SOCKS);
        assert_eq!(p.url.as_deref(), Some("socks5h://127.0.0.1:1080"));
    }

    #[test]
    fn a_pac_file_is_reported_rather_than_ignored() {
        let p = parse_scutil(SCUTIL_PAC);
        assert_eq!(p.url, None);
        assert_eq!(p.pac.as_deref(), Some("http://wpad.corp/proxy.pac"));
    }

    #[test]
    fn windows_per_protocol_servers_pick_http_first() {
        let p = parse_windows("0x1", "http=p.corp:80;https=p.corp:443;socks=s.corp:1080", "", None);
        assert_eq!(p.url.as_deref(), Some("http://p.corp:80"));
    }

    #[test]
    fn windows_socks_is_the_last_resort_and_keeps_its_scheme() {
        let p = parse_windows("0x1", "socks=s.corp:1080", "*.corp;<local>", None);
        assert_eq!(p.url.as_deref(), Some("socks5h://s.corp:1080"));
        // `<local>` is dropped: we cannot honour it, and pretending we did would
        // mean sending traffic around a proxy the user configured.
        assert_eq!(p.bypass.as_deref(), Some("*.corp"));
    }

    #[test]
    fn windows_disabled_proxy_is_not_used_even_when_a_server_is_stored() {
        let p = parse_windows("0x0", "p.corp:8080", "", None);
        assert_eq!(p.url, None);
    }

    #[test]
    fn environment_falls_back_in_curl_order() {
        let env = |k: &str| match k {
            "https_proxy" => Some("secure.corp:8443".to_string()),
            "http_proxy" => Some("plain.corp:8080".to_string()),
            "no_proxy" => Some("localhost;*.corp".to_string()),
            _ => None,
        };
        let p = detect_env(env);
        assert_eq!(p.url.as_deref(), Some("http://secure.corp:8443"));
        assert_eq!(p.bypass.as_deref(), Some("localhost,*.corp"));
    }

    #[test]
    fn an_empty_environment_variable_is_not_a_proxy() {
        let env = |k: &str| if k == "http_proxy" { Some(String::new()) } else { None };
        let p = detect_env(env);
        assert_eq!(p.url, None);
        assert_eq!(p.source, "nothing configured");
    }
}
