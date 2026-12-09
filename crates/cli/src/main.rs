use std::collections::HashMap;
use std::env;
use std::path::PathBuf;
use vortex_engine::models::{AddDownloadRequest, DownloadStatus};
use vortex_engine::DownloadEngine;

#[tokio::main]
async fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.is_empty() {
        eprintln!("Usage: kestrem <url> [segments] [output_dir]");
        std::process::exit(1);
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
            destination_dir,
            filename: None,
            segments: Some(segments),
            expected_sha256: None,
            headers: HashMap::new(),
            format_id: None,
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
