//! `kestrem` — the same Rust engine as the desktop app, from a terminal.
//!
//! Exit codes are part of the interface, so scripts can tell what happened:
//!   0  the download finished
//!   1  the download or the daemon failed
//!   2  the arguments were wrong

use std::collections::HashMap;
use std::env;
use std::io::IsTerminal;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use kestrem_engine::bridge::spawn_daemon_server;
use kestrem_engine::models::{AddDownloadRequest, DownloadStatus};
use kestrem_engine::native_host;
use kestrem_engine::{default_db_path, DownloadEngine};
use serde_json::json;

const EXIT_OK: i32 = 0;
const EXIT_FAILED: i32 = 1;
const EXIT_USAGE: i32 = 2;

const USAGE: &str = "\
kestrem — segmented download manager (the KestremDM engine, headless)

USAGE
    kestrem <url> [segments] [output_dir] [--mirror <url>]... [--proxy <url>] [--json]
    kestrem --daemon [--port 9421] [--bind 0.0.0.0] [--json]
    kestrem --register-native-host
    kestrem --help | --version

ARGS
    <url>           http(s), ftp, or magnet:?xt=... link
    [segments]      parallel connections for http(s), 1-32 (default: 16)
    [output_dir]    where to save it (default: engine default folder)

OPTIONS
    --route <url>   route this download only (http://, socks5h://, or 'direct')
    --proxy <url>   route through a proxy: http://, https://, socks5://,
                    socks5h://, or 'system'. Without it the saved setting is used
    --mirror <url>  another URL for the same file; repeatable, and workers fall
                    back to a healthy one instead of failing on a dead host
    --check-route   test the route with one real request and exit; says which
                    proxy, which host, how long, and why it failed
    --doctor        check the things a bug report never mentions: route, store,
                    write access, free space, sidecars, and what the OS says
                    about the proxy. One table, exit 1 if anything failed
    --json          emit newline-delimited JSON events instead of a live line
    --daemon        run the headless server + remote web console
    --port <n>      daemon port (default 9421)
    --bind <addr>   daemon bind address (default 0.0.0.0)
    -h, --help      print this
    -V, --version   print the version

EXIT CODES
    0  finished          1  failed          2  bad arguments

EXAMPLES
    kestrem https://ash-speed.hetzner.com/100MB.bin 16
    kestrem magnet:?xt=urn:btih:... --json | jq -r '.percent // empty'
    kestrem --daemon --port 9421
";

/// Printing must never abort a transfer. Rust ignores SIGPIPE and turns a closed
/// stdout into a panic, which is wrong for `kestrem url --json | head -1`; a
/// consumer that walks away is a normal end, not an error.
fn emit(line: &str) {
    use std::io::Write;
    let mut stdout = std::io::stdout();
    if stdout.write_all(line.as_bytes()).and_then(|_| stdout.write_all(b"\n")).is_err() {
        std::process::exit(EXIT_OK);
    }
}

macro_rules! outln {
    ($($arg:tt)*) => { emit(&format!($($arg)*)) };
}

/// Same reasoning for stderr: `2>&1 | head` must not panic either.
macro_rules! errln {
    ($($arg:tt)*) => {{
        use std::io::Write;
        let _ = writeln!(std::io::stderr(), $($arg)*);
    }};
}

fn usage(code: i32) -> ! {
    if code == EXIT_OK {
        outln!("{USAGE}");
    } else {
        errln!("{USAGE}");
    }
    std::process::exit(code);
}

fn die_usage(msg: &str) -> ! {
    errln!("kestrem: {msg}\n");
    errln!("Try 'kestrem --help'.");
    std::process::exit(EXIT_USAGE);
}

/// Progress events should not be a firehose, but a timeout should still surface.
fn should_emit_json(last: &mut Instant, status: DownloadStatus) -> bool {
    let now = Instant::now();
    let due = now.duration_since(*last) >= Duration::from_millis(250);
    let terminal = matches!(
        status,
        DownloadStatus::Completed | DownloadStatus::Failed | DownloadStatus::Verifying
    );
    if due || terminal {
        *last = now;
        true
    } else {
        false
    }
}



/// One line of `kestrem --doctor`.
///
/// `Fail` means something is wrong now and a download will not work; `Warn`
/// means it works but will not for long, or only partly; `Info` is context a
/// bug report needs and nobody ever includes.
#[derive(Clone, Copy, PartialEq)]
enum Check {
    Pass,
    Warn,
    Info,
    Fail,
}

impl Check {
    fn label(self) -> &'static str {
        match self {
            Check::Pass => "PASS",
            Check::Warn => "WARN",
            Check::Info => "INFO",
            Check::Fail => "FAIL",
        }
    }
    fn word(self) -> &'static str {
        match self {
            Check::Pass => "pass",
            Check::Warn => "warn",
            Check::Info => "info",
            Check::Fail => "fail",
        }
    }
}

fn human_bytes(n: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut value = n as f64;
    let mut unit = 0;
    while value >= 1000.0 && unit < UNITS.len() - 1 {
        value /= 1000.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{n} B")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

/// `~` for the home folder, because the paths in a bug report are long enough
/// to push the useful half off the right edge.
fn short_path(path: &Path) -> String {
    let home = dirs::home_dir();
    match home.and_then(|h| path.strip_prefix(&h).ok().map(|p| p.to_path_buf())) {
        Some(rest) if !rest.as_os_str().is_empty() => format!("~/{}", rest.display()),
        _ => path.display().to_string(),
    }
}

/// Can this process actually create a file in this folder, and take it away
/// again? `available_space` says the volume is there; it does not say the folder
/// is writable, unquarantined, or not a read-only mount.
fn can_write(dir: &Path) -> Result<PathBuf, String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    let probe = dir.join(format!(".kestrem-doctor-{}.tmp", std::process::id()));
    let wrote = std::fs::write(&probe, b"kestrem");
    match wrote {
        Ok(()) => {
            let _ = std::fs::remove_file(&probe);
            Ok(dir.to_path_buf())
        }
        Err(e) => Err(format!("cannot write in {}: {e}", dir.display())),
    }
}

fn existing_ancestor(path: &Path) -> Option<PathBuf> {
    let mut probe = path.to_path_buf();
    loop {
        if probe.exists() {
            return Some(probe);
        }
        probe = probe.parent()?.to_path_buf();
    }
}

/// Everything, in the order that matters when a download fails: can it reach
/// the network at all, can it store what it fetches, and does it have the tools
/// for the link you are about to paste.
async fn run_doctor(route: Option<&str>, json_out: bool) -> i32 {
    let mut checks: Vec<(&'static str, Check, String)> = Vec::new();

    let db_path = default_db_path().unwrap_or_else(|| PathBuf::from("kestremdm.sqlite"));
    let engine = match DownloadEngine::with_saved_settings(db_path.clone(), None) {
        Ok(e) => Some(e),
        Err(e) => {
            checks.push(("engine", Check::Fail, format!("could not start: {e}")));
            None
        }
    };

    let download_dir = dirs::download_dir().unwrap_or_else(|| PathBuf::from("."));

    // 1. The route. This is the check that answers "it downloads nothing" nine
    //    times out of ten, so it goes first and it is a real request.
    if let Some(engine) = engine.as_ref() {
        let result = engine.test_route(route).await;
        let detail = match (result.ok, result.status) {
            (true, Some(code)) => format!(
                "{} — HTTP {code} in {} ms via {}",
                result.via, result.ms, result.target
            ),
            (true, None) => format!("{} — answered in {} ms", result.via, result.ms),
            (false, _) => format!(
                "{} — {}",
                result.via,
                result.error.as_deref().unwrap_or("failed with no reason given")
            ),
        };
        checks.push(("route", if result.ok { Check::Pass } else { Check::Fail }, detail));
    }

    // 2. What the OS says, which is not the same question as "does it work".
    let sys = kestrem_engine::sysproxy::detect();
    let detail = match (&sys.url, &sys.pac) {
        (Some(url), _) => match sys.bypass.as_deref() {
            Some(bypass) if !bypass.is_empty() => {
                format!("{url} from {} · bypass {bypass}", sys.source)
            }
            _ => format!("{url} from {}", sys.source),
        },
        (None, Some(pac)) => format!("PAC only, cannot be executed: {pac}"),
        (None, None) => "no proxy set in the OS or the environment".to_string(),
    };
    checks.push(("system", Check::Info, detail));

    // 3. The store: history, settings and the bridge token all live beside it.
    if let Some(engine) = engine.as_ref() {
        let snap = engine.snapshot().await;
        let count = snap.downloads.len();
        let (status, detail) = match can_write(db_path.parent().unwrap_or(Path::new("."))) {
            Ok(_) => (
                Check::Pass,
                format!(
                    "{count} download{} · {} · {}",
                    if count == 1 { "" } else { "s" },
                    short_path(&db_path),
                    match snap.settings_error.as_deref() {
                        Some(err) => format!("settings could not be read: {err}"),
                        None => "settings readable".to_string(),
                    }
                ),
            ),
            Err(e) => (Check::Fail, format!("{} — {e}", short_path(&db_path))),
        };
        checks.push(("store", status, detail));

        // 4. Tools. A magnet link on a machine with no torrent backend is a
        //    support ticket waiting to happen, so it is a warning, not a note.
        let side = snap.sidecars.clone();
        let detail = format!(
            "yt-dlp {} · ffmpeg {} · torrent {}",
            if side.yt_dlp_available { "yes" } else { "no" },
            if side.ffmpeg_available { "yes" } else { "no" },
            side.torrent_backend.as_deref().unwrap_or("none (magnet and .torrent will fail)")
        );
        checks.push((
            "tools",
            if side.torrent_backend.is_some() { Check::Info } else { Check::Warn },
            detail,
        ));

        // 5. The settings a bug report never mentions but which explain
        //    "it is slow" and "nothing starts".
        let mut bits = vec![match snap.user_speed_limit_bps {
            Some(bps) => format!("cap {}", human_bytes(bps) + "/s"),
            None => "no cap".to_string(),
        }];
        bits.push(format!(
            "{} at once, {} per host",
            snap.queue_config.max_concurrent_downloads, snap.queue_config.max_per_host
        ));
        if snap.queue_held {
            bits.push("queue held — nothing queued will start".to_string());
        }
        if snap.call_mode {
            bits.push("call mode on".to_string());
        }
        checks.push(("settings", Check::Info, bits.join(" · ")));
    }

    // 6. Somewhere to put it.
    match existing_ancestor(&download_dir) {
        Some(existing) => match fs2::available_space(&existing) {
            Ok(free) => {
                let total = fs2::total_space(&existing).unwrap_or(0);
                let detail = format!(
                    "{} free of {} at {}",
                    human_bytes(free),
                    human_bytes(total),
                    short_path(&download_dir)
                );
                checks.push(("disk", if free < 2_000_000_000 { Check::Warn } else { Check::Pass }, detail));
            }
            Err(e) => checks.push(("disk", Check::Fail, format!("space could not be read: {e}"))),
        },
        None => checks.push((
            "disk",
            Check::Fail,
            format!("no existing folder above {}", download_dir.display()),
        )),
    }

    match can_write(&download_dir) {
        Ok(_) => checks.push((
            "write",
            Check::Pass,
            format!("can create and remove files in {}", short_path(&download_dir)),
        )),
        Err(e) => checks.push(("write", Check::Fail, e)),
    }

    let fails = checks.iter().filter(|c| c.1 == Check::Fail).count();
    let warns = checks.iter().filter(|c| c.1 == Check::Warn).count();

    if json_out {
        let payload = json!({
            "version": env!("CARGO_PKG_VERSION"),
            "platform": format!("{} {}", std::env::consts::OS, std::env::consts::ARCH),
            "ok": fails == 0,
            "failed": fails,
            "warnings": warns,
            "checks": checks
                .iter()
                .map(|(name, status, detail)| json!({
                    "name": name,
                    "status": status.word(),
                    "detail": detail,
                }))
                .collect::<Vec<_>>(),
        });
        outln!("{}", serde_json::to_string(&payload).unwrap_or_default());
    } else {
        outln!(
            "kestrem doctor — KestremDM {} · {} {}",
            env!("CARGO_PKG_VERSION"),
            std::env::consts::OS,
            std::env::consts::ARCH
        );
        outln!("");
        let width = checks.iter().map(|(n, _, _)| n.len()).max().unwrap_or(6);
        for (name, status, detail) in &checks {
            // One table, one stream. Splitting failures onto stderr would put
            // them out of order as soon as anyone redirects a file.
            outln!("  {:<4}  {:<width$}  {detail}", status.label(), name, width = width);
        }
        outln!("");
        outln!(
            "{} failed, {} warning{}",
            fails,
            warns,
            if warns == 1 { "" } else { "s" }
        );
    }

    if fails > 0 { EXIT_FAILED } else { EXIT_OK }
}

#[tokio::main]
async fn main() {
    // Starts the timeline clock, so everything after this is measured from the
    // moment the process had its arguments rather than from its first socket.
    kestrem_engine::segment::seg_trace(|| "cli start".to_string());
    let args: Vec<String> = env::args().skip(1).collect();

    // Launched by the browser as the extension's native-messaging host.
    if native_host::is_native_host_invocation(&args) {
        std::process::exit(native_host::run_native_host());
    }

    let mut json_out = false;
    let mut daemon = false;
    let mut register = false;
    let mut port: u16 = 9421;
    let mut bind = "0.0.0.0".to_string();
    let mut positional: Vec<String> = Vec::new();
    let mut mirrors: Vec<String> = Vec::new();
    let mut proxy: Option<String> = None;
    let mut route: Option<String> = None;
    let mut check_route = false;
    let mut doctor = false;

    let mut i = 0;
    while i < args.len() {
        // Every branch below must consume its argument. One that forgets spins
        // here forever with no output — which is exactly what `--doctor` did on
        // its first build, so the loop now refuses instead of trusting.
        let before = i;
        match args[i].as_str() {
            "-h" | "--help" => usage(EXIT_OK),
            "-V" | "--version" => {
                outln!("kestrem {}", env!("CARGO_PKG_VERSION"));
                std::process::exit(EXIT_OK);
            }
            "--json" => {
                json_out = true;
                i += 1;
            }
            "--daemon" => {
                daemon = true;
                i += 1;
            }
            "--register-native-host" => {
                register = true;
                i += 1;
            }
            "--port" => {
                let Some(v) = args.get(i + 1) else {
                    die_usage("--port needs a number");
                };
                port = match v.parse() {
                    Ok(p) => p,
                    Err(_) => die_usage(&format!("--port is not a valid port: {v}")),
                };
                i += 2;
            }
            // Repeatable: `--mirror a --mirror b`. Workers use whichever URL is
            // healthy, so a dead mirror costs one retry instead of the download.
            "--mirror" => {
                let Some(v) = args.get(i + 1) else {
                    die_usage("--mirror needs a URL");
                };
                mirrors.push(v.clone());
                i += 2;
            }
            "--bind" => {
                let Some(v) = args.get(i + 1) else {
                    die_usage("--bind needs an address");
                };
                bind = v.clone();
                i += 2;
            }
            // One-shot only: the daemon keeps whatever the app has saved, because
            // a proxy set in the GUI must not be silently overridden by a flag
            // somebody typed weeks ago in a script.
            "--proxy" => {
                let Some(v) = args.get(i + 1) else {
                    die_usage("--proxy needs a URL (http://, https://, socks5://, socks5h://, or 'system')");
                };
                proxy = Some(v.clone());
                i += 2;
            }
            "--doctor" => {
                doctor = true;
                i += 1;
            }
            "--check-route" => {
                check_route = true;
                i += 1;
            }
            // This download only, independent of the saved setting: `direct` forces
            // no proxy even when Settings has one.
            "--route" => {
                let Some(v) = args.get(i + 1) else {
                    die_usage("--route needs a URL (or 'direct')");
                };
                route = Some(v.clone());
                i += 2;
            }
            other if other.starts_with('-') => {
                die_usage(&format!("unknown option: {other}"));
            }
            other => {
                positional.push(other.to_string());
                i += 1;
            }
        }
        if i == before {
            die_usage(&format!("{} was not consumed by any branch", args[i]));
        }
    }

    if register {
        let exe = match env::current_exe() {
            Ok(p) => p,
            Err(e) => {
                errln!("kestrem: cannot resolve current executable: {e}");
                std::process::exit(EXIT_FAILED);
            }
        };
        let results = native_host::register_native_host(&exe);
        if results.is_empty() {
            errln!("No supported browsers found (Chrome, Chromium, Brave, Edge, Arc, Vivaldi).");
            std::process::exit(EXIT_FAILED);
        }
        let mut failed = false;
        for r in results {
            if r.ok {
                outln!("✓ {:<12} {}", r.browser, r.location);
            } else {
                failed = true;
                outln!(
                    "✗ {:<12} {} ({})",
                    r.browser,
                    r.location,
                    r.error.unwrap_or_default()
                );
            }
        }
        outln!(
            "Allowed extension IDs: {}",
            native_host::ALLOWED_EXTENSION_IDS.join(", ")
        );
        std::process::exit(if failed { EXIT_FAILED } else { EXIT_OK });
    }

    if daemon {
        // The daemon is the app without a window: it keeps the same preferences.
        // A one-shot download below deliberately does not.
        let engine = match default_db_path()
            .map(|p| DownloadEngine::with_saved_settings(p, None))
            .unwrap_or_else(|| DownloadEngine::new(None, None))
        {
            Ok(e) => e,
            Err(e) => {
                errln!("kestrem: failed to initialize the daemon: {e}");
                std::process::exit(EXIT_FAILED);
            }
        };
        let snap = engine.snapshot().await;
        spawn_daemon_server(engine.clone(), bind.clone(), port, snap.bridge_token.clone());

        if json_out {
            outln!(
                "{}",
                json!({
                    "event": "daemon",
                    "url": format!("http://{bind}:{port}/"),
                    "local_url": format!("http://127.0.0.1:{port}/"),
                    "token": snap.bridge_token,
                })
            );
        } else {
            outln!("KestremDM Headless Daemon listening on http://{bind}:{port}");
            outln!("Remote Web Console: http://127.0.0.1:{port}/");
            outln!("Auth Token (X-Kestrem-Token): {}", snap.bridge_token);
        }

        let _ = tokio::signal::ctrl_c().await;
        if !json_out {
            outln!("\nShutting down KestremDM daemon...");
        }
        return;
    }

    if doctor {
        let code = run_doctor(route.as_deref().or(proxy.as_deref()), json_out).await;
        std::process::exit(code);
    }

    // One request, then exit: the answer to "is my proxy actually working"
    // without starting a download that fails twenty seconds later.
    if check_route {
        let engine = match DownloadEngine::with_saved_settings(
            default_db_path().unwrap_or_else(|| std::path::PathBuf::from("kestremdm.sqlite")),
            None,
        ) {
            Ok(e) => e,
            Err(e) => {
                errln!("kestrem: failed to initialize the engine: {e}");
                std::process::exit(EXIT_FAILED);
            }
        };
        // `--route` wins over `--proxy`, and both win over the saved setting.
        let wanted = route.as_deref().or(proxy.as_deref());
        let result = engine.test_route(wanted).await;
        if json_out {
            outln!("{}", serde_json::to_string(&result).unwrap_or_default());
        } else {
            outln!("Route: {}", result.via);
            match (result.ok, result.status) {
                (true, Some(code)) => outln!(
                    "Test: HTTP {code} in {} ms via {}",
                    result.ms,
                    result.target
                ),
                (true, None) => outln!("Test: answered in {} ms via {}", result.ms, result.target),
                (false, _) => errln!(
                    "Test: FAILED after {} ms — {}",
                    result.ms,
                    result.error.as_deref().unwrap_or("no reason given")
                ),
            }
        }
        std::process::exit(if result.ok { EXIT_OK } else { EXIT_FAILED });
    }

    if positional.is_empty() {
        die_usage("no URL given");
    }

    let url = positional[0].clone();
    let segments = match positional.get(1) {
        Some(raw) => match raw.parse::<usize>() {
            Ok(n) if (1..=32).contains(&n) => n,
            _ => die_usage(&format!("segments must be a whole number from 1 to 32, got {raw}")),
        },
        None => 16,
    };
    let destination_dir = positional.get(2).map(PathBuf::from);

    // The same database the desktop app and the daemon use: a killed download
    // leaves its offsets there, and the next run picks them up.
    let engine = match DownloadEngine::new(default_db_path(), destination_dir.clone()) {
        Ok(e) => e,
        Err(e) => {
            errln!("kestrem: failed to initialize the engine: {e}");
            std::process::exit(EXIT_FAILED);
        }
    };

    if let Some(p) = proxy.clone() {
        if let Err(e) = engine.set_proxy(Some(p.clone())).await {
            errln!("kestrem: {e}");
            std::process::exit(EXIT_USAGE);
        }
        // The engine drops a value it cannot use and falls back to the system
        // setting. On the command line that would look like the flag worked, so
        // say so instead of quietly downloading direct.
        if engine.proxy().await.is_none() {
            die_usage(&format!(
                "--proxy {p} is not a URL the engine can use (http://, https://, socks5://, socks5h://, or 'system')"
            ));
        }
    }

    // A per-download route wins over the setting, so say that instead of printing
    // the setting and leaving the reader to wonder which one is in force.
    if !json_out {
        if let Some(r) = route.as_deref() {
            let shown = if r.eq_ignore_ascii_case("direct") {
                "direct (no proxy), for this download only".to_string()
            } else {
                format!("{r}, for this download only")
            };
            errln!("Route: {shown}");
        }
    }

    // Say what "system" resolved to. Without this the flag looks like it worked
    // whether or not the machine had anything configured.
    if !json_out {
        let detected = kestrem_engine::sysproxy::detect();
        if route.is_some() {
            // Already reported above.
        } else {
        match (engine.proxy().await.as_deref(), detected.url.as_deref()) {
            (Some(explicit), _) if explicit != "system" => {}
            (_, Some(url)) => errln!("Route: {url} ({})", detected.source),
            (_, None) if detected.pac.is_some() => errln!(
                "Route: direct — a proxy auto-config file is set ({}) and cannot be executed",
                detected.pac.as_deref().unwrap_or_default()
            ),
            _ => errln!("Route: direct — no proxy in the system settings or environment"),
        }
        }
    }

    if !json_out {
        errln!("Probing {url}...");
    }

    let task = match engine
        .add_download(AddDownloadRequest {
            url,
            mirrors,
            destination_dir,
            filename: None,
            segments: Some(segments),
            expected_sha256: None,
            headers: HashMap::new(),
            format_id: None,
            proxy: route.clone(),
            stream: false,
        })
        .await
    {
        Ok(t) => t,
        Err(e) => {
            if json_out {
                outln!("{}", json!({ "event": "failed", "error": e }));
            } else {
                errln!("Error: {e}");
            }
            std::process::exit(EXIT_FAILED);
        }
    };

    let resumed_from = task.downloaded_bytes;
    if resumed_from > 0 && !json_out {
        let pct = task
            .total_bytes
            .filter(|t| *t > 0)
            .map(|t| resumed_from as f64 * 100.0 / t as f64)
            .unwrap_or(0.0);
        errln!(
            "Resuming at {:.1}% ({:.1} MiB already on disk)",
            pct,
            resumed_from as f64 / 1_048_576.0
        );
    }

    if json_out {
        outln!(
            "{}",
            json!({
                "event": "started",
                "resumed_bytes": resumed_from,
                "filename": task.filename,
                "destination": task.destination.display().to_string(),
                "segments": task.segments.len(),
                "resumable": task.resumable,
                "total_bytes": task.total_bytes,
            })
        );
    } else {
        outln!(
            "Downloading {} -> {} ({} segments, resumable={})",
            task.filename,
            task.destination.display(),
            task.segments.len(),
            task.resumable
        );
    }

    // A pipe is not a terminal: newline-separated updates beat thousands of \r frames.
    let interactive = std::io::stdout().is_terminal();
    let mut last_emit = Instant::now() - Duration::from_secs(1);

    let mut rx = engine.subscribe_telemetry();
    while let Ok(snap) = rx.recv().await {
        let Some(t) = snap.downloads.iter().find(|d| d.id == task.id) else {
            continue;
        };
        let done_mb = t.downloaded_bytes as f64 / (1024.0 * 1024.0);
        let total_str = t
            .total_bytes
            .map(|b| format!("{:.2} MB", b as f64 / (1024.0 * 1024.0)))
            .unwrap_or_else(|| "?".into());
        let speed_mb = t.speed_bps as f64 / (1024.0 * 1024.0);
        let stolen = t.segments.iter().filter(|s| s.stolen).count();
        let pct = t.total_bytes.filter(|b| *b > 0).map(|b| {
            ((t.downloaded_bytes as f64 / b as f64) * 100.0).clamp(0.0, 100.0)
        });

        if json_out {
            if should_emit_json(&mut last_emit, t.status) {
                outln!(
                    "{}",
                    json!({
                        "event": "progress",
                        "status": t.status,
                        "downloaded_bytes": t.downloaded_bytes,
                        "total_bytes": t.total_bytes,
                        "speed_bps": t.speed_bps,
                        "percent": pct,
                        "segments": t.segments.len(),
                        "stolen": stolen,
                    })
                );
            }
        } else if interactive {
            print!(
                "\r[{:?}] {:.2} MB / {} | {:.2} MB/s | {} segs ({} stolen)   ",
                t.status,
                done_mb,
                total_str,
                speed_mb,
                t.segments.len(),
                stolen
            );
            use std::io::Write;
            let _ = std::io::stdout().flush();
        } else if should_emit_json(&mut last_emit, t.status) {
            outln!(
                "[{:?}] {:.2} MB / {} | {:.2} MB/s | {} segs ({} stolen)",
                t.status,
                done_mb,
                total_str,
                speed_mb,
                t.segments.len(),
                stolen
            );
        }

        match t.status {
            DownloadStatus::Completed => {
                // The file is ready before its checksum is; this process prints both.
                let sha256 = match &t.sha256 {
                    Some(s) => Some(s.clone()),
                    None => engine.final_checksum(&t.id).await,
                };
                let sha = sha256.as_deref().unwrap_or("n/a");
                if json_out {
                    outln!(
                        "{}",
                        json!({
                            "event": "completed",
                            "path": t.destination.display().to_string(),
                            "sha256": sha256,
                        })
                    );
                } else {
                    outln!("\nDone! SHA-256: {sha}");
                }
                kestrem_engine::segment::seg_trace(|| "status completed".to_string());
                std::process::exit(EXIT_OK);
            }
            DownloadStatus::Failed => {
                let err = t.error.as_deref().unwrap_or("unknown");
                if json_out {
                    outln!("{}", json!({ "event": "failed", "error": err }));
                } else {
                    errln!("\nFailed: {err}");
                }
                std::process::exit(EXIT_FAILED);
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bytes_are_rounded_the_way_a_report_reads() {
        assert_eq!(human_bytes(0), "0 B");
        assert_eq!(human_bytes(999), "999 B");
        assert_eq!(human_bytes(1000), "1.0 KB");
        assert_eq!(human_bytes(15_000_000), "15.0 MB");
        assert_eq!(human_bytes(225_200_000_000), "225.2 GB");
    }

    /// A bug report's paths are long enough that the useful half falls off the
    /// right edge; `~` buys back eleven characters per line.
    #[test]
    fn home_is_written_as_a_tilde() {
        let home = dirs::home_dir().expect("a machine running tests has a home");
        assert_eq!(short_path(&home.join("Downloads")), "~/Downloads");
        // A path outside the home folder is shown as it is, not mangled.
        assert_eq!(short_path(std::path::Path::new("/var/tmp")), "/var/tmp");
    }

    /// Writing a probe file and removing it is the whole point: `available_space`
    /// answering does not mean the folder accepts a create.
    #[test]
    fn write_probe_leaves_nothing_behind() {
        let dir = std::env::temp_dir().join(format!("kestrem-doctor-{}", std::process::id()));
        can_write(&dir).expect("temp dir must be writable");
        let leftovers: Vec<_> = std::fs::read_dir(&dir)
            .expect("probe dir")
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().starts_with(".kestrem-doctor-"))
            .collect();
        assert!(leftovers.is_empty(), "the probe must clean up after itself");
        let _ = std::fs::remove_dir(&dir);
    }
}
