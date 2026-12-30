//! Playback: one film at a time through mpv as a child process.
//!
//! SDR plays inside cage as a Wayland window above the UI. HDR needs mpv to
//! drive KMS itself, so the display is released for it and restored after
//! (plan.md 5.1; measured in spike/README.md).

#[cfg(target_os = "linux")]
mod evdev_input;
mod ipc;
mod route;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use rpimc_display::{ChildGroup, Supervisor};
use rpimc_library::network::{self, Access, Mount, MountTable};
use rpimc_library::probe::VideoStream;
use rpimc_library::{Item, Library, MovieFile, Probe, Source};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::process::Command;
use tokio::sync::{broadcast, mpsc, oneshot, watch};
use tokio::task::JoinHandle;
use tracing::{info, warn};
use ts_rs::TS;

pub use route::Route;

use crate::ipc::Ipc;

/// `[player]` in config.toml.
#[derive(Clone, Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct PlayerConfig {
    pub mpv: String,
    pub ffprobe: String,
    /// mpv arguments for SDR. Unset: the Pi's in-cage arguments when rpimc
    /// owns the display, a window on a desktop.
    pub sdr_args: Option<Vec<String>>,
    /// cage's Wayland socket, for SDR players launched by rpimc outside cage.
    pub wayland_display: String,
    pub match_refresh_rate: bool,
    pub hdr_enabled: bool,
    pub audio_languages: Vec<String>,
    pub subtitle_languages: Vec<String>,
    pub bitstream: Vec<String>,
    pub hdr: Option<HdrConfig>,
}

/// The HDR handoff player: Atrium's patched mpv on KMS.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HdrConfig {
    pub mpv: String,
    /// `{mode}` becomes the film's own WxH@rate.
    pub args: Vec<String>,
    /// The HDMI connector whose "max bpc" is raised before playback.
    #[serde(default = "default_connector")]
    pub connector: String,
    /// "max bpc" for HDR (12 gives 12-bit BT.2020); 0 leaves it alone. mpv
    /// never sets it and after a reboot it is 8.
    #[serde(default = "default_max_bpc")]
    pub max_bpc: u64,
    /// Commands run after the display is released and before mpv.
    #[serde(default)]
    pub pre: Vec<Vec<String>>,
}

fn default_connector() -> String {
    "HDMI-A-1".into()
}

fn default_max_bpc() -> u64 {
    12
}

const DOLBY_VISION_BASE_LAYER: &str = "--vf-add=format:dolbyvision=no";
const DRM_MODE_TEMPLATE: &str = "--drm-mode={mode}";

impl Default for PlayerConfig {
    fn default() -> Self {
        Self {
            mpv: "mpv".into(),
            ffprobe: "ffprobe".into(),
            sdr_args: None,
            wayland_display: "wayland-0".into(),
            match_refresh_rate: true,
            hdr_enabled: true,
            audio_languages: Vec::new(),
            subtitle_languages: Vec::new(),
            bitstream: Vec::new(),
            hdr: None,
        }
    }
}

const PI_SDR_ARGS: &[&str] = &[
    "--vo=dmabuf-wayland",
    "--hwdec=drm",
    "--fs",
    "--ao=pipewire",
];
const DESKTOP_SDR_ARGS: &[&str] = &["--hwdec=auto"];

/// Remote-friendly keys, on top of mpv's defaults.
const INPUT_CONF: &str = "\
ESC nonrepeatable script-message rpimc-back
BS nonrepeatable script-message rpimc-back
GO_BACK nonrepeatable script-message rpimc-back
ENTER nonrepeatable script-message rpimc-select
KP_ENTER nonrepeatable script-message rpimc-select
SPACE nonrepeatable cycle pause
LEFT repeatable script-message rpimc-left
RIGHT repeatable script-message rpimc-right
UP repeatable script-message rpimc-up
DOWN repeatable script-message rpimc-down
i script-binding stats/display-stats-toggle
a script-message rpimc-audio
s script-message rpimc-subtitles
c script-message rpimc-next-chapter
C script-message rpimc-previous-chapter
[ script-message rpimc-subtitle-earlier
] script-message rpimc-subtitle-later
MENU nonrepeatable script-message rpimc-controls
PLAYPAUSE nonrepeatable cycle pause
PLAY nonrepeatable set pause no
PAUSE nonrepeatable set pause yes
STOP nonrepeatable quit
NEXT script-message rpimc-next-chapter
PREV script-message rpimc-previous-chapter
";

const OSD_LUA: &str = include_str!("rpimc.lua");

/// Played past this share counts as watched even without reaching the end.
const WATCHED_SHARE: f64 = 0.9;
/// Resume points closer to the start than this are not worth offering.
const MIN_RESUME_S: f64 = 30.0;
const SAVE_EVERY: Duration = Duration::from_secs(10);
const UP_NEXT_S: f64 = 10.0;
const SHARE_STALL: Duration = Duration::from_secs(15);
const PLAYER_EXIT: Duration = Duration::from_secs(2);
const STARTUP_TIMEOUT: Duration = Duration::from_secs(30);
const MEDIA_LOAD_TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "lowercase")]
#[ts(export)]
pub enum PlayerState {
    Starting,
    Playing,
    Paused,
    Idle,
}

#[derive(Clone, Copy, Debug, Serialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum RemoteAction {
    Up,
    Down,
    Left,
    Right,
    Select,
    Back,
}

#[derive(Clone, Debug, Serialize, TS)]
#[ts(export)]
pub struct PlayerStatus {
    pub state: PlayerState,
    /// The film or episode playing.
    pub item: Option<Item>,
    pub title: Option<String>,
    pub route: Option<Route>,
    pub position_s: f64,
    pub duration_s: Option<f64>,
    /// Why playback failed to start or ended unexpectedly.
    pub error: Option<String>,
}

impl PlayerStatus {
    pub fn idle() -> Self {
        Self {
            state: PlayerState::Idle,
            item: None,
            title: None,
            route: None,
            position_s: 0.0,
            duration_s: None,
            error: None,
        }
    }
}

#[derive(Clone)]
pub struct Player {
    inner: Arc<Inner>,
}

struct Inner {
    config: PlayerConfig,
    sdr_args: Vec<String>,
    owns_display: bool,
    display: Supervisor,
    library: Arc<Library>,
    status: watch::Sender<PlayerStatus>,
    navigation: broadcast::Sender<RemoteAction>,
    #[cfg(target_os = "linux")]
    remote: Mutex<Option<mpsc::Sender<&'static str>>>,
    playback: Mutex<PlaybackGate>,
    socket: PathBuf,
}

#[derive(Default)]
struct PlaybackGate {
    stop: Option<mpsc::Sender<()>>,
    task: Option<JoinHandle<()>>,
    restarting: bool,
    shutting_down: bool,
}

struct Selection {
    item: Item,
    from_start: bool,
    file_id: Option<i64>,
    accent: Option<String>,
}

#[derive(Default)]
struct Startup {
    display: Option<DisplayChange>,
    child: Option<ChildGroup>,
}

enum DisplayChange {
    Refresh,
    Handoff,
}

struct Started {
    ipc: Ipc,
    status: PlayerStatus,
    file: MovieFile,
    shares: Vec<PlaybackShare>,
}

impl Player {
    pub fn new(
        config: PlayerConfig,
        display: Supervisor,
        owns_display: bool,
        library: Arc<Library>,
    ) -> Self {
        let defaults = if owns_display {
            PI_SDR_ARGS
        } else {
            DESKTOP_SDR_ARGS
        };
        let sdr_args = config
            .sdr_args
            .clone()
            .unwrap_or_else(|| defaults.iter().map(|a| a.to_string()).collect());
        let runtime = std::env::var_os("XDG_RUNTIME_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir);
        let player = Self {
            inner: Arc::new(Inner {
                config,
                sdr_args,
                owns_display,
                display,
                library,
                status: watch::channel(PlayerStatus::idle()).0,
                navigation: broadcast::channel(32).0,
                #[cfg(target_os = "linux")]
                remote: Mutex::new(None),
                playback: Mutex::default(),
                socket: runtime.join(format!("rpimc-mpv-{}.sock", std::process::id())),
            }),
        };
        #[cfg(target_os = "linux")]
        if owns_display {
            tokio::spawn(evdev_input::monitor(Arc::downgrade(&player.inner)));
        }
        player
    }

    /// Status updates: on every state change and about once a second while playing.
    pub fn subscribe(&self) -> watch::Receiver<PlayerStatus> {
        self.inner.status.subscribe()
    }

    pub fn subscribe_navigation(&self) -> broadcast::Receiver<RemoteAction> {
        self.inner.navigation.subscribe()
    }

    pub fn busy(&self) -> bool {
        self.inner
            .playback
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .stop
            .is_some()
    }

    /// Prevent a new play from racing with a restart accepted while idle.
    pub fn reserve_restart(&self) -> bool {
        let mut playback = self
            .inner
            .playback
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if playback.restarting || playback.shutting_down || playback.stop.is_some() {
            return false;
        }
        playback.restarting = true;
        true
    }

    pub fn cancel_restart(&self) {
        self.inner
            .playback
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .restarting = false;
    }

    /// Starts a film or episode and returns once mpv is running.
    /// `from_start` ignores the resume point; `file_id` picks a version
    /// (else the best one).
    pub async fn play(&self, item: Item, from_start: bool, file_id: Option<i64>) -> Result<Route> {
        self.play_with_accent(item, from_start, file_id, None).await
    }

    pub async fn play_with_accent(
        &self,
        item: Item,
        from_start: bool,
        file_id: Option<i64>,
        accent: Option<String>,
    ) -> Result<Route> {
        let (stop_tx, stop_rx) = mpsc::channel(1);
        let (reply, result) = oneshot::channel();
        {
            let mut playback = self
                .inner
                .playback
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if playback.restarting || playback.shutting_down {
                bail!("rpimc is stopping");
            }
            if playback.stop.is_some() {
                bail!("something is already playing");
            }
            playback.stop = Some(stop_tx);
            self.inner.status.send_replace(PlayerStatus {
                state: PlayerState::Starting,
                item: Some(item),
                ..PlayerStatus::idle()
            });
            // The request can disappear with Chromium during the handoff.
            let player = self.clone();
            let selection = Selection {
                item,
                from_start,
                file_id,
                accent,
            };
            playback.task = Some(tokio::spawn(async move {
                player.run_playback(selection, stop_rx, reply).await;
            }));
        }
        result.await.context("playback task stopped")?
    }

    async fn run_playback(
        &self,
        selection: Selection,
        mut stop: mpsc::Receiver<()>,
        reply: oneshot::Sender<Result<Route>>,
    ) {
        let mut startup = Startup::default();
        let outcome = tokio::select! {
            biased;
            _ = stop.recv() => None,
            result = tokio::time::timeout(STARTUP_TIMEOUT, self.start(&selection, &mut startup)) => {
                Some(result.context("playback startup timed out").and_then(|result| result))
            }
        };
        let mut response = None;
        let mut terminal = PlayerStatus::idle();
        match outcome {
            Some(Ok(Started {
                ipc,
                status,
                file,
                shares,
            })) => {
                let route = status.route.expect("started playback has a route");
                let _ = reply.send(Ok(route));
                let child = startup
                    .child
                    .as_mut()
                    .expect("started playback has a process");
                let (item, mut ended) = session(self, ipc, &mut stop, status, file, &shares).await;
                self.finish_process(child, &mut ended).await;
                // Drop the process group before returning the display to cage.
                startup.child.take();
                let finished = self.save_ended(item, &ended).await;
                info!(
                    ?item,
                    finished,
                    position_s = ended.position_s,
                    "playback ended"
                );
                if let Some(error) = ended.error {
                    terminal.item = Some(item);
                    terminal.error = Some(error);
                }
            }
            outcome => {
                if let Some(mut child) = startup.child.take() {
                    terminate(&mut child).await;
                }
                let error = match outcome {
                    Some(Err(error)) => {
                        terminal.item = Some(selection.item);
                        terminal.error = Some(format!("{error:#}"));
                        error
                    }
                    _ => anyhow::anyhow!("playback cancelled"),
                };
                response = Some((reply, error));
            }
        }

        self.restore_display(startup.display).await;
        for path in [
            &self.inner.socket,
            &self.inner.socket.with_extension("input.conf"),
            &self.inner.socket.with_extension("lua"),
        ] {
            let _ = tokio::fs::remove_file(path).await;
        }
        {
            let mut playback = self
                .inner
                .playback
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            playback.stop = None;
            playback.task = None;
            self.inner.status.send_replace(terminal);
        }
        if let Some((reply, error)) = response {
            let _ = reply.send(Err(error));
        }
    }

    /// Refuse new playback and finish cleaning up the active attempt.
    pub async fn shutdown(&self) {
        let task = {
            let mut playback = self
                .inner
                .playback
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            playback.shutting_down = true;
            if let Some(stop) = &playback.stop {
                let _ = stop.try_send(());
            }
            playback.task.take()
        };
        if let Some(mut task) = task
            && tokio::time::timeout(Duration::from_secs(8), &mut task)
                .await
                .is_err()
        {
            warn!("playback did not stop in time; terminating its process group");
            task.abort();
            let _ = task.await;
        }
    }

    /// Asks mpv to quit; the session saves the resume point as it ends.
    pub async fn stop(&self) {
        let tx = self
            .inner
            .playback
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .stop
            .clone();
        if let Some(tx) = tx {
            let _ = tx.try_send(());
        }
    }

    async fn start(&self, selection: &Selection, startup: &mut Startup) -> Result<Started> {
        let Selection {
            item,
            from_start,
            file_id,
            accent,
        } = selection;
        let (item, from_start, file_id) = (*item, *from_start, *file_id);
        let inner = &self.inner;
        let lib = inner.library.clone();
        let (title, files, state) = tokio::task::spawn_blocking(move || {
            Ok::<_, anyhow::Error>((
                lib.item_title(item)?,
                lib.item_files(item)?,
                lib.item_playstate(item)?,
            ))
        })
        .await??;
        let mut status = PlayerStatus {
            state: PlayerState::Starting,
            item: Some(item),
            title: Some(title.clone()),
            ..PlayerStatus::idle()
        };
        inner.status.send_replace(status.clone());

        let files = pick_version(files, file_id).context("no playable file is present")?;
        let shares = self.playback_shares(&files).await?;
        if shares.is_empty() {
            for file in &files {
                let path = Path::new(&file.path);
                let metadata = tokio::fs::metadata(path).await.with_context(|| {
                    format!(
                        "opening {}",
                        path.file_name().unwrap_or_default().to_string_lossy()
                    )
                })?;
                anyhow::ensure!(metadata.is_file(), "the selected media is not a file");
            }
        }
        let probe = if shares.is_empty() {
            self.probe(&files[0]).await
        } else {
            tokio::time::timeout(Duration::from_secs(8), self.probe(&files[0]))
                .await
                .unwrap_or_default()
        };
        let route = route::choose(
            probe.as_ref(),
            inner.owns_display && inner.config.hdr_enabled && inner.config.hdr.is_some(),
        )?;

        status.route = Some(route);
        inner.status.send_replace(status.clone());

        let input_conf = inner.socket.with_extension("input.conf");
        let osd_script = inner.socket.with_extension("lua");
        std::fs::write(&input_conf, INPUT_CONF).context("writing mpv input configuration")?;
        std::fs::write(&osd_script, OSD_LUA).context("writing mpv on-screen controls")?;
        let _ = std::fs::remove_file(&inner.socket);

        let video = probe.as_ref().and_then(|p| p.video.as_ref());
        let refresh = if route == Route::InCompositor
            && inner.owns_display
            && inner.config.match_refresh_rate
        {
            video.and_then(|v| sdr_refresh(v.fps()))
        } else {
            None
        };
        if let Some(rate) = refresh {
            // The command can change the mode before it reports success.
            startup.display = Some(DisplayChange::Refresh);
            if let Err(error) = inner
                .display
                .set_refresh(&inner.config.wayland_display, Some(rate))
                .await
            {
                warn!(%error, "content refresh rate unavailable");
            }
        }

        let mut cmd = match route {
            Route::InCompositor => {
                let mut c = Command::new(&inner.config.mpv);
                c.args(&inner.sdr_args);
                if inner.owns_display {
                    c.env("WAYLAND_DISPLAY", &inner.config.wayland_display);
                    if inner.config.sdr_args.is_none() && video.is_some_and(|v| v.codec != "hevc") {
                        c.args(["--vo=gpu-next", "--hwdec=no"]);
                    }
                    if video.is_some_and(|v| v.hdr.as_deref().is_some_and(|hdr| hdr != "dv8.2")) {
                        c.args([
                            "--vo=gpu-next",
                            "--target-trc=bt.1886",
                            "--target-prim=bt.709",
                            "--tone-mapping=bt.2390",
                        ]);
                        if inner.config.sdr_args.is_none()
                            && video.is_some_and(|v| v.codec == "hevc")
                        {
                            c.arg("--hwdec=drm-copy");
                        }
                    }
                    if video.is_some_and(|v| {
                        matches!(v.hdr.as_deref(), Some("dv8" | "dv8.2" | "dv8.4"))
                    }) {
                        c.arg(DOLBY_VISION_BASE_LAYER);
                    }
                }
                c
            }
            Route::Handoff => {
                let hdr = inner
                    .config
                    .hdr
                    .as_ref()
                    .context("no [player.hdr] configured")?;
                let mode = hdr_mode(video);
                // A cancelled release is queued before the restore request.
                startup.display = Some(DisplayChange::Handoff);
                inner
                    .display
                    .release()
                    .await
                    .context("releasing the display for HDR")?;
                if hdr.max_bpc > 0 {
                    // Nobody holds the display now, so this needs no root.
                    let (connector, bpc) = (hdr.connector.clone(), hdr.max_bpc);
                    match tokio::task::spawn_blocking(move || {
                        rpimc_display::set_max_bpc(&connector, bpc)
                    })
                    .await
                    {
                        Ok(Ok(set)) => info!(bpc = set, "max bpc set"),
                        Ok(Err(e)) => {
                            warn!(error = %format!("{e:#}"), "setting max bpc failed; HDR may go out at 8-bit")
                        }
                        Err(e) => warn!(error = %e, "setting max bpc panicked"),
                    }
                }
                for pre in &hdr.pre {
                    let Some((program, args)) = pre.split_first() else {
                        continue;
                    };
                    let result = async {
                        let mut child = ChildGroup::spawn(Command::new(program).args(args))?;
                        tokio::time::timeout(Duration::from_secs(3), child.wait())
                            .await
                            .context("pre-play command timed out")?
                            .context("waiting for pre-play command")
                    }
                    .await;
                    match result {
                        Ok(status) if status.success() => {}
                        Ok(status) => warn!(cmd = %pre[0], %status, "pre-play command failed"),
                        Err(error) => warn!(cmd = %pre[0], %error, "pre-play command failed"),
                    }
                }
                let mut c = Command::new(&hdr.mpv);
                c.args(hdr.args.iter().map(|a| a.replace("{mode}", &mode)));
                // KMS scans out the base-layer pixels. The plane and the
                // connector must describe those pixels even if the decoder
                // exposes the Dolby Vision RPU.
                c.arg(DOLBY_VISION_BASE_LAYER);
                c
            }
        };
        cmd.arg(format!("--input-ipc-server={}", inner.socket.display()))
            .arg(format!("--input-conf={}", input_conf.display()))
            .arg(format!("--script={}", osd_script.display()))
            .arg(format!("--force-media-title={title}"))
            .arg("--keep-open=no")
            // No terminal status line in the journal; warnings still log.
            .arg("--quiet");
        if let Some(accent) = accent.as_ref().filter(|accent| {
            accent.len() == 7
                && accent.starts_with('#')
                && accent[1..].bytes().all(|b| b.is_ascii_hexdigit())
        }) {
            cmd.arg(format!("--script-opts=rpimc-accent={accent}"));
        }
        for (option, values) in [
            ("alang", &inner.config.audio_languages),
            ("slang", &inner.config.subtitle_languages),
            ("audio-spdif", &inner.config.bitstream),
        ] {
            if !values.is_empty() {
                cmd.arg(format!("--{option}={}", values.join(",")));
            }
        }
        let stacked = files.len() > 1;
        if !from_start && !stacked && !state.watched && state.position_s >= MIN_RESUME_S {
            cmd.arg(format!("--start={:.1}", state.position_s));
            status.position_s = state.position_s;
        }
        cmd.arg("--");
        for f in &files {
            cmd.arg(&f.path);
        }

        let child = startup
            .child
            .insert(ChildGroup::spawn(&mut cmd).context("starting mpv")?);
        let ipc = Ipc::connect(&inner.socket, &mut child.child, Duration::from_secs(10)).await?;
        info!(?item, %title, ?route, "mpv connected");
        let mut file = files.into_iter().next().expect("selected media");
        file.probe = probe;
        Ok(Started {
            ipc,
            status,
            file,
            shares,
        })
    }

    async fn playback_shares(&self, files: &[MovieFile]) -> Result<Vec<PlaybackShare>> {
        let lib = self.inner.library.clone();
        let ids: Vec<_> = files.iter().map(|file| file.id).collect();
        let sources = tokio::task::spawn_blocking(move || {
            ids.into_iter()
                .map(|id| lib.file_source(id))
                .collect::<Result<Vec<_>>>()
        })
        .await??;
        let configured = network::configured_mounts();
        let mut shares: Vec<PlaybackShare> = Vec::new();
        for source in sources {
            if shares.iter().any(|share| share.source.id == source.id) {
                continue;
            }
            let Access::Share {
                mut mount,
                automount,
                ..
            } = MountTable::read().access(&source, &configured)
            else {
                continue;
            };
            let root = Path::new(&source.path);
            if mount.is_none()
                && automount
                && network::check_root(root).await.is_ok()
                && let Access::Share {
                    mount: resolved, ..
                } = MountTable::read().access(&source, &configured)
            {
                mount = resolved;
            }
            if let Some(mount) = mount
                && mount.is_current(root)
                && network::check_root(root).await.is_ok()
                && mount.is_current(root)
            {
                shares.push(PlaybackShare { source, mount });
            } else {
                bail!("{}", self.share_lost(&source).await);
            }
        }
        Ok(shares)
    }

    async fn share_lost(&self, source: &Source) -> String {
        let lib = self.inner.library.clone();
        let id = source.id;
        let _ = tokio::task::spawn_blocking(move || lib.set_source_health(id, "unreachable")).await;
        format!("{} is unreachable", source.name)
    }

    async fn probe(&self, file: &MovieFile) -> Option<Probe> {
        if let Some(probe) = &file.probe {
            return Some(probe.clone());
        }
        let probe = rpimc_library::probe::probe(&self.inner.config.ffprobe, file.path.as_ref())
            .await
            .ok()?;
        let lib = self.inner.library.clone();
        let (id, stored) = (file.id, probe.clone());
        let _ = tokio::task::spawn_blocking(move || lib.set_probe(id, &stored)).await;
        Some(probe)
    }

    async fn save_ended(&self, item: Item, ended: &Ended) -> bool {
        let lib = self.inner.library.clone();
        let finished = ended.error.is_none()
            && (ended.eof
                || ended.credits
                || matches!((ended.duration_s, ended.position_s), (Some(d), p) if d > 0.0 && p / d >= WATCHED_SHARE));
        let (position, duration) = (ended.position_s, ended.duration_s);
        let file_id = ended.file_id;
        let saved = tokio::task::spawn_blocking(move || {
            if finished {
                match item {
                    Item::Episode(_) => lib.set_episode_file_watched(file_id),
                    Item::Movie(_) => lib.set_item_watched(item, true),
                }
            } else if position > 0.0 {
                lib.save_item_progress(item, position, duration)
            } else {
                Ok(())
            }
        })
        .await;
        if let Ok(Err(e)) | Err(e) = saved.map_err(anyhow::Error::from) {
            warn!(error = %e, "saving play state failed");
        }
        finished
    }

    async fn finish_process(&self, child: &mut ChildGroup, ended: &mut Ended) {
        if ended.error.is_some() {
            terminate(child).await;
            return;
        }
        let result = tokio::time::timeout(PLAYER_EXIT, child.wait()).await;
        let error = match result {
            Ok(Ok(status)) if status.success() && (ended.eof || ended.stopped) => return,
            Ok(Ok(status)) if !status.success() => format!("mpv exited unexpectedly ({status})"),
            Ok(Ok(_)) => "mpv closed before playback finished".into(),
            Ok(Err(error)) => format!("could not wait for mpv: {error}"),
            Err(_) => {
                terminate(child).await;
                "mpv did not respond".into()
            }
        };
        if !ended.stopped {
            ended.error = Some(error);
        }
    }

    async fn restore_display(&self, change: Option<DisplayChange>) {
        if self
            .inner
            .playback
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .shutting_down
        {
            return;
        }
        let display = &self.inner.display;
        let result = match change {
            Some(DisplayChange::Handoff) => display.restore().await,
            Some(DisplayChange::Refresh) => {
                match display
                    .set_refresh(&self.inner.config.wayland_display, None)
                    .await
                {
                    Ok(()) => Ok(()),
                    Err(error) => {
                        warn!(%error, "could not restore the menu mode; restarting cage");
                        display.restart().await
                    }
                }
            }
            None => return,
        };
        if let Err(error) = result {
            warn!(%error, "restoring the display failed");
        }
    }
}

fn sdr_refresh(fps: f64) -> Option<&'static str> {
    [
        (24000. / 1001., "23.976"),
        (24., "24"),
        (25., "25"),
        (50., "50"),
    ]
    .into_iter()
    .find_map(|(rate, name)| ((rate - fps).abs() < 0.01).then_some(name))
}

/// The chosen version's files, else the best (the library lists the best
/// first); a stack's parts (same edition, part > 0) play in order as one film.
fn pick_version(files: Vec<MovieFile>, chosen: Option<i64>) -> Option<Vec<MovieFile>> {
    let first = chosen
        .and_then(|id| files.iter().find(|f| f.id == id))
        .or(files.first())?
        .clone();
    if first.part == 0 {
        return Some(vec![first]);
    }
    let mut parts: Vec<MovieFile> = files
        .into_iter()
        .filter(|f| f.part > 0 && f.edition == first.edition)
        .collect();
    parts.sort_by_key(|f| f.part);
    Some(parts)
}

struct PlaybackShare {
    source: Source,
    mount: Mount,
}

impl PlaybackShare {
    fn root(&self) -> &Path {
        Path::new(&self.source.path)
    }

    fn is_current(&self) -> bool {
        self.mount.is_current(self.root())
    }
}

async fn terminate(child: &mut ChildGroup) {
    if !child.kill(PLAYER_EXIT).await {
        warn!("mpv did not exit after SIGKILL");
    }
}

struct Ended {
    file_id: i64,
    position_s: f64,
    duration_s: Option<f64>,
    /// The last file reached its end (not quit or an error).
    eof: bool,
    credits: bool,
    stopped: bool,
    error: Option<String>,
}

impl Ended {
    fn premature_eof(&self) -> bool {
        self.duration_s.is_some_and(|duration| {
            let remaining = duration - self.position_s;
            remaining > 10.0 && remaining > duration * 0.05
        })
    }
}

struct NextEpisode {
    file_id: i64,
    item: Item,
    title: String,
    path: String,
    video: VideoStream,
    drm_mode: Option<String>,
}

impl NextEpisode {
    fn append_command(&self) -> Value {
        if let Some(mode) = &self.drm_mode {
            // The packaged HDR mpv recreates the KMS video output when
            // drm-mode changes without exiting or returning to cage.
            json!(["loadfile", self.path, "append", -1, {"drm-mode": mode}])
        } else {
            json!(["loadfile", self.path, "append"])
        }
    }
}

fn hdr_mode(video: Option<&VideoStream>) -> String {
    video.filter(|v| v.fps() > 0.).map_or_else(
        || "preferred".into(),
        |v| format!("3840x2160@{:.3}", v.fps()),
    )
}

async fn next_episode(
    player: &Player,
    item: Item,
    file_id: i64,
    route: Option<Route>,
    previous: Option<&VideoStream>,
) -> Option<NextEpisode> {
    let Item::Episode(id) = item else {
        return None;
    };
    let previous = previous?.clone();
    let lib = player.inner.library.clone();
    let can_handoff = player.inner.owns_display
        && player.inner.config.hdr_enabled
        && player.inner.config.hdr.is_some();
    let match_hdr_mode = route == Some(Route::Handoff)
        && player.inner.config.hdr.as_ref().is_some_and(|hdr| {
            hdr.args
                .iter()
                .rev()
                .find(|arg| arg.starts_with("--drm-mode="))
                .is_some_and(|arg| arg == DRM_MODE_TEMPLATE)
        });
    tokio::task::spawn_blocking(move || -> Result<Option<NextEpisode>> {
        let Some(next) = lib.episode_after(id, file_id)? else {
            return Ok(None);
        };
        let item = Item::Episode(next);
        let Some(file) = lib.item_files(item)?.into_iter().next() else {
            return Ok(None);
        };
        let Some(probe) = file.probe else {
            return Ok(None);
        };
        let Some(video) = probe.video.as_ref() else {
            return Ok(None);
        };
        if route::choose(Some(&probe), can_handoff).ok() != route {
            return Ok(None);
        }
        // The compositor's video output and display rate are configured
        // before launching mpv. KMS uses per-file modes in the HDR playlist.
        if route == Some(Route::InCompositor)
            && ((video.fps() - previous.fps()).abs() > 0.01
                || video.codec != previous.codec
                || video.hdr != previous.hdr)
        {
            return Ok(None);
        }
        Ok(Some(NextEpisode {
            item,
            title: lib.item_title(item)?,
            path: file.path,
            file_id: file.id,
            video: video.clone(),
            drm_mode: match_hdr_mode.then(|| hdr_mode(Some(video))),
        }))
    })
    .await
    .ok()?
    .ok()?
}

/// Follows mpv until it exits: position, pause and end-of-file from
/// observed properties, a status about once a second, and the resume point
/// saved every few seconds so a power cut loses little.
async fn session(
    player: &Player,
    mut ipc: Ipc,
    stop_rx: &mut mpsc::Receiver<()>,
    mut status: PlayerStatus,
    file: MovieFile,
    shares: &[PlaybackShare],
) -> (Item, Ended) {
    let inner = &player.inner;
    let mut item = status.item.unwrap_or(Item::Movie(0));
    let file_id = file.id;
    let video = file.probe.as_ref().and_then(|probe| probe.video.as_ref());
    let mut next = next_episode(player, item, file_id, status.route, video).await;
    let mut queued = false;
    let mut countdown = None;
    for (id, name) in [
        (1, "time-pos"),
        (2, "duration"),
        (3, "pause"),
        (4, "chapter-metadata/by-key/title"),
    ] {
        let _ = ipc.command(json!(["observe_property", id, name])).await;
    }
    let mut ended = Ended {
        file_id,
        position_s: status.position_s,
        duration_s: None,
        eof: false,
        credits: false,
        stopped: false,
        error: None,
    };
    let mut last_saved = Instant::now();
    let mut last_motion = Instant::now();
    let mut opened = false;
    let opening = Instant::now();
    // mpv can report the seek target as time-pos before reading a frame
    // there. Keep the last playable position if the share goes away.
    let mut seeking = false;
    let mut pending_position = None;
    let mut shutdown = None;
    let mut heartbeat = tokio::time::interval(Duration::from_secs(1));
    heartbeat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let (key_tx, mut input) = mpsc::channel::<&'static str>(32);
    #[cfg(target_os = "linux")]
    {
        *inner.remote.lock().unwrap_or_else(|e| e.into_inner()) = Some(key_tx.clone());
    }
    #[cfg(target_os = "linux")]
    let _input_devices = (status.route == Some(Route::Handoff))
        .then(|| evdev_input::listen_keyboard(key_tx.clone()));
    let _key_tx = key_tx;
    let mut paused = false;

    loop {
        tokio::select! {
            line = ipc.reader.next_line() => {
                let Ok(Some(line)) = line else { break };
                let Ok(msg) = serde_json::from_str::<Value>(&line) else { continue };
                match msg["event"].as_str() {
                    Some("property-change") => match msg["name"].as_str() {
                        Some("time-pos") => if let Some(p) = msg["data"].as_f64() {
                            opened = true;
                            if ended.position_s == p {
                                continue;
                            }
                            if seeking {
                                let previous = pending_position.replace(p);
                                if previous.is_none_or(|previous| p <= previous) {
                                    continue;
                                }
                                seeking = false;
                            }
                            ended.position_s = p;
                            last_motion = Instant::now();
                        },
                        Some("duration") => ended.duration_s = msg["data"].as_f64(),
                        Some("pause") => {
                            let pause = msg["data"] == true;
                            if paused != pause {
                                last_motion = Instant::now();
                                paused = pause;
                            }
                        }
                        Some("chapter-metadata/by-key/title") => if let Some(title) = msg["data"].as_str() {
                            ended.credits |= matches!(title.trim().to_ascii_lowercase().as_str(), "credits" | "end credits" | "closing credits" | "ending credits");
                        },
                        _ => {}
                    },
                    Some("seek") if !shares.is_empty() => {
                        seeking = true;
                        pending_position = None;
                        last_motion = Instant::now();
                    }
                    Some("file-loaded" | "playback-restart") => {
                        opened = true;
                        last_motion = Instant::now();
                    }
                    Some("end-file") => {
                        ended.eof = msg["reason"] == "eof";
                        ended.stopped |= msg["reason"] == "quit" || msg["reason"] == "stop";
                        if !ended.stopped && (msg["reason"] == "error"
                            || (!shares.is_empty() && ended.eof && ended.premature_eof()))
                        {
                            for share in shares {
                                if !share.is_current() || network::check_root(share.root()).await.is_err() {
                                    ended.error = Some(player.share_lost(&share.source).await);
                                    break;
                                }
                            }
                            ended.error.get_or_insert_with(|| {
                                let reason = msg["file_error"].as_str().unwrap_or("the media could not be read");
                                format!("mpv could not play the file: {reason}")
                            });
                            break;
                        }
                    }
                    Some("start-file") => {
                        if ended.eof && queued && let Some(now_playing) = next.take() {
                            player.save_ended(item, &ended).await;
                            item = now_playing.item;
                            status.item = Some(item);
                            status.title = Some(now_playing.title);
                            status.position_s = 0.;
                            status.duration_s = None;
                            let _ = ipc.command(json!(["set_property", "force-media-title", status.title])).await;
                            ended = Ended { file_id: now_playing.file_id, position_s: 0., duration_s: None, eof: false, credits: false, stopped: false, error: None };
                            next = next_episode(player, item, now_playing.file_id, status.route, Some(&now_playing.video)).await;
                            queued = false;
                            countdown = None;
                            last_saved = Instant::now();
                        }
                        // A new file of a stack may still be part of the film.
                        ended.eof = false;
                        seeking = false;
                        pending_position = None;
                        last_motion = Instant::now();
                    }
                    _ => {}
                }
            }
            _ = stop_rx.recv(), if shutdown.is_none() => {
                ended.stopped = true;
                shutdown = Some(Instant::now());
                if ipc.command(json!(["quit"])).await.is_err() {
                    break;
                }
            }
            Some(key) = input.recv() => {
                let _ = ipc.command(json!(["keypress", key])).await;
            }
            _ = heartbeat.tick() => {
                if shutdown.is_some_and(|at| at.elapsed() >= PLAYER_EXIT) {
                    break;
                }
                if shutdown.is_none() && !ended.eof {
                    if !opened && shares.is_empty() && opening.elapsed() >= MEDIA_LOAD_TIMEOUT {
                        ended.error = Some("mpv did not load the media in time".into());
                        break;
                    }
                    if let Some(share) = shares.iter().find(|share| !share.is_current()) {
                        ended.error = Some(player.share_lost(&share.source).await);
                        break;
                    }
                    if !shares.is_empty() && !paused && last_motion.elapsed() >= SHARE_STALL {
                        for share in shares {
                            if network::check_root(share.root()).await.is_err() {
                                ended.error = Some(player.share_lost(&share.source).await);
                                break;
                            }
                        }
                        ended.error.get_or_insert_with(|| "Playback stopped receiving data from the share".into());
                        break;
                    }
                }
                if opened {
                    status.state = if paused { PlayerState::Paused } else { PlayerState::Playing };
                }
                status.position_s = ended.position_s;
                status.duration_s = ended.duration_s;
                inner.status.send_replace(status.clone());
                if let Some(episode) = &next {
                    let remaining = ended.duration_s.map(|d| d - ended.position_s);
                    let seconds = remaining.filter(|remaining| *remaining > 0. && *remaining <= UP_NEXT_S).map(|remaining| remaining.ceil() as u64);
                    if let Some(seconds) = seconds {
                        if !queued {
                            queued = ipc.command(episode.append_command()).await.is_ok();
                        }
                        if queued && countdown != Some(seconds) {
                            let _ = ipc.command(json!(["script-message", "rpimc-next-episode", episode.title, seconds.to_string()])).await;
                        }
                    }
                    countdown = seconds;
                }
                if last_saved.elapsed() >= SAVE_EVERY && ended.position_s > MIN_RESUME_S {
                    let lib = inner.library.clone();
                    let (p, d) = (ended.position_s, ended.duration_s);
                    let _ = tokio::task::spawn_blocking(move || lib.save_item_progress(item, p, d)).await;
                    last_saved = Instant::now();
                }
            }
        }
    }
    #[cfg(target_os = "linux")]
    inner
        .remote
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take();
    (item, ended)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(id: i64, part: u32, edition: Option<&str>) -> MovieFile {
        MovieFile {
            id,
            path: format!("/m/{id}.mkv"),
            edition: edition.map(Into::into),
            part,
            probe: None,
        }
    }

    #[test]
    fn best_single_file_wins() {
        let picked = pick_version(vec![file(1, 0, Some("4K")), file(2, 0, None)], None).unwrap();
        assert_eq!(picked.iter().map(|f| f.id).collect::<Vec<_>>(), [1]);
    }

    #[test]
    fn stacks_play_their_parts_in_order() {
        let picked = pick_version(
            vec![file(2, 2, None), file(1, 1, None), file(9, 1, Some("Cut"))],
            None,
        )
        .unwrap();
        assert_eq!(picked.iter().map(|f| f.id).collect::<Vec<_>>(), [1, 2]);
    }

    #[test]
    fn nothing_present_plays_nothing() {
        assert!(pick_version(vec![], None).is_none());
    }

    #[test]
    fn hdr_next_episode_sets_its_own_drm_mode() {
        let video = VideoStream {
            fps_num: 24000,
            fps_den: 1001,
            ..Default::default()
        };
        let next = NextEpisode {
            file_id: 2,
            item: Item::Episode(2),
            title: "Episode 2".into(),
            path: "/shows/episode 2.mkv".into(),
            drm_mode: Some(hdr_mode(Some(&video))),
            video,
        };
        assert_eq!(
            next.append_command(),
            json!([
                "loadfile", "/shows/episode 2.mkv", "append", -1,
                {"drm-mode": "3840x2160@23.976"}
            ])
        );
    }

    #[test]
    fn a_chosen_version_wins() {
        let picked = pick_version(vec![file(1, 0, Some("4K")), file(2, 0, None)], Some(2)).unwrap();
        assert_eq!(picked.iter().map(|f| f.id).collect::<Vec<_>>(), [2]);
        let picked = pick_version(
            vec![
                file(1, 0, None),
                file(9, 2, Some("Cut")),
                file(8, 1, Some("Cut")),
            ],
            Some(9),
        )
        .unwrap();
        assert_eq!(
            picked.iter().map(|f| f.id).collect::<Vec<_>>(),
            [8, 9],
            "the whole stack, in order"
        );
    }
}
