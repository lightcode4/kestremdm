use std::collections::HashMap;
use std::env;
use std::path::PathBuf;
use vortex_engine::bridge::spawn_daemon_server;
use vortex_engine::models::{AddDownloadRequest, DownloadStatus};
use vortex_engine::DownloadEngine;

#[tokio::main]
async fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.is_empty() {
        eprintln!("Usage:");
        eprintln!("  kestrem <url> [segments] [output_dir]");
        eprintln!("  kestrem --daemon [--port 9421] [--bind 0.0.0.0]");
        std::process::exit(1);
    }

    if args[0] == "--daemon" {
        let mut port: u16 = 9421;
        let mut bind = "0.0.0.0".to_string();
        let mut i = 1;
        while i < args.len() {
            if args[i] == "--port" && i + 1 < args.len() {
                port = args[i + 1].parse().unwrap_or(9421);
                i += 2;
            } else if args[i] == "--bind" && i + 1 < args.len() {
                bind = args[i + 1].clone();
                i += 2;
            } else {
                i += 1;
            }
        }

        let data_dir = dirs::data_local_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join("kestremdm");
        let db_path = data_dir.join("kestremdm.sqlite");
        let engine = DownloadEngine::new(Some(db_path), None)
            .expect("Failed to initialize KestremDM daemon");
        let snap = engine.snapshot().await;
        spawn_daemon_server(engine.clone(), bind.clone(), port, snap.bridge_token.clone());

        println!("KestremDM Headless Daemon listening on http://{bind}:{port}");
        println!("Remote Web Console: http://127.0.0.1:{port}/");
        println!("Auth Token (X-Kestrem-Token): {}", snap.bridge_token);
        let _ = tokio::signal::ctrl_c().await;
        println!("\nShutting down KestremDM daemon...");
        return;
    }

    let url = args[0].clone();
    let segments = args.get(1).and_then(|s| s.parse::<usize>().ok()).unwrap_or(16);
    let destination_dir = args.get(2).map(PathBuf::from);

    let engine = DownloadEngine::new(None, destination_dir.clone())
        .expect("Failed to initialize KestremDM engine");

    println!("Probing {url}...");
    let task = match engine
        .add_download(AddDownloadRequest {
            url,
            mirrors: Vec::new(),
            destination_dir,
            filename: None,
            segments: Some(segments),
            expected_sha256: None,
            headers: HashMap::new(),
            format_id: None,
            stream: false,
        })
        .await
    {
        Ok(t) => t,
        Err(e) => {
            eprintln!("Error: {e}");
            std::process::exit(1);
        }
    };

    println!(
        "Downloading {} -> {} ({} segments, resumable={})",
        task.filename,
        task.destination.display(),
        task.segments.len(),
        task.resumable
    );

    let mut rx = engine.subscribe_telemetry();
    while let Ok(snap) = rx.recv().await {
        if let Some(t) = snap.downloads.iter().find(|d| d.id == task.id) {
            let speed_mb = t.speed_bps as f64 / (1024.0 * 1024.0);
            let done_mb = t.downloaded_bytes as f64 / (1024.0 * 1024.0);
            let total_str = t
                .total_bytes
                .map(|b| format!("{:.2} MB", b as f64 / (1024.0 * 1024.0)))
                .unwrap_or_else(|| "?".into());

            print!(
                "\r[{:?}] {:.2} MB / {} | {:.2} MB/s | {} segs ({} stolen)   ",
                t.status,
                done_mb,
                total_str,
                speed_mb,
                t.segments.len(),
                t.segments.iter().filter(|s| s.stolen).count()
            );

            if t.status == DownloadStatus::Completed {
                println!(
                    "\nDone! SHA-256: {}",
                    t.sha256.as_deref().unwrap_or("n/a")
                );
                break;
            }
            if t.status == DownloadStatus::Failed {
                eprintln!("\nFailed: {}", t.error.as_deref().unwrap_or("unknown"));
                std::process::exit(1);
            }
        }
    }
}
