//! Other full-screen programs (a PC stream, an emulator) as a window inside
//! cage, above the UI. They share the players' one-at-a-time gate.

use std::ffi::OsString;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, Result};
use rpimc_display::{ChildGroup, pick_mode};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{ChildStderr, Command};
use tokio::sync::{mpsc, oneshot};
use tracing::{info, warn};

use crate::{DisplayChange, Player, PlayerState, PlayerStatus};

/// How long a program gets to save and exit on SIGTERM before SIGKILL.
const APP_EXIT: Duration = Duration::from_secs(5);

/// A program to run in place of the menus.
#[derive(Clone, Debug, Default)]
pub struct App {
    /// Shown as the player status title and in errors.
    pub name: String,
    pub program: OsString,
    pub args: Vec<OsString>,
    pub env: Vec<(OsString, OsString)>,
    /// Width, height and frame rate the TV should suit while it runs. None
    /// keeps the menus' mode.
    pub mode: Option<(u32, u32, f64)>,
}

impl Player {
    /// Starts `app` and returns once it is running. The menus come back when
    /// it exits, on [`Player::stop`], on a TV remote's Back or Stop, and when
    /// the leave buttons are held (`evdev_input::leave_held`). Its gamepads
    /// are free for it to open meanwhile.
    pub async fn launch(&self, app: App) -> Result<()> {
        let (reply, result) = oneshot::channel();
        let status = PlayerStatus {
            state: PlayerState::Starting,
            title: Some(app.name.clone()),
            ..PlayerStatus::idle()
        };
        let player = self.clone();
        self.begin(status, |stop| async move {
            player.run_app(app, stop, reply).await;
        })?;
        result.await.context("the program's task stopped")?
    }

    async fn run_app(
        &self,
        app: App,
        mut stop: mpsc::Receiver<()>,
        reply: oneshot::Sender<Result<()>>,
    ) {
        let mut display = None;
        let mut reply = Some(reply);
        #[cfg(target_os = "linux")]
        self.lend_pads(true).await;
        let result = self
            .app_session(&app, &mut stop, &mut display, &mut reply)
            .await
            .with_context(|| app.name.clone());
        #[cfg(target_os = "linux")]
        {
            self.set_remote(None);
            self.lend_pads(false).await;
        }
        self.restore_display(display).await;

        let mut terminal = PlayerStatus::idle();
        match &result {
            Ok(()) => info!(app = %app.name, "program ended"),
            Err(error) => {
                let error = format!("{error:#}");
                warn!(app = %app.name, %error, "program failed");
                terminal.title = Some(app.name);
                terminal.error = Some(error);
            }
        }
        self.finish(terminal);
        if let Some(reply) = reply {
            let _ = reply.send(result);
        }
    }

    async fn app_session(
        &self,
        app: &App,
        stop: &mut mpsc::Receiver<()>,
        display: &mut Option<DisplayChange>,
        started: &mut Option<oneshot::Sender<Result<()>>>,
    ) -> Result<()> {
        let inner = &self.inner;
        let (key_tx, mut keys) = mpsc::channel::<&'static str>(32);
        #[cfg(target_os = "linux")]
        self.set_remote(Some(key_tx.clone()));
        // Kept, so that `keys` waits instead of ending where nobody sends.
        let _key_tx = key_tx;

        if inner.owns_display
            && let Some((width, height, fps)) = app.mode
        {
            let socket = &inner.config.wayland_display;
            let modes = inner.display.output_modes(socket).await.unwrap_or_default();
            if let Some(mode) = pick_mode(&modes, width, height, fps).filter(|mode| !mode.current) {
                *display = Some(DisplayChange::Refresh);
                if let Err(error) = inner.display.set_output_mode(socket, Some(mode)).await {
                    warn!(%mode, error = %format!("{error:#}"), "cannot switch the TV's mode");
                }
            }
        }
        if stop.try_recv().is_ok() {
            return Ok(());
        }

        let mut command = Command::new(&app.program);
        command
            .args(&app.args)
            .stdin(Stdio::null())
            .stderr(Stdio::piped());
        if inner.owns_display {
            command.env("WAYLAND_DISPLAY", &inner.config.wayland_display);
        }
        command.envs(app.env.iter().map(|(name, value)| (name, value)));
        let mut child = ChildGroup::spawn(&mut command)
            .with_context(|| format!("starting {}", app.program.display()))?;
        info!(app = %app.name, pid = child.child.id(), "program started");
        let last_line = Arc::new(Mutex::new(String::new()));
        let mut stderr = child
            .child
            .stderr
            .take()
            .map(|stderr| tokio::spawn(forward_stderr(stderr, last_line.clone())));

        inner.status.send_modify(|s| s.state = PlayerState::Playing);
        if let Some(started) = started.take() {
            let _ = started.send(Ok(()));
        }

        #[cfg(target_os = "linux")]
        let leave = crate::evdev_input::leave_held(inner.owns_display);
        #[cfg(not(target_os = "linux"))]
        let leave = std::future::pending::<()>();
        tokio::pin!(leave);
        let exited = loop {
            tokio::select! {
                status = child.wait() => break Some(status),
                _ = stop.recv() => break None,
                () = &mut leave => break None,
                Some(key) = keys.recv() => if matches!(key, "ESC" | "BS" | "STOP") {
                    break None;
                },
            }
        };
        let Some(status) = exited else {
            child.terminate();
            if tokio::time::timeout(APP_EXIT, child.wait()).await.is_err() {
                crate::terminate(&mut child).await;
            }
            return Ok(());
        };
        let status = status.context("waiting for it to exit")?;
        if status.success() {
            return Ok(());
        }
        // The exit can arrive before the last line. A helper that outlives
        // the program may hold the pipe open, so don't wait for its end.
        if let Some(stderr) = &mut stderr {
            let _ = tokio::time::timeout(Duration::from_millis(300), stderr).await;
        }
        let line = last_line.lock().unwrap_or_else(|e| e.into_inner()).clone();
        if line.is_empty() {
            anyhow::bail!("it stopped unexpectedly ({status})");
        }
        anyhow::bail!("{line} ({status})");
    }

    /// Lets go of every gamepad, or takes them back, and waits until that has
    /// happened: an exclusive grab would leave the program without input.
    #[cfg(target_os = "linux")]
    async fn lend_pads(&self, lend: bool) {
        if !self.inner.owns_display {
            return;
        }
        let pads = &self.inner.pads;
        pads.wanted.send_replace(lend);
        let mut lent = pads.lent.subscribe();
        let done = lent.wait_for(|lent| *lent == lend);
        if tokio::time::timeout(Duration::from_secs(2), done)
            .await
            .is_err()
        {
            warn!(lend, "the gamepads did not change hands in time");
        }
    }

    #[cfg(target_os = "linux")]
    fn set_remote(&self, keys: Option<mpsc::Sender<&'static str>>) {
        *self.inner.remote.lock().unwrap_or_else(|e| e.into_inner()) = keys;
    }
}

/// Passes the program's messages on to the journal and keeps the last one.
async fn forward_stderr(stderr: ChildStderr, last: Arc<Mutex<String>>) {
    let mut lines = BufReader::new(stderr).split(b'\n');
    while let Ok(Some(line)) = lines.next_segment().await {
        let line = String::from_utf8_lossy(&line);
        eprintln!("{line}");
        let line = line.trim();
        if !line.is_empty() {
            *last.lock().unwrap_or_else(|e| e.into_inner()) = line.chars().take(300).collect();
        }
    }
}
