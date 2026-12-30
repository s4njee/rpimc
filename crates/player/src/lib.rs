//! Playback: one film at a time through mpv as a child process.
//!
//! SDR plays inside cage as a Wayland window above the UI. HDR needs mpv to
//! drive KMS itself, so the display is released for it and restored after
//! (plan.md 5.1; measured in spike/README.md).

mod ipc;
mod keys;
mod route;

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use rpimc_display::{OutputMode, Supervisor, pick_mode};
use rpimc_library::probe::VideoStream;
use rpimc_library::{Item, Library, MovieFile, PlayState, Probe};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::process::Command;
use tokio::sync::{broadcast, mpsc};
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
    /// mpv arguments for SDR. Unset: chosen by codec when rpimc owns the
    /// display (see `pi_sdr_args`), a plain fullscreen window on a desktop.
    pub sdr_args: Option<Vec<String>>,
    /// cage's Wayland socket, for SDR players launched by rpimc outside cage.
    pub wayland_display: String,
    pub hdr: Option<HdrConfig>,
}

/// The HDR handoff player: Atrium's patched mpv on KMS.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HdrConfig {
    pub mpv: String,
    /// `{mode}` becomes the TV mode that suits the film, or "preferred".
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

impl Default for PlayerConfig {
    fn default() -> Self {
        Self {
            mpv: "mpv".into(),
            ffprobe: "ffprobe".into(),
            sdr_args: None,
            wayland_display: "wayland-0".into(),
            hdr: None,
        }
    }
}

/// HEVC: decoded frames go to cage without a copy, the only path that keeps
/// up at 4K. This output takes nothing but hardware-decoded frames.
const PI_HEVC_ARGS: &[&str] = &[
    "--vo=dmabuf-wayland",
    "--hwdec=drm",
    "--fs",
    "--ao=pipewire",
];
/// H.264 the Pi 4's decoder handles. On a Pi 5, which has none, mpv falls
/// back to software by itself.
const PI_H264_ARGS: &[&str] = &[
    "--vo=gpu",
    "--gpu-context=wayland",
    "--profile=fast",
    "--hwdec=v4l2m2m-copy",
    "--fs",
    "--ao=pipewire",
];
/// No Pi has hardware for the rest, 10-bit H.264 (much anime) included.
const PI_SOFTWARE_ARGS: &[&str] = &[
    "--vo=gpu",
    "--gpu-context=wayland",
    "--profile=fast",
    "--hwdec=no",
    "--fs",
    "--ao=pipewire",
];

fn pi_sdr_args(video: Option<&VideoStream>) -> &'static [&'static str] {
    match video {
        Some(v) if v.codec == "hevc" => PI_HEVC_ARGS,
        // The decoder is asked only for what it can do: handed 10-bit or 4K
        // it may show garbage instead of failing.
        Some(v) if v.codec == "h264" && v.bit_depth == 8 && v.width <= 1920 && v.height <= 1088 => {
            PI_H264_ARGS
        }
        _ => PI_SOFTWARE_ARGS,
    }
}

const DESKTOP_SDR_ARGS: &[&str] = &["--fs", "--hwdec=auto"];

/// Remote-friendly keys, on top of mpv's defaults.
const INPUT_CONF: &str = "\
ESC quit
BS quit
ENTER cycle pause
SPACE cycle pause
LEFT seek -10
RIGHT seek 30
UP seek 300
DOWN seek -300
i script-binding stats/display-stats-toggle
a cycle audio
s cycle sub
";

/// Played past this share counts as watched even without reaching the end.
const WATCHED_SHARE: f64 = 0.9;
/// Resume points closer to the start than this are not worth offering.
const MIN_RESUME_S: f64 = 30.0;
const SAVE_EVERY: Duration = Duration::from_secs(10);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "lowercase")]
#[ts(export)]
pub enum PlayerState {
    Starting,
    Playing,
    Paused,
    Idle,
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
    /// Why the last playback failed to start, if it did.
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
    owns_display: bool,
    display: Supervisor,
    library: Arc<Library>,
    status: broadcast::Sender<PlayerStatus>,
    stop: Mutex<Option<mpsc::Sender<()>>>,
    socket: PathBuf,
}

impl Player {
    pub fn new(
        config: PlayerConfig,
        display: Supervisor,
        owns_display: bool,
        library: Arc<Library>,
    ) -> Self {
        let runtime = std::env::var_os("XDG_RUNTIME_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir);
        Self {
            inner: Arc::new(Inner {
                config,
                owns_display,
                display,
                library,
                status: broadcast::channel(64).0,
                stop: Mutex::new(None),
                socket: runtime.join(format!("rpimc-mpv-{}.sock", std::process::id())),
            }),
        }
    }

    /// Status updates: on every state change and about once a second while playing.
    pub fn subscribe(&self) -> broadcast::Receiver<PlayerStatus> {
        self.inner.status.subscribe()
    }

    pub fn busy(&self) -> bool {
        self.inner
            .stop
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_some()
    }

    /// Starts a film or episode and returns once mpv is running.
    /// `from_start` ignores the resume point; `file_id` picks a version
    /// (else the best one).
    pub async fn play(&self, item: Item, from_start: bool, file_id: Option<i64>) -> Result<Route> {
        let (stop_tx, stop_rx) = mpsc::channel(1);
        {
            let mut stop = self.inner.stop.lock().unwrap_or_else(|e| e.into_inner());
            if stop.is_some() {
                bail!("something is already playing");
            }
            *stop = Some(stop_tx);
        }
        // In its own task: the request comes from Chromium, and stopping cage
        // for HDR closes its connection, which drops the request's future.
        // Dropped half way, cage would never come back.
        let player = self.clone();
        tokio::spawn(async move {
            let result = player.start(item, from_start, file_id, stop_rx).await;
            if let Err(e) = &result {
                *player.inner.stop.lock().unwrap_or_else(|e| e.into_inner()) = None;
                let mut status = PlayerStatus::idle();
                status.error = Some(format!("{e:#}"));
                let _ = player.inner.status.send(status);
            }
            result
        })
        .await?
    }

    /// Asks mpv to quit; the session saves the resume point as it ends.
    pub async fn stop(&self) {
        let tx = self
            .inner
            .stop
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        if let Some(tx) = tx {
            let _ = tx.send(()).await;
        }
    }

    async fn start(
        &self,
        item: Item,
        from_start: bool,
        file_id: Option<i64>,
        stop_rx: mpsc::Receiver<()>,
    ) -> Result<Route> {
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
        let files = pick_version(files, file_id).context("no file of this film is present")?;
        let probe = self.probe(item, &files[0]).await;
        let route = route::choose(
            probe.as_ref(),
            inner.owns_display && inner.config.hdr.is_some(),
        )?;

        let status = PlayerStatus {
            state: PlayerState::Starting,
            item: Some(item),
            title: Some(title.clone()),
            route: Some(route),
            ..PlayerStatus::idle()
        };
        let _ = inner.status.send(status.clone());
        let launched = self
            .launch(status, files, probe, from_start, state, stop_rx)
            .await;
        if launched.is_err() {
            // Whatever failed, the menus must come back.
            self.restore_screen(route).await;
        }
        launched.map(|()| route)
    }

    /// Prepares the screen, starts mpv and follows it in the background. On
    /// an error the screen is left as it is: the caller restores it.
    async fn launch(
        &self,
        mut status: PlayerStatus,
        files: Vec<MovieFile>,
        probe: Option<Probe>,
        from_start: bool,
        state: PlayState,
        stop_rx: mpsc::Receiver<()>,
    ) -> Result<()> {
        let inner = &self.inner;
        let route = status.route.context("no route chosen")?;
        let item = status.item.context("nothing to play")?;
        let title = status.title.clone().unwrap_or_default();
        let video = probe.as_ref().and_then(|p| p.video.as_ref());
        let mode = match video {
            Some(v) => self.film_mode(v).await,
            None => None,
        };

        let input_conf = inner.socket.with_extension("input.conf");
        tokio::fs::write(&input_conf, INPUT_CONF).await?;
        let _ = tokio::fs::remove_file(&inner.socket).await;

        let mut cmd = match route {
            Route::InCompositor => {
                if let Some(mode) = mode.filter(|m| !m.current) {
                    match inner
                        .display
                        .set_output_mode(&inner.config.wayland_display, mode)
                        .await
                    {
                        Ok(()) => info!(%mode, "TV switched to the film's mode"),
                        Err(e) => {
                            warn!(%mode, error = %format!("{e:#}"), "switching the TV's mode failed; the film may judder")
                        }
                    }
                }
                let mut c = Command::new(&inner.config.mpv);
                match &inner.config.sdr_args {
                    Some(args) => c.args(args),
                    None if inner.owns_display => c.args(pi_sdr_args(video)),
                    None => c.args(DESKTOP_SDR_ARGS),
                };
                if inner.owns_display && std::env::var_os("WAYLAND_DISPLAY").is_none() {
                    c.env("WAYLAND_DISPLAY", &inner.config.wayland_display);
                }
                c
            }
            Route::Handoff => {
                let hdr = inner
                    .config
                    .hdr
                    .as_ref()
                    .context("no [player.hdr] configured")?;
                // The TV's own mode when none suits: mpv exits on a mode the
                // TV lacks.
                let mode = mode.map_or("preferred".into(), |m| m.to_string());
                inner.display.release().await?;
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
                    match Command::new(&pre[0]).args(&pre[1..]).output().await {
                        Ok(out) if out.status.success() => {}
                        Ok(out) => {
                            warn!(cmd = %pre[0], stderr = %String::from_utf8_lossy(&out.stderr).trim(), "pre-play command failed")
                        }
                        Err(e) => warn!(cmd = %pre[0], error = %e, "pre-play command failed"),
                    }
                }
                let mut c = Command::new(&hdr.mpv);
                c.args(hdr.args.iter().map(|a| a.replace("{mode}", &mode)));
                c
            }
        };
        cmd.arg(format!("--input-ipc-server={}", inner.socket.display()))
            .arg(format!("--input-conf={}", input_conf.display()))
            .arg(format!("--force-media-title={title}"))
            .arg("--keep-open=no")
            // No terminal status line in the journal; warnings still log.
            .arg("--quiet")
            .kill_on_drop(true);
        let stacked = files.len() > 1;
        if !from_start && !stacked && !state.watched && state.position_s >= MIN_RESUME_S {
            cmd.arg(format!("--start={:.1}", state.position_s));
            status.position_s = state.position_s;
        }
        for f in &files {
            cmd.arg(&f.path);
        }

        // Dropping the child on an error kills it (kill_on_drop).
        let mut child = cmd.spawn().context("starting mpv")?;
        let ipc = match Ipc::connect(&inner.socket, &mut child, Duration::from_secs(10)).await {
            Ok(ipc) => ipc,
            Err(e) => {
                // Gone for certain before cage wants the display back.
                let _ = child.kill().await;
                return Err(e);
            }
        };
        let keys = (route == Route::Handoff).then(keys::listen);
        info!(?item, %title, ?route, "playing");

        let player = self.clone();
        tokio::spawn(async move {
            let ended = session(&player, ipc, &mut child, stop_rx, keys, status).await;
            let _ = child.wait().await;
            player.finish(item, route, ended).await;
        });
        Ok(())
    }

    /// The TV mode for this film, if rpimc owns the display and one suits.
    async fn film_mode(&self, video: &VideoStream) -> Option<OutputMode> {
        let inner = &self.inner;
        if !inner.owns_display {
            return None;
        }
        match inner
            .display
            .output_modes(&inner.config.wayland_display)
            .await
        {
            Ok(modes) => pick_mode(&modes, video.width, video.height, video.fps()),
            Err(e) => {
                warn!(error = %format!("{e:#}"), "reading the TV's modes failed; the film may judder");
                None
            }
        }
    }

    /// Gives the screen back to the menus, in their own mode.
    async fn restore_screen(&self, route: Route) {
        let inner = &self.inner;
        let restored = match route {
            Route::Handoff => inner.display.restore().await,
            Route::InCompositor => {
                inner
                    .display
                    .restore_output_mode(&inner.config.wayland_display)
                    .await
            }
        };
        if let Err(e) = restored {
            warn!(error = %format!("{e:#}"), "restoring the display failed");
        }
    }

    async fn probe(&self, item: Item, file: &MovieFile) -> Option<Probe> {
        if let Some(probe) = &file.probe {
            return Some(probe.clone());
        }
        let probe = rpimc_library::probe::probe(&self.inner.config.ffprobe, file.path.as_ref())
            .await
            .ok()?;
        if matches!(item, Item::File(_)) {
            // Not in the file table: its id there is another file's.
            return Some(probe);
        }
        let lib = self.inner.library.clone();
        let (id, stored) = (file.id, probe.clone());
        let _ = tokio::task::spawn_blocking(move || lib.set_probe(id, &stored)).await;
        Some(probe)
    }

    async fn finish(&self, item: Item, route: Route, ended: Ended) {
        let lib = self.inner.library.clone();
        let finished = ended.eof
            || matches!((ended.duration_s, ended.position_s), (Some(d), p) if d > 0.0 && p / d >= WATCHED_SHARE);
        let saved = tokio::task::spawn_blocking(move || {
            if finished {
                lib.set_item_watched(item, true)
            } else if ended.position_s > 0.0 {
                lib.save_item_progress(item, ended.position_s, ended.duration_s)
            } else {
                Ok(())
            }
        })
        .await;
        if let Ok(Err(e)) | Err(e) = saved.map_err(anyhow::Error::from) {
            warn!(error = %e, "saving play state failed");
        }
        self.restore_screen(route).await;
        *self.inner.stop.lock().unwrap_or_else(|e| e.into_inner()) = None;
        info!(
            ?item,
            finished,
            position_s = ended.position_s,
            "playback ended"
        );
        let _ = self.inner.status.send(PlayerStatus::idle());
    }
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

struct Ended {
    position_s: f64,
    duration_s: Option<f64>,
    /// The last file reached its end (not quit or an error).
    eof: bool,
}

async fn next_key(keys: &mut Option<mpsc::Receiver<&'static str>>) -> Option<&'static str> {
    match keys {
        Some(keys) => keys.recv().await,
        None => std::future::pending().await,
    }
}

/// Follows mpv until it exits: position, pause and end-of-file from
/// observed properties, a status about once a second, and the resume point
/// saved every few seconds so a power cut loses little.
async fn session(
    player: &Player,
    mut ipc: Ipc,
    child: &mut tokio::process::Child,
    mut stop_rx: mpsc::Receiver<()>,
    mut keys: Option<mpsc::Receiver<&'static str>>,
    mut status: PlayerStatus,
) -> Ended {
    let inner = &player.inner;
    let item = status.item.unwrap_or(Item::Movie(0));
    for (id, name) in [(1, "time-pos"), (2, "duration"), (3, "pause")] {
        let _ = ipc.command(json!(["observe_property", id, name])).await;
    }
    let mut ended = Ended {
        position_s: status.position_s,
        duration_s: None,
        eof: false,
    };
    let mut last_sent = Instant::now();
    let mut last_saved = Instant::now();
    status.state = PlayerState::Playing;
    let _ = inner.status.send(status.clone());

    loop {
        tokio::select! {
            line = ipc.reader.next_line() => {
                let Ok(Some(line)) = line else { break };
                let Ok(msg) = serde_json::from_str::<Value>(&line) else { continue };
                match msg["event"].as_str() {
                    Some("property-change") => match msg["name"].as_str() {
                        Some("time-pos") => if let Some(p) = msg["data"].as_f64() { ended.position_s = p },
                        Some("duration") => ended.duration_s = msg["data"].as_f64(),
                        Some("pause") => {
                            status.state = if msg["data"] == true { PlayerState::Paused } else { PlayerState::Playing };
                            last_sent = Instant::now() - Duration::from_secs(2);
                        }
                        _ => {}
                    },
                    Some("end-file") => ended.eof = msg["reason"] == "eof",
                    // A new file of a stack: it may still end the film.
                    Some("start-file") => ended.eof = false,
                    _ => {}
                }
            }
            _ = stop_rx.recv() => {
                let _ = ipc.command(json!(["quit"])).await;
            }
            Some(key) = next_key(&mut keys) => {
                let _ = ipc.command(json!(["keypress", key])).await;
            }
            _ = child.wait() => break,
        }
        if last_sent.elapsed() >= Duration::from_secs(1) {
            status.position_s = ended.position_s;
            status.duration_s = ended.duration_s;
            let _ = inner.status.send(status.clone());
            last_sent = Instant::now();
        }
        if last_saved.elapsed() >= SAVE_EVERY && ended.position_s > MIN_RESUME_S {
            let lib = inner.library.clone();
            let (p, d) = (ended.position_s, ended.duration_s);
            tokio::task::spawn_blocking(move || lib.save_item_progress(item, p, d));
            last_saved = Instant::now();
        }
    }
    ended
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
    fn arguments_follow_the_codec() {
        let args = |codec: &str, width, height, bit_depth| {
            let video = VideoStream {
                codec: codec.into(),
                width,
                height,
                bit_depth,
                ..Default::default()
            };
            pi_sdr_args(Some(&video))
        };
        assert_eq!(args("hevc", 3840, 2160, 10), PI_HEVC_ARGS);
        assert_eq!(args("h264", 1920, 1080, 8), PI_H264_ARGS);
        assert_eq!(args("h264", 1920, 1080, 10), PI_SOFTWARE_ARGS);
        assert_eq!(args("h264", 3840, 2160, 8), PI_SOFTWARE_ARGS);
        assert_eq!(args("av1", 1920, 1080, 10), PI_SOFTWARE_ARGS);
        assert_eq!(pi_sdr_args(None), PI_SOFTWARE_ARGS);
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
