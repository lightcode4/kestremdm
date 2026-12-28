#[cfg(target_os = "macos")]
mod panel;

use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{Emitter, Manager, State};
use kestrem_engine::grabber::GrabbedLink;
use kestrem_engine::models::{
    AddDownloadRequest, DownloadTask, QueueConfig, SidecarStatus, StreamProbeResult,
    TelemetrySnapshot, UrlProbeResult,
};
use kestrem_engine::rss::RssFeed;
use kestrem_engine::rules::RoutingRule;
use kestrem_engine::updater::UpdateCheckResult;
use kestrem_engine::DownloadEngine;

struct AppState {
    engine: DownloadEngine,
}

#[tauri::command]
async fn get_snapshot(state: State<'_, AppState>) -> Result<TelemetrySnapshot, String> {
    Ok(state.engine.snapshot().await)
}

#[tauri::command]
async fn probe_url(state: State<'_, AppState>, url: String) -> Result<UrlProbeResult, String> {
    state.engine.probe(&url).await
}

#[tauri::command]
async fn probe_stream(
    state: State<'_, AppState>,
    url: String,
) -> Result<StreamProbeResult, String> {
    state.engine.probe_stream(&url).await
}

/// Free and total space on the volume a download would land on.
///
/// The path may not exist yet (a routing rule can point at a folder the user has
/// not created), so it walks up to the first ancestor that does before asking.
#[derive(serde::Serialize)]
struct DiskUsage {
    free: u64,
    total: u64,
    path: String,
}

#[tauri::command]
fn disk_usage(path: Option<String>) -> Result<DiskUsage, String> {
    let wanted = match path {
        Some(p) if !p.trim().is_empty() => std::path::PathBuf::from(p),
        _ => dirs::download_dir().ok_or("No download directory on this system")?,
    };
    let mut probe = wanted.clone();
    loop {
        if probe.exists() {
            break;
        }
        match probe.parent() {
            Some(parent) => probe = parent.to_path_buf(),
            None => return Err(format!("No existing folder above {}", wanted.display())),
        }
    }
    let free = fs2::available_space(&probe).map_err(|e| format!("Space check failed: {e}"))?;
    let total = fs2::total_space(&probe).map_err(|e| format!("Capacity check failed: {e}"))?;
    Ok(DiskUsage {
        free,
        total,
        path: wanted.to_string_lossy().into_owned(),
    })
}

#[tauri::command]
fn get_sidecar_status(state: State<'_, AppState>) -> SidecarStatus {
    state.engine.sidecar_status()
}

#[tauri::command]
async fn add_download(
    state: State<'_, AppState>,
    req: AddDownloadRequest,
) -> Result<DownloadTask, String> {
    state.engine.add_download(req).await
}

#[tauri::command]
async fn pause_download(state: State<'_, AppState>, id: String) -> Result<(), String> {
    state.engine.pause(&id).await
}

#[tauri::command]
async fn resume_download(state: State<'_, AppState>, id: String) -> Result<(), String> {
    state.engine.resume(&id).await
}

/// One real request through a route: the answer to "is this proxy working"
/// without starting a download that fails later.
#[tauri::command]
async fn test_route(
    state: State<'_, AppState>,
    proxy: Option<String>,
) -> Result<kestrem_engine::RouteTest, String> {
    Ok(state.engine.test_route(proxy.as_deref()).await)
}

/// Change a download's route. Refused while it is transferring: the segments in
/// flight already hold a client for the old route.
#[tauri::command]
async fn set_task_route(
    state: State<'_, AppState>,
    id: String,
    proxy: Option<String>,
) -> Result<Option<String>, String> {
    state.engine.reroute(&id, proxy.as_deref()).await
}

#[tauri::command]
async fn remove_download(state: State<'_, AppState>, id: String) -> Result<(), String> {
    state.engine.remove(&id).await
}

#[tauri::command]
async fn refresh_download_url(
    state: State<'_, AppState>,
    id: String,
    new_url: String,
) -> Result<(), String> {
    state.engine.refresh_url(&id, new_url).await
}

#[tauri::command]
fn reveal_in_folder(path: String) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open")
            .args(["-R", &path])
            .spawn()
            .map_err(|e| format!("Failed to open Finder: {e}"))?;
    }
    #[cfg(target_os = "windows")]
    {
        std::process::Command::new("explorer")
            .args(["/select,", &path])
            .spawn()
            .map_err(|e| format!("Failed to open Explorer: {e}"))?;
    }
    #[cfg(target_os = "linux")]
    {
        let parent = std::path::Path::new(&path)
            .parent()
            .map(|p| p.to_string_lossy().to_string())
            .unwrap_or(path);
        std::process::Command::new("xdg-open")
            .arg(&parent)
            .spawn()
            .map_err(|e| format!("Failed to open file manager: {e}"))?;
    }
    Ok(())
}

#[tauri::command]
fn open_file(path: String) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open")
            .arg(&path)
            .spawn()
            .map_err(|e| format!("Failed to open file: {e}"))?;
    }
    #[cfg(target_os = "windows")]
    {
        std::process::Command::new("cmd")
            .args(["/C", "start", "", &path])
            .spawn()
            .map_err(|e| format!("Failed to open file: {e}"))?;
    }
    #[cfg(target_os = "linux")]
    {
        std::process::Command::new("xdg-open")
            .arg(&path)
            .spawn()
            .map_err(|e| format!("Failed to open file: {e}"))?;
    }
    Ok(())
}

fn send_completion_notification(filename: &str) {
    let safe_name = filename.replace('"', "'");
    #[cfg(target_os = "macos")]
    {
        let script = format!(
            "display notification \"{safe_name}\" with title \"KestremDM — Download Complete\""
        );
        let _ = std::process::Command::new("osascript")
            .args(["-e", &script])
            .spawn();
    }
    #[cfg(target_os = "linux")]
    {
        let _ = std::process::Command::new("notify-send")
            .args(["KestremDM — Download Complete", &safe_name])
            .spawn();
    }
}

#[tauri::command]
async fn pause_all(state: State<'_, AppState>) -> Result<(), String> {
    state.engine.pause_all().await;
    Ok(())
}

#[tauri::command]
async fn set_call_mode(state: State<'_, AppState>, enabled: bool) -> Result<(), String> {
    state.engine.set_call_mode(enabled);
    Ok(())
}

/// User bandwidth cap in bytes/second; `None` or 0 removes it.
#[tauri::command]
async fn set_speed_limit(state: State<'_, AppState>, bps: Option<u64>) -> Result<(), String> {
    state.engine.set_speed_limit_bps(bps.filter(|v| *v > 0)).await
}

#[tauri::command]
async fn set_proxy(state: State<'_, AppState>, proxy: Option<String>) -> Result<(), String> {
    state.engine.set_proxy(proxy).await
}

/// One object rather than two positional args: a nested struct cannot be mistaken
/// for the wrong argument when the two names have different letter cases.
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct StreamOptions {
    cookie_browser: Option<String>,
    playlist: bool,
}

#[tauri::command]
async fn set_stream_options(state: State<'_, AppState>, options: StreamOptions) -> Result<(), String> {
    state
        .engine
        .set_stream_options(options.cookie_browser, options.playlist)
        .await
}

/// What "system" currently resolves to. Read-only: Settings shows this so the
/// word stops being a promise with no answer behind it.
#[tauri::command]
async fn detect_system_proxy() -> kestrem_engine::sysproxy::SystemProxy {
    kestrem_engine::sysproxy::detect()
}

#[tauri::command]
async fn set_auto_call_mode(state: State<'_, AppState>, enabled: bool) -> Result<(), String> {
    state.engine.set_auto_call_mode(enabled).await
}

#[tauri::command]
async fn set_queue_held(state: State<'_, AppState>, held: bool) -> Result<(), String> {
    state.engine.set_queue_held(held).await
}

#[tauri::command]
async fn check_duplicate(
    state: State<'_, AppState>,
    url: String,
) -> Result<Option<DownloadTask>, String> {
    Ok(state.engine.check_duplicate(&url).await)
}

#[tauri::command]
async fn get_rules(state: State<'_, AppState>) -> Result<Vec<RoutingRule>, String> {
    Ok(state.engine.get_rules().await)
}

#[tauri::command]
async fn save_rules(state: State<'_, AppState>, rules: Vec<RoutingRule>) -> Result<(), String> {
    state.engine.save_rules(rules).await
}

#[tauri::command]
async fn get_queue_config(state: State<'_, AppState>) -> Result<QueueConfig, String> {
    Ok(state.engine.get_queue_config().await)
}

#[tauri::command]
async fn set_queue_config(state: State<'_, AppState>, config: QueueConfig) -> Result<(), String> {
    state.engine.set_queue_config(config).await
}

#[tauri::command]
fn expand_batch(state: State<'_, AppState>, input: String) -> Vec<String> {
    state.engine.expand_batch(&input)
}

#[tauri::command]
async fn add_batch_downloads(
    state: State<'_, AppState>,
    urls: Vec<String>,
    segments: Option<usize>,
) -> Result<usize, String> {
    let results = state.engine.add_batch_downloads(urls, segments).await;
    let ok_count = results.iter().filter(|r| r.is_ok()).count();
    Ok(ok_count)
}

#[tauri::command]
async fn grab_page_links(
    state: State<'_, AppState>,
    page_url: String,
) -> Result<Vec<GrabbedLink>, String> {
    state.engine.grab_page_links(&page_url).await
}

#[tauri::command]
async fn check_update(state: State<'_, AppState>) -> Result<UpdateCheckResult, String> {
    state.engine.check_update().await
}

#[tauri::command]
async fn save_rss_feeds(state: State<'_, AppState>, feeds: Vec<RssFeed>) -> Result<(), String> {
    state.engine.save_rss_feeds(feeds).await
}

#[tauri::command]
async fn poll_rss_feeds(state: State<'_, AppState>) -> Result<usize, String> {
    Ok(state.engine.poll_rss_feeds().await)
}

/// Close the menu bar drop-down (Escape, or after it handed over to something else).
#[tauri::command]
#[cfg_attr(not(target_os = "macos"), allow(unused_variables))]
fn panel_close(app: tauri::AppHandle) {
    #[cfg(target_os = "macos")]
    panel::close(&app);
}

#[tauri::command]
#[cfg_attr(not(target_os = "macos"), allow(unused_variables))]
fn panel_fit(app: tauri::AppHandle, height: f64) {
    #[cfg(target_os = "macos")]
    panel::fit(&app, height);
}

/// Show the main window from the drop-down. With a link, it opens the Add sheet on it:
/// a video needs its quality chosen, which the drop-down has no room for.
#[tauri::command]
fn open_main(app: tauri::AppHandle, add_url: Option<String>) {
    #[cfg(target_os = "macos")]
    panel::close(&app);
    if let Some(win) = app.get_webview_window("main") {
        let _ = win.unminimize();
        let _ = win.show();
        let _ = win.set_focus();
        if let Some(url) = add_url {
            let _ = app.emit_to("main", "main:add", url);
        }
    }
}

#[tauri::command]
fn quit_app(app: tauri::AppHandle) {
    app.exit(0);
}

/// Bring the main window up the size a download manager is worth: a list you glance at,
/// not a canvas you live in. Called on first launch and again whenever a second launch
/// asks the running instance to show itself.
///
/// Windows only needs the correction, and every fact below was measured on this box at
/// 150% scaling on a 2560x1600 panel:
///   * the configured size came up MAXIMIZED — `is_maximized()` true inside `setup`,
///     outer 2582x1550 device px — so the geometry has to be applied after un-maximizing,
///     not left to tauri.conf;
///   * `set_size(LogicalSize)` lands 1:1 as device pixels here (asked 1120x660, got
///     1135x697 outer), so the target is computed in device pixels from the monitor;
///   * `show()` alone on a window that was hidden in the tray came back at 1721x1033 at
///     -7,-7 — the maximized placement Win32 remembers from creation — which is why this
///     runs after `show()` too, and not only in `setup`.
fn open_compact(win: &tauri::WebviewWindow) {
    let _ = win.unminimize();
    let _ = win.show();
    #[cfg(target_os = "windows")]
    {
        let _ = win.unmaximize();
        if let Ok(Some(mon)) = win.current_monitor() {
            let size = mon.size();
            let w = (size.width as f64 * 0.66).round() as u32;
            let h = (size.height as f64 * 0.62).round() as u32;
            let _ = win.set_size(tauri::PhysicalSize::new(w, h));
        }
        let _ = win.center();
    }
    let _ = win.set_focus();
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let data_dir = dirs::data_local_dir()
        .unwrap_or_else(|| std::path::PathBuf::from("."))
        .join("kestremdm");
    let db_path = data_dir.join("kestremdm.sqlite");

    let engine = DownloadEngine::with_saved_settings(db_path, None)
        .expect("Failed to initialize KestremDM engine");

    let setup_engine = engine.clone();

    tauri::Builder::default()
        // Must be the first plugin: it decides whether this process is the instance at all.
        // A second launch is refused and instead shown the window that is already running —
        // otherwise a tray-hidden manager starts a second engine over the same database and
        // only the first one owns the extension bridge.
        .plugin(tauri_plugin_single_instance::init(|app, _argv, _cwd| {
            if let Some(win) = app.get_webview_window("main") {
                open_compact(&win);
            }
        }))
        .manage(AppState { engine })
        .setup(move |app| {
            // 1. Start engine scheduler/telemetry loop + localhost browser-extension bridge (:9420)
            let bg_engine = setup_engine.clone();
            tauri::async_runtime::spawn(async move {
                bg_engine.start_background_loops();
                bg_engine.start_extension_bridge();
            });

            // Register this executable as the browser extension's native-messaging host so the
            // extension pairs automatically (no token paste). Idempotent; runs off the UI thread.
            std::thread::spawn(|| {
                if let Ok(exe) = std::env::current_exe() {
                    for r in kestrem_engine::native_host::register_native_host(&exe) {
                        if !r.ok {
                            eprintln!(
                                "[KestremDM] native host registration failed for {}: {}",
                                r.browser,
                                r.error.unwrap_or_default()
                            );
                        }
                    }
                }
            });

            // 1b. Open compact — see `open_compact`, which the single-instance callback shares
            // so a relaunch from the tray lands at the same size instead of the remembered
            // maximized placement.
            if let Some(win) = app.get_webview_window("main") {
                open_compact(&win);
            }

            // 2. Build native Menubar / System Tray icon + menu
            // A downloader that dies when its window closes is a downloader that cannot
            // finish a download the user walked away from. Close hides the window and
            // leaves the engine running; quitting is the tray's Quit, or ⌘Q.
            if let Some(win) = app.get_webview_window("main") {
                let hide_me = win.clone();
                win.on_window_event(move |event| {
                    if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                        api.prevent_close();
                        let _ = hide_me.hide();
                    }
                });
            }
            let show_i = MenuItem::with_id(app, "show", "Show KestremDM", true, None::<&str>)?;
            let call_i = MenuItem::with_id(
                app,
                "call_mode",
                "Toggle Call Mode (15 MB/s Cap)",
                true,
                None::<&str>,
            )?;
            let pause_i =
                MenuItem::with_id(app, "pause_all", "Pause All Downloads", true, None::<&str>)?;
            let quit_i = MenuItem::with_id(app, "quit", "Quit KestremDM", true, None::<&str>)?;
            let menu = Menu::with_items(app, &[&show_i, &call_i, &pause_i, &quit_i])?;

            let menu_engine = setup_engine.clone();
            let mut tray_builder = TrayIconBuilder::with_id("kestremdm-tray")
                .menu(&menu)
                .tooltip("KestremDM — Idle")
                .on_menu_event(move |app_handle, event| match event.id.as_ref() {
                    "show" => {
                        if let Some(win) = app_handle.get_webview_window("main") {
                            let _ = win.show();
                            let _ = win.set_focus();
                        }
                    }
                    "call_mode" => {
                        let eng = menu_engine.clone();
                        tauri::async_runtime::spawn(async move {
                            let current = eng.snapshot().await.call_mode;
                            eng.set_call_mode(!current);
                        });
                    }
                    "pause_all" => {
                        let eng = menu_engine.clone();
                        tauri::async_runtime::spawn(async move {
                            eng.pause_all().await;
                        });
                    }
                    "quit" => {
                        app_handle.exit(0);
                    }
                    _ => {}
                })
                .on_tray_icon_event(|tray, event| {
                    if let TrayIconEvent::Click {
                        button: MouseButton::Left,
                        button_state: MouseButtonState::Up,
                        rect: _rect,
                        ..
                    } = event
                    {
                        let app_handle = tray.app_handle();
                        #[cfg(target_os = "macos")]
                        panel::toggle(app_handle, _rect);
                        #[cfg(not(target_os = "macos"))]
                        if let Some(win) = app_handle.get_webview_window("main") {
                            if win.is_visible().unwrap_or(false) {
                                let _ = win.hide();
                            } else {
                                let _ = win.show();
                                let _ = win.set_focus();
                            }
                        }
                    }
                });

            // The tray is where the app lives once its window is closed, so it needs a bitmap on
            // every platform. `default_window_icon()` only returns something when the config gives
            // the window its own icon, which this app does not — on Windows that produced a tray
            // entry that existed as a window but drew nothing in the notification area. The
            // bundle's own PNG is embedded as the fallback, measured at 32px so 100–200% scaling
            // has real pixels instead of an upscaled one.
            let tray_icon = app.default_window_icon().cloned().or_else(|| {
                tauri::image::Image::from_bytes(include_bytes!("../icons/32x32.png"))
                    .map_err(|e| eprintln!("[KestremDM] tray icon decode failed: {e}"))
                    .ok()
            });
            if let Some(icon) = tray_icon {
                tray_builder = tray_builder.icon(icon);
            }
            // A left click on a tray icon means "show me the window" on Windows and "show me the
            // drop-down" on macOS, not "open a menu"; the menu stays on right click.
            #[cfg(target_os = "macos")]
            panel::create(app.handle())?;
            #[cfg(any(target_os = "windows", target_os = "macos"))]
            {
                tray_builder = tray_builder.show_menu_on_left_click(false);
            }
            let tray = tray_builder.build(app)?;

            // 3. Stream live telemetry to React UI + update Tray tooltip/title + OS completion alerts
            let handle = app.handle().clone();
            let mut rx = setup_engine.subscribe_telemetry();
            tauri::async_runtime::spawn(async move {
                let mut completed_ids: std::collections::HashSet<String> =
                    std::collections::HashSet::new();
                let mut initialized = false;
                while let Ok(snapshot) = rx.recv().await {
                    let _ = handle.emit("telemetry:update", &snapshot);

                    for d in &snapshot.downloads {
                        if d.status == kestrem_engine::models::DownloadStatus::Completed {
                            if initialized && !completed_ids.contains(&d.id) {
                                send_completion_notification(&d.filename);
                            }
                            completed_ids.insert(d.id.clone());
                        }
                    }
                    initialized = true;

                    let mb_s = snapshot.total_speed_bps as f64 / (1024.0 * 1024.0);
                    let tip = if snapshot.active_downloads > 0 {
                        format!(
                            "KestremDM — {:.1} MB/s ({} active{})",
                            mb_s,
                            snapshot.active_downloads,
                            if snapshot.call_mode { " · CALL MODE" } else { "" }
                        )
                    } else {
                        "KestremDM — Idle".to_string()
                    };
                    let _ = tray.set_tooltip(Some(&tip));
                    #[cfg(target_os = "macos")]
                    {
                        let title = if snapshot.active_downloads > 0 {
                            format!("{:.1} MB/s", mb_s)
                        } else {
                            String::new()
                        };
                        let _ = tray.set_title(Some(&title));
                    }
                }
            });

            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            get_snapshot,
            probe_url,
            probe_stream,
            get_sidecar_status,
            disk_usage,
            add_download,
            pause_download,
            resume_download,
            remove_download,
            refresh_download_url,
            reveal_in_folder,
            open_file,
            pause_all,
            set_call_mode,
            set_auto_call_mode,
            set_proxy,
            set_stream_options,
            detect_system_proxy,
            set_task_route,
            test_route,
            set_queue_held,
            set_speed_limit,
            check_duplicate,
            get_rules,
            save_rules,
            get_queue_config,
            set_queue_config,
            expand_batch,
            add_batch_downloads,
            grab_page_links,
            check_update,
            save_rss_feeds,
            poll_rss_feeds,
            panel_close,
            panel_fit,
            open_main,
            quit_app
        ])
        .build(tauri::generate_context!())
        .expect("error while building KestremDM")
        .run(|_app, _event| {
            #[cfg(target_os = "macos")]
            if let tauri::RunEvent::Reopen { .. } = _event {
                reopen_window(_app);
            }
        });
}

/// Clicking the dock icon after the window was hidden brings it back, the way a
/// background app is expected to behave. Kept next to `run` because it is the
/// other half of the close-hides-instead-of-quits rule.
#[cfg(target_os = "macos")]
fn reopen_window(app: &tauri::AppHandle) {
    if let Some(win) = app.get_webview_window("main") {
        let _ = win.show();
        let _ = win.set_focus();
    }
}
