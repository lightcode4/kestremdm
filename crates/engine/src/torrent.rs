use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use url::Url;

use crate::piece;

#[derive(Debug, Clone)]
pub struct MagnetMetadata {
    pub info_hash: String,
    pub display_name: String,
    pub exact_length: Option<u64>,
    pub trackers: Vec<String>,
}

pub fn is_torrent_or_magnet(raw_url: &str) -> bool {
    let lower = raw_url.to_lowercase();
    lower.starts_with("magnet:?") || lower.ends_with(".torrent")
}

/// Parse a `magnet:?xt=urn:btih:...` URI natively in pure Rust.
pub fn parse_magnet(uri: &str) -> Result<MagnetMetadata, String> {
    if !uri.starts_with("magnet:?") {
        return Err("Not a valid magnet URI".into());
    }
    let parsed = Url::parse(uri).map_err(|e| format!("Invalid magnet URI: {e}"))?;

    let mut info_hash = None;
    let mut display_name = None;
    let mut exact_length = None;
    let mut trackers = Vec::new();

    for (k, v) in parsed.query_pairs() {
        match k.as_ref() {
            "xt" => {
                if let Some(h) = v.strip_prefix("urn:btih:") {
                    info_hash = Some(h.to_lowercase());
                } else if let Some(h) = v.strip_prefix("urn:btmh:1220") {
                    info_hash = Some(h.to_lowercase());
                }
            }
            "dn" => {
                if !v.trim().is_empty() {
                    display_name = Some(v.to_string());
                }
            }
            "xl" => {
                exact_length = v.parse::<u64>().ok();
            }
            "tr" => {
                trackers.push(v.to_string());
            }
            _ => {}
        }
    }

    let hash = info_hash.ok_or_else(|| "Magnet URI missing xt=urn:btih info_hash".to_string())?;
    let name = display_name.unwrap_or_else(|| format!("torrent_{}", &hash[..hash.len().min(12)]));

    Ok(MagnetMetadata {
        info_hash: hash,
        display_name: name,
        exact_length,
        trackers,
    })
}

/// How a torrent backend has to be told about the user's proxy — or why it
/// cannot be told at all.
///
/// BitTorrent carries two different things: tracker and webseed requests (plain
/// HTTP) and peer connections (raw TCP). An HTTP proxy can only relay the first
/// kind; a SOCKS proxy tunnels both. The two backends each speak one of them, so
/// the route decides which backend can honour the setting:
///
/// - `aria2c`: HTTP proxy only (`--all-proxy`)
/// - `rqbit`: SOCKS5 only (`--socks-url`)
///
/// Returning an error rather than falling back to direct is deliberate. A
/// download manager that quietly bypasses the proxy for *some* transfers is
/// worse than one that refuses: the traffic the user meant to route is the
/// traffic that leaks.
#[derive(Debug, Clone, PartialEq)]
pub enum TorrentRoute {
    /// No proxy configured (or "system", which we do not interpret for peers).
    Direct,
    /// HTTP proxy. Covers the `.torrent` fetch, HTTP(S) trackers and webseeds;
    /// peer TCP connections still go direct, which no HTTP proxy can change.
    Http {
        /// `host:port`, the form aria2 wants.
        authority: String,
        user: Option<String>,
        pass: Option<String>,
    },
    /// SOCKS5. Carries peer connections too, so this is the route that actually
    /// hides a torrent.
    Socks { url: String },
}

pub fn torrent_route(proxy: Option<&str>) -> Result<TorrentRoute, String> {
    let Some(raw) = proxy.map(str::trim).filter(|p| !p.is_empty() && *p != "system") else {
        return Ok(TorrentRoute::Direct);
    };
    let parsed = Url::parse(raw).map_err(|_| format!("'{raw}' is not a proxy URL"))?;
    let host = parsed
        .host_str()
        .ok_or_else(|| format!("'{raw}' has no host"))?;
    let port = parsed
        .port_or_known_default()
        .ok_or_else(|| format!("'{raw}' has no port"))?;

    let user = if parsed.username().is_empty() {
        None
    } else {
        Some(parsed.username().to_string())
    };
    let pass = parsed.password().map(str::to_string);

    match parsed.scheme() {
        "http" => Ok(TorrentRoute::Http {
            authority: format!("{host}:{port}"),
            user,
            pass,
        }),
        // aria2's `--all-proxy` takes `[http://][USER:PASSWORD@]HOST[:PORT]`.
        // There is no TLS-to-proxy form, so accepting https:// here would mean
        // silently downgrading to a plaintext hop.
        "https" => Err(
            "aria2 only speaks plain http:// proxies, so an https:// proxy cannot carry torrents. \
             Point torrents at the proxy's http:// endpoint or clear the proxy."
                .to_string(),
        ),
        "socks5" | "socks5h" => Ok(TorrentRoute::Socks {
            url: raw.to_string(),
        }),
        "socks4" | "socks4a" => Err(
            "rqbit speaks SOCKS5 only; a SOCKS4 proxy cannot carry torrents here.".to_string(),
        ),
        other => Err(format!(
            "'{other}://' is not a proxy scheme a torrent backend can use (http:// or socks5://)"
        )),
    }
}

/// Pick a backend that can actually honour `route`, preferring aria2 when both
/// could. The error text names the missing piece, because "install it" is the
/// only fix a user has.
pub fn backend_for(route: &TorrentRoute) -> Result<(&'static str, PathBuf), String> {
    let found = find_torrent_backend();
    match route {
        TorrentRoute::Direct => found.ok_or_else(|| {
            "No BitTorrent backend found. Install `aria2` (`brew install aria2`) or `rqbit` to download magnets/torrents.".to_string()
        }),
        TorrentRoute::Http { .. } => match found {
            Some(("aria2c", path)) => Ok(("aria2c", path)),
            _ => Err(
                "An http:// proxy cannot carry torrents with rqbit, which speaks SOCKS5 only. \
                 Install `aria2` (`brew install aria2`) to route torrents, or accept direct torrent \
                 traffic."
                    .to_string(),
            ),
        },
        TorrentRoute::Socks { .. } => find_named("rqbit").ok_or_else(|| {
            "aria2 cannot use a SOCKS proxy, and torrents are the one thing that would then go \
             direct — so this is refused instead. Install `rqbit` (`cargo install rqbit`) to \
             tunnel torrents, or clear the proxy."
                .to_string()
        }),
    }
}

pub fn find_torrent_backend() -> Option<(&'static str, PathBuf)> {
    ["aria2c", "rqbit"].iter().find_map(|bin| find_named(bin))
}

fn find_named(bin: &'static str) -> Option<(&'static str, PathBuf)> {
    let candidates = [
        PathBuf::from(format!("/opt/homebrew/bin/{bin}")),
        PathBuf::from(format!("/usr/local/bin/{bin}")),
        PathBuf::from(format!("/usr/bin/{bin}")),
    ];
    for c in candidates {
        if c.exists() {
            return Some((bin, c));
        }
    }
    if let Ok(path_var) = std::env::var("PATH") {
        for dir in std::env::split_paths(&path_var) {
            let full = dir.join(bin);
            if full.exists() {
                return Some((bin, full));
            }
        }
    }
    None
}

#[derive(Debug, Clone)]
pub struct TorrentProgress {
    pub downloaded_bytes: u64,
    pub total_bytes: Option<u64>,
    pub speed_bps: u64,
    pub peers: usize,
    /// One `true` per completed piece, when the backend exposes a bitfield.
    /// `None` means "unknown", not "nothing done" — the caller falls back to
    /// slicing the overall ratio, which is what the app did before.
    pub pieces: Option<Vec<bool>>,
    pub state: Option<String>,
}

/// Download a magnet link or `.torrent` using the detected BitTorrent backend (`aria2c` or `rqbit`).
///
/// `proxy` is the same string the rest of the engine uses. It is refused rather
/// than ignored when the available backend cannot honour it (see
/// [`TorrentRoute`]).
pub async fn download_torrent<F>(
    uri: &str,
    dest_dir: &Path,
    proxy: Option<&str>,
    cancel: CancellationToken,
    on_progress: F,
) -> Result<(), String>
where
    F: FnMut(TorrentProgress),
{
    let route = torrent_route(proxy)?;
    let (name, bin_path) = backend_for(&route)?;

    if name == "aria2c" {
        download_with_aria2(&bin_path, uri, dest_dir, &route, cancel, on_progress).await
    } else {
        download_console(&name, &bin_path, uri, dest_dir, &route, cancel, on_progress).await
    }
}

/// A temp file removed when it goes out of scope, including on the cancel and
/// error paths.
struct PrivateConf {
    path: PathBuf,
}

impl Drop for PrivateConf {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// Write aria2's proxy options to a 0600 file. `ps` shows argv to every local
/// user, and a proxy URL can carry `user:password@`; a config file keeps the
/// credential out of the process table.
fn aria2_proxy_conf(route: &TorrentRoute) -> Result<Option<PrivateConf>, String> {
    let (authority, user, pass) = match route {
        TorrentRoute::Direct => return Ok(None),
        TorrentRoute::Http {
            authority,
            user,
            pass,
        } => (authority, user, pass),
        TorrentRoute::Socks { .. } => {
            return Err("aria2 cannot use a SOCKS proxy".to_string());
        }
    };

    let mut body = format!("all-proxy=http://{authority}\n");
    if let Some(user) = user {
        // Newlines would end the option early and let the rest of the string be
        // parsed as another option.
        body.push_str(&format!(
            "all-proxy-user={}\n",
            user.replace(['\n', '\r'], "")
        ));
    }
    if let Some(pass) = pass {
        body.push_str(&format!(
            "all-proxy-passwd={}\n",
            pass.replace(['\n', '\r'], "")
        ));
    }

    let path = std::env::temp_dir().join(format!("kestrem-aria2-{}.conf", piece::rpc_secret()));
    let conf = PrivateConf { path };
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    use std::io::Write;
    let mut file = opts
        .open(&conf.path)
        .map_err(|e| format!("Failed to write aria2 proxy config: {e}"))?;
    file.write_all(body.as_bytes())
        .map_err(|e| format!("Failed to write aria2 proxy config: {e}"))?;
    Ok(Some(conf))
}

/// aria2 with its JSON-RPC endpoint on a loopback port we picked, so progress can
/// carry the real piece bitfield. Console lines are still parsed, but only until
/// the first RPC answer arrives: once pieces are known, the coarser totals would
/// only fight with them.
async fn download_with_aria2<F>(
    bin_path: &Path,
    uri: &str,
    dest_dir: &Path,
    route: &TorrentRoute,
    cancel: CancellationToken,
    mut on_progress: F,
) -> Result<(), String>
where
    F: FnMut(TorrentProgress),
{
    let port =
        piece::free_port().ok_or_else(|| "No free loopback port for aria2 RPC".to_string())?;
    let secret = piece::rpc_secret();

    // The proxy goes in a 0600 config file, not on the command line: argv is
    // world-readable through `ps` on macOS, and a proxy URL can carry a password.
    let conf = aria2_proxy_conf(route)?;

    let mut cmd = Command::new(bin_path);
    let mut args = vec![
        "--seed-time=0".to_string(),
        // The default writes the whole file out as zeros before downloading it: every
        // byte goes to disk twice. 4 GiB took 18.2 s with it and 12.5 s without.
        "--file-allocation=none".to_string(),
        "--summary-interval=1".to_string(),
        "--console-log-level=notice".to_string(),
        "--enable-rpc".to_string(),
        "--rpc-listen-all=false".to_string(),
        format!("--rpc-listen-port={port}"),
        format!("--rpc-secret={secret}"),
    ];
    if let Some(conf) = &conf {
        args.push(format!("--conf-path={}", conf.path.display()));
    }
    args.push("-d".to_string());
    args.push(dest_dir.to_string_lossy().to_string());
    args.push("--".to_string());
    args.push(uri.to_string());
    cmd.args(&args);
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("Failed to spawn aria2c: {e}"))?;

    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| "Failed to capture aria2c stdout".to_string())?;
    let mut reader = BufReader::new(stdout).lines();

    let (tx, mut rx) = mpsc::channel::<TorrentProgress>(32);
    let rpc_seen = Arc::new(AtomicBool::new(false));
    // Every piece is verified and on disk, but aria2 stays "active" as long as it
    // is still trying to reach the tracker — a dead tracker therefore leaves a
    // finished download sitting in the list forever. Two consecutive polls at
    // 100% are enough to call it done and stop the backend ourselves.
    let complete_polls = Arc::new(AtomicUsize::new(0));
    let stop = CancellationToken::new();
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(3))
        .build()
        .map_err(|e| format!("Failed to build aria2 RPC client: {e}"))?;

    let poller = {
        let stop = stop.clone();
        let rpc_seen = rpc_seen.clone();
        let complete_polls = complete_polls.clone();
        let tx = tx.clone();
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = stop.cancelled() => break,
                    _ = tokio::time::sleep(piece::RPC_POLL) => {}
                }
                if let Some(status) = piece::poll_active(&client, port, &secret).await {
                    let progress = TorrentProgress {
                        downloaded_bytes: status.downloaded_bytes,
                        total_bytes: status.total_bytes,
                        speed_bps: status.speed_bps,
                        peers: status.peers,
                        pieces: status.pieces,
                        state: status.state,
                    };
                    if progress.pieces.is_some() {
                        rpc_seen.store(true, Ordering::Relaxed);
                    }
                    if all_pieces_verified(&progress) {
                        complete_polls.fetch_add(1, Ordering::Relaxed);
                    } else {
                        complete_polls.store(0, Ordering::Relaxed);
                    }
                    if tx.send(progress).await.is_err() {
                        break;
                    }
                }
            }
        })
    };

    let mut finished_early = false;
    let result: Result<(), String> = loop {
        tokio::select! {
            _ = cancel.cancelled() => {
                let _ = child.kill().await;
                break Ok(());
            }
            maybe = rx.recv() => {
                match maybe {
                    Some(p) => {
                        on_progress(p);
                        if complete_polls.load(Ordering::Relaxed) >= 2 {
                            finished_early = true;
                            let _ = child.kill().await;
                            break Ok(());
                        }
                    }
                    None => break Ok(()),
                }
            }
            line = reader.next_line() => {
                match line {
                    Ok(Some(l)) => {
                        if !rpc_seen.load(Ordering::Relaxed) {
                            if let Some(p) = parse_aria2_progress(&l) {
                                on_progress(p);
                            }
                        }
                    }
                    Ok(None) => break Ok(()),
                    Err(_) => break Ok(()),
                }
            }
        }
    };

    stop.cancel();
    poller.abort();
    let status = child
        .wait()
        .await
        .map_err(|e| format!("aria2c wait failed: {e}"))?;
    result?;
    // A child we stopped ourselves cannot be judged by its exit status.
    if !finished_early && !status.success() {
        return Err(format!("aria2c exited with status {status}"));
    }
    Ok(())
}

/// Every piece is verified and on disk. aria2 reports `completedLength` only for
/// pieces it has hashed, so this is "the file is finished", not "nearly there".
fn all_pieces_verified(p: &TorrentProgress) -> bool {
    p.total_bytes.is_some_and(|t| t > 0 && p.downloaded_bytes >= t)
}

/// rqbit path: no RPC bitfield we rely on, so progress stays at totals. rqbit's
/// SOCKS flag is global, so it goes before the subcommand.
async fn download_console<F>(
    name: &str,
    bin_path: &Path,
    uri: &str,
    dest_dir: &Path,
    route: &TorrentRoute,
    cancel: CancellationToken,
    mut on_progress: F,
) -> Result<(), String>
where
    F: FnMut(TorrentProgress),
{
    let mut cmd = Command::new(bin_path);
    match route {
        TorrentRoute::Direct => {}
        TorrentRoute::Socks { url } => {
            cmd.args(["--socks-url", url]);
        }
        TorrentRoute::Http { .. } => {
            return Err(format!("{name} has no HTTP proxy support"));
        }
    }
    cmd.args(["download", "-o", &dest_dir.to_string_lossy(), "--", uri]);
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("Failed to spawn {name}: {e}"))?;

    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| format!("Failed to capture {name} stdout"))?;
    let mut reader = BufReader::new(stdout).lines();

    loop {
        tokio::select! {
            _ = cancel.cancelled() => {
                let _ = child.kill().await;
                return Ok(());
            }
            line = reader.next_line() => {
                match line {
                    Ok(Some(l)) => {
                        if let Some(p) = parse_aria2_progress(&l) {
                            on_progress(p);
                        }
                    }
                    Ok(None) => break,
                    Err(_) => break,
                }
            }
        }
    }

    let status = child
        .wait()
        .await
        .map_err(|e| format!("{name} wait failed: {e}"))?;

    if !status.success() {
        return Err(format!("{name} exited with status {status}"));
    }

    Ok(())
}

/// Parse aria2c progress lines such as `[#1a2b3c 12MiB/100MiB(12%) CN:8 SD:4 DL:4.5MiB]`
pub fn parse_aria2_progress(line: &str) -> Option<TorrentProgress> {
    if !line.contains("DL:") || !line.contains('/') {
        return None;
    }
    let dl_idx = line.find("DL:")?;
    let dl_rest = &line[dl_idx + 3..];
    let dl_token = dl_rest
        .split(|c: char| c.is_whitespace() || c == ']')
        .next()?;
    let speed_bps = parse_human_bytes(dl_token).unwrap_or(0);

    let peers = line
        .find("CN:")
        .and_then(|i| {
            line[i + 3..]
                .split(|c: char| !c.is_ascii_digit())
                .next()
                .and_then(|s| s.parse::<usize>().ok())
        })
        .unwrap_or(0);

    let slash_token = line
        .split_whitespace()
        .find(|t| t.contains('/') && (t.contains("B") || t.contains("iB")))?;
    let (done_s, total_part) = slash_token.split_once('/')?;
    let total_s = total_part.split('(').next().unwrap_or(total_part);

    let downloaded_bytes = parse_human_bytes(done_s).unwrap_or(0);
    let total_bytes = parse_human_bytes(total_s);

    Some(TorrentProgress {
        downloaded_bytes,
        total_bytes,
        speed_bps,
        peers,
        pieces: None,
        state: None,
    })
}

fn parse_human_bytes(s: &str) -> Option<u64> {
    let trimmed = s.trim();
    let split_idx = trimmed
        .find(|c: char| !c.is_ascii_digit() && c != '.')
        .unwrap_or(trimmed.len());
    let num = trimmed[..split_idx].parse::<f64>().ok()?;
    let unit = trimmed[split_idx..].to_ascii_lowercase();
    let mult = match unit.as_str() {
        "gib" | "gb" => 1024.0 * 1024.0 * 1024.0,
        "mib" | "mb" => 1024.0 * 1024.0,
        "kib" | "kb" => 1024.0,
        _ => 1.0,
    };
    Some((num * mult) as u64)
}

#[cfg(test)]
mod route_tests {
    use super::*;

    /// A finished torrent must be recognised as finished even while the backend
    /// is still chasing a tracker: that is what stops a dead tracker leaving the
    /// download at 100% forever. Unknown size is not "done".
    #[test]
    fn finished_means_every_piece_and_a_known_size() {
        let with = |downloaded: u64, total: Option<u64>| TorrentProgress {
            downloaded_bytes: downloaded,
            total_bytes: total,
            speed_bps: 0,
            peers: 0,
            pieces: None,
            state: Some("active".into()),
        };
        assert!(all_pieces_verified(&with(2 << 20, Some(2 << 20))));
        assert!(!all_pieces_verified(&with((2 << 20) - 1, Some(2 << 20))));
        // A magnet whose metadata has not arrived has no size at all; calling
        // that finished would mark an empty download complete.
        assert!(!all_pieces_verified(&with(0, None)));
        assert!(!all_pieces_verified(&with(0, Some(0))));
    }

    #[test]
    fn no_proxy_and_system_mean_direct() {
        assert_eq!(torrent_route(None), Ok(TorrentRoute::Direct));
        assert_eq!(torrent_route(Some("")), Ok(TorrentRoute::Direct));
        // "system" is reqwest's environment handling; it says nothing about peer
        // connections, so torrents stay direct rather than pretending otherwise.
        assert_eq!(torrent_route(Some("system")), Ok(TorrentRoute::Direct));
    }

    #[test]
    fn http_proxy_becomes_the_authority_aria2_wants() {
        assert_eq!(
            torrent_route(Some("http://proxy.corp:8080")),
            Ok(TorrentRoute::Http {
                authority: "proxy.corp:8080".into(),
                user: None,
                pass: None,
            })
        );
        assert_eq!(
            torrent_route(Some("http://scott:s3cret@proxy.corp:3128")),
            Ok(TorrentRoute::Http {
                authority: "proxy.corp:3128".into(),
                user: Some("scott".into()),
                pass: Some("s3cret".into()),
            })
        );
    }

    #[test]
    fn socks5_keeps_the_url_rqbit_understands() {
        assert_eq!(
            torrent_route(Some("socks5h://user:pw@127.0.0.1:1080")),
            Ok(TorrentRoute::Socks {
                url: "socks5h://user:pw@127.0.0.1:1080".into()
            })
        );
    }

    // Each of these is a case where letting the torrent run would send traffic
    // around the proxy the user asked for. Refusing is the whole point.
    #[test]
    fn schemes_a_backend_cannot_use_are_refused() {
        assert!(torrent_route(Some("https://proxy.corp:443")).is_err());
        assert!(torrent_route(Some("socks4://127.0.0.1:1080")).is_err());
        assert!(torrent_route(Some("ftp://proxy.corp:21")).is_err());
        assert!(torrent_route(Some("http://")).is_err());
    }

    #[test]
    fn the_conf_file_holds_the_credentials_and_is_private() {
        let route = TorrentRoute::Http {
            authority: "proxy.corp:3128".into(),
            user: Some("scott".into()),
            pass: Some("s3cret".into()),
        };
        let conf = aria2_proxy_conf(&route).unwrap().expect("a conf for a proxy");
        let body = std::fs::read_to_string(&conf.path).unwrap();
        assert_eq!(
            body,
            "all-proxy=http://proxy.corp:3128\nall-proxy-user=scott\nall-proxy-passwd=s3cret\n"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&conf.path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600, "the proxy password is in this file");
        }
        let path = conf.path.clone();
        drop(conf);
        assert!(!path.exists(), "the conf must not outlive the download");
    }

    #[test]
    fn direct_needs_no_conf_file() {
        assert!(aria2_proxy_conf(&TorrentRoute::Direct).unwrap().is_none());
    }
}
