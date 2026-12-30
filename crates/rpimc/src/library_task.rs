//! Keeps the library current: scans every source at start, on request and on
//! a schedule, then probes new files a few at a time.

use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use notify::{EventKind, RecursiveMode, Watcher};
use rpimc_library::network::{self, Access, Mount, MountTable};
use rpimc_library::{Library, PreparedScan, Source};
use rpimc_player::{PlayerState, PlayerStatus};
use rpimc_server::Event;
use tokio::sync::{Notify, Semaphore, broadcast, mpsc, watch};
use tokio::task::{JoinHandle, JoinSet};
use tracing::{info, warn};

pub struct Task {
    pub library: Arc<Library>,
    pub events: broadcast::Sender<Event>,
    pub rescan: mpsc::Receiver<()>,
    pub every: Duration,
    pub probe_jobs: usize,
    pub ffprobe: String,
    /// Probes wait while something plays: over a slow share they would take
    /// the bandwidth the film needs.
    pub playing: watch::Receiver<PlayerStatus>,
    /// Tells the scraper new films may be waiting.
    pub scrape_wake: Arc<tokio::sync::Notify>,
}

#[derive(Clone)]
struct Work {
    library: Arc<Library>,
    events: broadcast::Sender<Event>,
    probe_jobs: usize,
    probe_slots: Arc<Semaphore>,
    ffprobe: String,
    playing: watch::Receiver<PlayerStatus>,
    scrape_wake: Arc<Notify>,
}

pub async fn run(mut task: Task) {
    let probe_jobs = task.probe_jobs.clamp(1, 32);
    let work = Work {
        library: task.library,
        events: task.events,
        probe_jobs,
        probe_slots: Arc::new(Semaphore::new(probe_jobs)),
        ffprobe: task.ffprobe,
        playing: task.playing,
        scrape_wake: task.scrape_wake,
    };
    tokio::spawn(sweep_art(work.library.clone()));
    // Local rescans and probes stay independent of network filesystem I/O.
    let local = Arc::new(Notify::new());
    let remote = Arc::new(Notify::new());
    let local_scan = tokio::spawn(scan_lane(work.clone(), local.clone(), false));
    let remote_scan = tokio::spawn(scan_lane(work.clone(), remote.clone(), true));
    let (changed_tx, mut changed_rx) = mpsc::channel(1);
    let mut watcher = notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
        if event.is_ok_and(|event| {
            matches!(
                event.kind,
                EventKind::Any
                    | EventKind::Create(_)
                    | EventKind::Modify(
                        notify::event::ModifyKind::Data(_) | notify::event::ModifyKind::Name(_)
                    )
                    | EventKind::Remove(_)
            )
        }) {
            let _ = changed_tx.try_send(());
        }
    })
    .inspect_err(|e| warn!(%e, "local source watcher unavailable"))
    .ok();
    let mut watched = HashSet::new();
    let mut scheduled = tokio::time::interval(task.every);
    scheduled.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    scheduled.tick().await;
    let mut local_only = false;
    loop {
        let (sources, mounts, configured) = scan_sources(&work).await;
        local.notify_one();
        if !local_only {
            remote.notify_one();
        }
        if let Some(watcher) = &mut watcher {
            let wanted: HashSet<_> = sources
                .iter()
                .filter(|source| matches!(mounts.access(source, &configured), Access::Local))
                .map(|source| PathBuf::from(&source.path))
                .collect();
            for path in watched.difference(&wanted) {
                let _ = watcher.unwatch(path);
            }
            watched.retain(|path| wanted.contains(path));
            for path in wanted.difference(&watched).cloned().collect::<Vec<_>>() {
                if watcher.watch(&path, RecursiveMode::Recursive).is_ok() {
                    watched.insert(path);
                }
            }
        }
        local_only = tokio::select! {
            request = task.rescan.recv() => {
                if request.is_none() { break; }
                info!("rescan requested");
                false
            }
            _ = scheduled.tick() => false,
            Some(()) = changed_rx.recv() => {
                tokio::time::sleep(Duration::from_millis(350)).await;
                let _ = changed_rx.try_recv();
                true
            }
        };
    }
    local_scan.abort();
    remote_scan.abort();
}

async fn scan_sources(work: &Work) -> (Vec<Source>, MountTable, Vec<PathBuf>) {
    let lib = work.library.clone();
    tokio::task::spawn_blocking(move || {
        let sources = lib
            .sources()
            .inspect_err(|error| warn!(%error, "listing sources"));
        (
            sources.unwrap_or_default(),
            MountTable::read(),
            network::configured_mounts(),
        )
    })
    .await
    .unwrap_or_default()
}

type Walk = JoinHandle<anyhow::Result<(PreparedScan, Option<File>)>>;
type Walks = HashMap<(i64, Option<Mount>), StalledWalk>;

struct StalledWalk {
    worker: Walk,
    rescan_pending: bool,
}

/// A walk without a new entry for this long has stalled. Its total time is
/// free: a big library over Wi-Fi takes minutes.
const WALK_STALL: Duration = Duration::from_secs(110);

async fn scan_lane(work: Work, wake: Arc<Notify>, remote: bool) {
    let probe = Arc::new(Notify::new());
    let probe_worker = tokio::spawn(probe_lane(work.clone(), probe.clone(), remote));
    let _probe_guard = AbortOnDrop(probe_worker);
    let mut stalled = Walks::new();
    loop {
        tokio::select! {
            _ = wake.notified() => {}
            _ = tokio::time::sleep(Duration::from_secs(2)),
                if stalled.values().any(|walk| walk.rescan_pending) =>
            {
                if !stalled.values().any(|walk| walk.rescan_pending && walk.worker.is_finished()) {
                    continue;
                }
            }
        }
        stalled.retain(|_, walk| !walk.worker.is_finished());
        let (sources, mounts, configured) = scan_sources(&work).await;
        for source in sources {
            let access = mounts.access(&source, &configured);
            match access {
                Access::Local if !remote => scan(&work, &source, None, &mut stalled).await,
                Access::Share {
                    expected,
                    mut mount,
                    automount,
                } if remote => {
                    if source.network_mount.as_ref() != Some(&expected) {
                        let lib = work.library.clone();
                        let id = source.id;
                        let stored = tokio::task::spawn_blocking(move || {
                            lib.remember_network_mount(id, &expected)
                        })
                        .await;
                        if !matches!(stored, Ok(Ok(()))) {
                            warn!(source = %source.name, "could not persist expected share mount");
                            continue;
                        }
                    }
                    if mount.is_none()
                        && automount
                        && network::check_root(Path::new(&source.path)).await.is_ok()
                        && let Access::Share {
                            mount: resolved, ..
                        } = MountTable::read().access(&source, &configured)
                    {
                        mount = resolved;
                    }
                    if let Some(mount) = mount {
                        player_state(&mut work.playing.clone(), false).await;
                        scan(&work, &source, Some(mount), &mut stalled).await;
                    } else {
                        update_health(&work, source.id, "unreachable").await;
                    }
                }
                _ => continue,
            }
            work.scrape_wake.notify_one();
            probe.notify_one();
        }
    }
}

struct AbortOnDrop(JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

async fn sweep_art(lib: Arc<Library>) {
    const WEEK: Duration = Duration::from_secs(7 * 24 * 60 * 60);
    const GRACE: Duration = Duration::from_secs(15 * 60);
    loop {
        // Persist the last successful sweep to keep the schedule over reboots.
        let lib = lib.clone();
        let result = tokio::task::spawn_blocking(move || -> anyhow::Result<Duration> {
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)?
                .as_secs();
            let last = lib
                .state("art_swept_at")?
                .and_then(|s| s.parse::<u64>().ok());
            if let Some(last) = last.filter(|&last| last <= now && now - last < WEEK.as_secs()) {
                return Ok(WEEK - Duration::from_secs(now - last));
            }
            let (removed, bytes) = lib.sweep_art_with_grace(GRACE)?;
            lib.set_state("art_swept_at", &now.to_string())?;
            info!(removed, bytes, "artwork sweep");
            Ok(WEEK)
        })
        .await;
        let delay = match result {
            Ok(Ok(delay)) => delay,
            Ok(Err(error)) => {
                warn!(%error, "artwork sweep failed");
                Duration::from_secs(3600)
            }
            Err(error) => {
                warn!(%error, "artwork sweep worker failed");
                Duration::from_secs(3600)
            }
        };
        tokio::time::sleep(delay).await;
    }
}

async fn scan(work: &Work, source: &Source, mount: Option<Mount>, stalled: &mut Walks) {
    let key = (source.id, mount.clone());
    if let Some(walk) = stalled.get_mut(&key)
        && !walk.worker.is_finished()
    {
        // Keep a requested rescan pending until the cancelled walk exits.
        // A replacement mount can scan immediately under its own mount ID.
        walk.rescan_pending = true;
        return;
    }
    stalled.remove(&key);
    update_health(work, source.id, "scanning").await;
    let _ = work.events.send(Event::Scanning {
        source_id: source.id,
        source: source.name.clone(),
        visited: 0,
    });
    let on_share = mount.clone();
    let result = scan_snapshot(work, source, mount, stalled, key).await;
    match result {
        Ok(stats) => {
            info!(source = %source.name, files = stats.files, new = stats.new, changed = stats.changed,
                  missing = stats.missing, "scanned");
            let health = if stats.files == 0 { "empty" } else { "ok" };
            update_health(work, source.id, health).await;
            let _ = work.events.send(Event::Scanned { stats });
        }
        Err(error) => {
            warn!(source = %source.name, error = %format!("{error:#}"), "scan failed");
            // The listing is kept, so a share that still answers stays usable.
            let answers = match &on_share {
                Some(mount) => {
                    let root = Path::new(&source.path);
                    mount.is_current(root) && share_answers(root).await.is_ok()
                }
                None => false,
            };
            let health = match source.health.as_str() {
                "ok" if answers => "ok",
                "empty" if answers => "empty",
                _ => "unreachable",
            };
            update_health(work, source.id, health).await;
        }
    }
}

async fn scan_snapshot(
    work: &Work,
    source: &Source,
    mount: Option<Mount>,
    stalled: &mut Walks,
    key: (i64, Option<Mount>),
) -> anyhow::Result<rpimc_library::ScanStats> {
    let root = Path::new(&source.path);
    let current = || scan_root_unchanged(source, mount.as_ref());
    if mount.is_some() {
        anyhow::ensure!(current(), "share mount changed");
        share_answers(root).await?;
        anyhow::ensure!(current(), "share mount changed");
    }

    let lib = work.library.clone();
    let events = work.events.clone();
    let src = source.clone();
    let active = Arc::new(AtomicBool::new(true));
    let active_worker = active.clone();
    let remote = mount.is_some();
    // Dropped with this scan, at shutdown too: a walk must not outlive it.
    let _cancel = CancelOnDrop(active.clone());
    let started = Instant::now();
    let moved = Arc::new(AtomicU64::new(0));
    let gate = WalkGate {
        active: active.clone(),
        started,
        moved: moved.clone(),
        playing: remote.then(|| work.playing.clone()),
    };
    if !remote {
        anyhow::ensure!(current(), "source became a share");
    }
    let mount_worker = mount.clone();
    let mut worker = tokio::task::spawn_blocking(move || {
        let pin = mount_worker
            .as_ref()
            .map(|mount| mount.pin(Path::new(&src.path)))
            .transpose()?;
        let snapshot = lib.prepare_scan(
            &src,
            |visited| {
                if active_worker.load(Ordering::Relaxed) {
                    let _ = events.send(Event::Scanning {
                        source_id: src.id,
                        source: src.name.clone(),
                        visited,
                    });
                }
            },
            remote,
            || gate.go_on(),
        )?;
        Ok((snapshot, pin))
    });
    let result = tokio::select! {
        result = &mut worker => Ok(result??),
        _ = walk_stalled(started, &moved) => Err(anyhow::anyhow!("scan timed out")),
        error = monitor_mount(root, mount.as_ref(), work.playing.clone()), if remote => Err(error),
    };
    let (prepared, pin) = match result {
        Ok(snapshot) => snapshot,
        Err(error) => {
            active.store(false, Ordering::Relaxed);
            stalled.insert(
                key,
                StalledWalk {
                    worker,
                    rescan_pending: false,
                },
            );
            return Err(error);
        }
    };

    if remote {
        anyhow::ensure!(current(), "share mount changed");
        share_answers(root).await?;
    }
    let lib = work.library.clone();
    let source = source.clone();
    tokio::task::spawn_blocking(move || {
        let _pin = pin;
        lib.commit_scan(prepared, || scan_root_unchanged(&source, mount.as_ref()))
    })
    .await?
}

/// Asked before every entry of a walk.
struct WalkGate {
    active: Arc<AtomicBool>,
    started: Instant,
    moved: Arc<AtomicU64>,
    /// Set for shares: the walk holds while a film plays.
    playing: Option<watch::Receiver<PlayerStatus>>,
}

impl WalkGate {
    /// Blocks its (walker) thread while the walk is held. False: cancelled.
    fn go_on(&self) -> bool {
        loop {
            self.moved
                .store(self.started.elapsed().as_secs(), Ordering::Relaxed);
            if !self.active.load(Ordering::Relaxed) {
                return false;
            }
            match &self.playing {
                Some(playing) if playing.borrow().state != PlayerState::Idle => {
                    std::thread::sleep(Duration::from_millis(250));
                }
                _ => return true,
            }
        }
    }
}

struct CancelOnDrop(Arc<AtomicBool>);

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Relaxed);
    }
}

/// Resolves when the walk has visited nothing for [`WALK_STALL`]. `moved` is
/// the second, counted from `started`, of its last entry.
async fn walk_stalled(started: Instant, moved: &AtomicU64) {
    loop {
        let last = Duration::from_secs(moved.load(Ordering::Relaxed));
        let left = (last + WALK_STALL).saturating_sub(started.elapsed());
        if left.is_zero() {
            return;
        }
        tokio::time::sleep(left).await;
    }
}

/// One slow answer over a busy Wi-Fi link is not a dead share.
async fn share_answers(root: &Path) -> anyhow::Result<()> {
    for _ in 0..2 {
        if network::check_root(root).await.is_ok() {
            return Ok(());
        }
    }
    network::check_root(root).await
}

/// Detect a detach promptly and check the transport during long walks.
async fn monitor_mount(
    root: &Path,
    mount: Option<&Mount>,
    playing: watch::Receiver<PlayerStatus>,
) -> anyhow::Error {
    let mount = mount.expect("remote scans have a mount");
    let mut ticks = tokio::time::interval(Duration::from_secs(1));
    ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut checked = tokio::time::Instant::now();
    loop {
        ticks.tick().await;
        if !mount.is_current(root) {
            return anyhow::anyhow!("share mount changed");
        }
        // A film can fill a slow link; the player watches the share then.
        if playing.borrow().state == PlayerState::Idle
            && checked.elapsed() >= Duration::from_secs(10)
        {
            if let Err(error) = share_answers(root).await {
                return error;
            }
            checked = tokio::time::Instant::now();
        }
    }
}

fn scan_root_unchanged(source: &Source, mount: Option<&Mount>) -> bool {
    match mount {
        Some(mount) => mount.is_current(Path::new(&source.path)),
        None => matches!(MountTable::read().access(source, &[]), Access::Local),
    }
}

async fn update_health(work: &Work, id: i64, health: &'static str) {
    let lib = work.library.clone();
    let _ = tokio::task::spawn_blocking(move || lib.set_source_health(id, health)).await;
    let _ = work.events.send(Event::Library);
}

/// Probes run separately from scans. One remote probe at a time leaves
/// the other slots free for local files.
async fn probe_lane(work: Work, wake: Arc<Notify>, remote: bool) {
    loop {
        wake.notified().await;
        let (sources, mounts, configured) = scan_sources(&work).await;
        for source in sources.into_iter().filter(|source| source.health == "ok") {
            let mount = match mounts.access(&source, &configured) {
                Access::Local if !remote => None,
                Access::Share {
                    mount: Some(mount), ..
                } if remote => Some(mount),
                _ => continue,
            };
            probe_source(&work, &source, mount.as_ref()).await;
        }
    }
}

/// Waits until the player is active (or idle). False once it is gone.
async fn player_state(playing: &mut watch::Receiver<PlayerStatus>, active: bool) -> bool {
    playing
        .wait_for(|status| (status.state != PlayerState::Idle) == active)
        .await
        .is_ok()
}

async fn probe_source(work: &Work, source: &Source, mount: Option<&Mount>) {
    let root = Path::new(&source.path);
    let mut playing = work.playing.clone();
    loop {
        if !player_state(&mut playing, false).await {
            return;
        }
        let lib = work.library.clone();
        let id = source.id;
        let limit = if mount.is_some() {
            1
        } else {
            work.probe_jobs as u32
        };
        let batch =
            match tokio::task::spawn_blocking(move || lib.unprobed_from_source(id, limit)).await {
                Ok(Ok(batch)) if !batch.is_empty() => batch,
                _ => return,
            };
        if mount.is_some_and(|mount| !mount.is_current(root)) {
            return;
        }
        let mut jobs = JoinSet::new();
        for (file_id, path) in batch {
            let ffprobe = work.ffprobe.clone();
            let slots = work.probe_slots.clone();
            jobs.spawn(async move {
                let _permit = slots.acquire().await.expect("probe slots stay open");
                let result = rpimc_library::probe::probe(&ffprobe, &path).await;
                (file_id, path, result)
            });
        }
        loop {
            let result = tokio::select! {
                result = jobs.join_next() => result,
                // Dropping the jobs stops their ffprobe; the files stay
                // unprobed and come round again.
                true = player_state(&mut playing, true) => break,
            };
            let Some(result) = result else { break };
            let Ok((file_id, path, result)) = result else {
                continue;
            };
            if let Some(mount) = mount
                && (!mount.is_current(root)
                    || (result.is_err() && network::check_root(root).await.is_err()))
            {
                return;
            }
            let lib = work.library.clone();
            let _ = tokio::task::spawn_blocking(move || match result {
                Ok(probe) => lib.set_probe(file_id, &probe),
                Err(e) => {
                    warn!(path = %path.display(), error = %format!("{e:#}"), "probe failed");
                    lib.set_probe_failed(file_id)
                }
            })
            .await;
        }
        let _ = work.events.send(Event::Library);
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use rpimc_library::{SourceConfig, SourceKind};

    use super::*;

    async fn until(what: &str, mut done: impl FnMut() -> bool) {
        for _ in 0..200 {
            if done() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        panic!("{what}");
    }

    #[tokio::test]
    async fn probes_stop_for_playback_and_resume_after() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let films = root.join("films");
        std::fs::create_dir(&films).unwrap();
        std::fs::write(films.join("Example (2026).mkv"), b"fixture").unwrap();
        let ffprobe = root.join("ffprobe");
        std::fs::write(
            &ffprobe,
            "#!/bin/sh\ncd \"${0%/*}\"; echo x >> runs\n\
             [ -e slow ] && exec sleep 20\necho '{\"streams\":[],\"format\":{}}'\n",
        )
        .unwrap();
        std::fs::set_permissions(&ffprobe, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::write(root.join("slow"), b"").unwrap();

        let library = Arc::new(Library::open_in_memory(root.join("art")).unwrap());
        let source = library
            .sync_sources(&[SourceConfig {
                name: "Films".into(),
                path: films,
                kind: SourceKind::Movies,
            }])
            .unwrap()
            .remove(0);
        library.scan(&source, |_| {}).unwrap();
        library.set_source_health(source.id, "ok").unwrap();
        let (status, playing) = watch::channel(PlayerStatus::idle());
        let work = Work {
            library: library.clone(),
            events: broadcast::channel(8).0,
            probe_jobs: 1,
            probe_slots: Arc::new(Semaphore::new(1)),
            ffprobe: ffprobe.to_string_lossy().into_owned(),
            playing,
            scrape_wake: Arc::new(Notify::new()),
        };
        let task = tokio::spawn(async move { probe_source(&work, &source, None).await });
        let runs = || std::fs::read_to_string(root.join("runs")).map_or(0, |r| r.lines().count());

        until("the first probe starts", || runs() == 1).await;
        std::fs::remove_file(root.join("slow")).unwrap();
        status.send_replace(PlayerStatus {
            state: PlayerState::Playing,
            ..PlayerStatus::idle()
        });
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(runs(), 1, "no probe while playing");
        assert_eq!(library.unprobed(10).unwrap().len(), 1);

        // Well before the first ffprobe's 20 s are over.
        status.send_replace(PlayerStatus::idle());
        tokio::time::timeout(Duration::from_secs(5), task)
            .await
            .expect("probing resumes")
            .unwrap();
        assert_eq!(runs(), 2);
        assert!(library.unprobed(10).unwrap().is_empty());
    }

    #[test]
    fn a_share_walk_holds_for_playback_and_can_be_cancelled() {
        let (status, playing) = watch::channel(PlayerStatus::idle());
        let play = |state| {
            status.send_replace(PlayerStatus {
                state,
                ..PlayerStatus::idle()
            })
        };
        let gate = WalkGate {
            active: Arc::new(AtomicBool::new(true)),
            started: Instant::now(),
            moved: Arc::default(),
            playing: Some(playing),
        };
        assert!(gate.go_on());
        for (resume, cancel) in [(true, false), (false, true)] {
            play(PlayerState::Paused);
            std::thread::scope(|scope| {
                let walk = scope.spawn(|| gate.go_on());
                std::thread::sleep(Duration::from_millis(400));
                assert!(!walk.is_finished(), "held");
                if cancel {
                    gate.active.store(false, Ordering::Relaxed);
                } else {
                    play(PlayerState::Idle);
                }
                assert_eq!(walk.join().unwrap(), resume);
            });
        }
    }

    #[tokio::test]
    async fn only_a_walk_without_progress_stalls() {
        let (started, moved) = (Instant::now(), AtomicU64::new(0));
        // Far in the future: the walk is still moving.
        moved.store(3600, Ordering::Relaxed);
        let moving =
            tokio::time::timeout(Duration::from_millis(50), walk_stalled(started, &moved)).await;
        assert!(moving.is_err());
        let Some(old) = started.checked_sub(WALK_STALL) else {
            return;
        };
        moved.store(0, Ordering::Relaxed);
        walk_stalled(old, &moved).await;
    }
}
