//! Keeps the library current: scans every source at start, on request and on
//! a schedule, then probes new files a few at a time.

use std::sync::Arc;
use std::time::Duration;

use rpimc_library::{Library, Source, SourceKind};
use rpimc_server::Event;
use tokio::sync::{Semaphore, broadcast, mpsc};
use tokio::task::JoinSet;
use tracing::{info, warn};

pub struct Task {
    pub library: Arc<Library>,
    pub events: broadcast::Sender<Event>,
    pub rescan: mpsc::Receiver<()>,
    pub every: Duration,
    pub probe_jobs: usize,
    pub ffprobe: String,
    /// Tells the scraper new films may be waiting.
    pub scrape_wake: Arc<tokio::sync::Notify>,
}

pub async fn run(mut task: Task) {
    loop {
        // Read each pass: discovery adds shares while rpimc runs.
        let lib = task.library.clone();
        let sources = tokio::task::spawn_blocking(move || lib.sources())
            .await
            .ok()
            .and_then(Result::ok)
            .unwrap_or_default();
        for source in sources.iter().filter(|s| s.kind == SourceKind::Movies) {
            scan(&task, source).await;
        }
        task.scrape_wake.notify_one();
        probe_pass(&task).await;
        tokio::select! {
            _ = task.rescan.recv() => info!("rescan requested"),
            _ = tokio::time::sleep(task.every) => {}
        }
    }
}

async fn scan(task: &Task, source: &Source) {
    let lib = task.library.clone();
    let events = task.events.clone();
    let src = source.clone();
    let result = tokio::task::spawn_blocking(move || {
        lib.scan(&src, |visited| {
            let _ = events.send(Event::Scanning {
                source: src.name.clone(),
                visited,
            });
        })
    })
    .await;
    match result {
        Ok(Ok(stats)) => {
            info!(source = %source.name, files = stats.files, new = stats.new, changed = stats.changed,
                  missing = stats.missing, "scanned");
            let _ = task.events.send(Event::Scanned { stats });
            let _ = task.events.send(Event::Library);
        }
        // An unreachable share: keep what we know and try again next time.
        Ok(Err(e)) => warn!(source = %source.name, error = %format!("{e:#}"), "scan failed"),
        Err(e) => warn!(source = %source.name, error = %e, "scan panicked"),
    }
}

/// Probes files that have never been probed, `probe_jobs` at a time,
/// telling the UI after each batch so resolution and HDR badges appear.
async fn probe_pass(task: &Task) {
    let limit = Arc::new(Semaphore::new(task.probe_jobs));
    loop {
        let lib = task.library.clone();
        let batch = match tokio::task::spawn_blocking(move || lib.unprobed(32)).await {
            Ok(Ok(batch)) if !batch.is_empty() => batch,
            _ => return,
        };
        let mut jobs = JoinSet::new();
        for (file_id, path) in batch {
            let (lib, limit, ffprobe) = (task.library.clone(), limit.clone(), task.ffprobe.clone());
            jobs.spawn(async move {
                let _permit = limit.acquire_owned().await;
                let result = rpimc_library::probe::probe(&ffprobe, &path).await;
                tokio::task::spawn_blocking(move || match result {
                    Ok(probe) => lib.set_probe(file_id, &probe),
                    Err(e) => {
                        warn!(path = %path.display(), error = %format!("{e:#}"), "probe failed");
                        lib.set_probe_failed(file_id)
                    }
                })
                .await
            });
        }
        while jobs.join_next().await.is_some() {}
        let _ = task.events.send(Event::Library);
    }
}
