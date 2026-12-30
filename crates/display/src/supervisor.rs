use std::process::ExitStatus;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow};
use serde::Deserialize;
use tokio::process::Command;
use tokio::sync::{mpsc, oneshot, watch};
use tracing::{info, warn};

use crate::ChildGroup;
use crate::cage::{CageConfig, FALLBACK};
use crate::drm_master::{card_for_connector, wait_display_free};
use crate::output::{OutputMode, parse_modes};

/// Who owns the screen.
#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum DisplayMode {
    /// Development: the UI is any browser; release and restore do nothing.
    #[default]
    None,
    /// The Pi: rpimc runs cage + Chromium and hands KMS to HDR players.
    Cage,
}

enum Request {
    Release(oneshot::Sender<Result<()>>),
    Restore(oneshot::Sender<()>),
    Restart(oneshot::Sender<()>),
    Shutdown(oneshot::Sender<()>),
}

/// Handle to the task that owns cage. Cheap to clone.
#[derive(Clone)]
pub struct Supervisor {
    tx: mpsc::Sender<Request>,
    cage: Option<CageConfig>,
}

/// The player needs a supervisor handle to build the HTTP routes. Keep the
/// receiver here until the server can serve the first browser request.
pub struct PendingDisplay {
    cage: Option<CageConfig>,
    rx: mpsc::Receiver<Request>,
}

impl PendingDisplay {
    /// Each change on `ready` means a new UI has mounted.
    pub fn start<T: Send + Sync + 'static>(self, url: String, ready: watch::Receiver<T>) {
        tokio::spawn(async move {
            match self.cage {
                Some(config) => run_cage(config, url, self.rx, ready).await,
                None => run_headless(self.rx).await,
            }
        });
    }
}

/// Chromium can stay alive indefinitely on an error page.
const UI_READY_TIMEOUT: Duration = Duration::from_secs(15);
/// How long cage gets to exit on SIGTERM before SIGKILL.
const STOP_GRACE: Duration = Duration::from_secs(5);
/// How long after cage exits the kernel may take to drop its DRM master.
const MASTER_FREE_TIMEOUT: Duration = Duration::from_secs(3);
/// A cage that ran this long counts as healthy and resets the restart backoff.
const HEALTHY_RUN: Duration = Duration::from_secs(60);
const MAX_BACKOFF: Duration = Duration::from_secs(30);

impl Supervisor {
    pub fn prepare(mode: DisplayMode, config: CageConfig) -> (Self, PendingDisplay) {
        let (tx, rx) = mpsc::channel(8);
        let cage = (mode == DisplayMode::Cage).then_some(config);
        (
            Self {
                tx,
                cage: cage.clone(),
            },
            PendingDisplay { cage, rx },
        )
    }

    /// The modes the TV offers, asked of the running cage at `socket`.
    pub async fn output_modes(&self, socket: &str) -> Result<Vec<OutputMode>> {
        let Some(config) = &self.cage else {
            return Ok(Vec::new());
        };
        let listing = randr(config, socket, &[]).await?;
        Ok(parse_modes(&listing, &config.connector))
    }

    /// Switches the running cage to `mode`, or back to the menus' own with
    /// None. The scale keeps the UI behind a film at its 1080p layout.
    pub async fn set_output_mode(&self, socket: &str, mode: Option<OutputMode>) -> Result<()> {
        let Some(config) = &self.cage else {
            return Ok(());
        };
        let menus = mode.is_none();
        let (mode, scale) = match mode {
            Some(mode) => (mode.to_string(), (mode.height / 1080).max(1)),
            None => (config.output_mode.clone(), config.scale),
        };
        let scale = scale.to_string();
        let output = config.connector.as_str();
        let args = ["--output", output, "--mode", &mode, "--scale", &scale];
        let mut set = randr(config, socket, &args).await;
        if menus && set.is_err() {
            let (mode, scale) = FALLBACK;
            let args = ["--output", output, "--mode", mode, "--scale", scale];
            set = randr(config, socket, &args).await;
        }
        set.with_context(|| format!("setting {output} to {mode}"))?;
        Ok(())
    }

    /// Stops cage and returns once no process is DRM master, so a player
    /// can drive KMS. Call [`Supervisor::restore`] when it is done.
    pub async fn release(&self) -> Result<()> {
        let (tx, rx) = oneshot::channel();
        self.send(Request::Release(tx)).await?;
        rx.await.context("display supervisor stopped")?
    }

    /// Starts cage again after [`Supervisor::release`].
    pub async fn restore(&self) -> Result<()> {
        let (tx, rx) = oneshot::channel();
        self.send(Request::Restore(tx)).await?;
        rx.await.context("display supervisor stopped")
    }

    /// Recreate the kiosk at its configured output mode.
    pub async fn restart(&self) -> Result<()> {
        let (tx, rx) = oneshot::channel();
        self.send(Request::Restart(tx)).await?;
        rx.await.context("display supervisor stopped")
    }

    /// Stops cage for good.
    pub async fn shutdown(&self) -> Result<()> {
        let (tx, rx) = oneshot::channel();
        self.send(Request::Shutdown(tx)).await?;
        rx.await.context("display supervisor stopped")
    }

    async fn send(&self, request: Request) -> Result<()> {
        self.tx
            .send(request)
            .await
            .map_err(|_| anyhow!("display supervisor stopped"))
    }
}

async fn randr(config: &CageConfig, socket: &str, args: &[&str]) -> Result<String> {
    let run = Command::new(&config.wlr_randr)
        .args(args)
        .env("WAYLAND_DISPLAY", socket)
        .kill_on_drop(true)
        .output();
    let out = tokio::time::timeout(Duration::from_secs(3), run)
        .await
        .context("wlr-randr did not answer")?
        .context("running wlr-randr")?;
    anyhow::ensure!(
        out.status.success(),
        "wlr-randr: {}",
        String::from_utf8_lossy(&out.stderr).trim()
    );
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

async fn run_headless(mut rx: mpsc::Receiver<Request>) {
    while let Some(request) = rx.recv().await {
        match request {
            Request::Release(reply) => {
                let _ = reply.send(Ok(()));
            }
            Request::Restore(reply) | Request::Restart(reply) => {
                let _ = reply.send(());
            }
            Request::Shutdown(reply) => {
                let _ = reply.send(());
                return;
            }
        }
    }
}

enum Event {
    Exited(std::io::Result<ExitStatus>),
    Ready,
    TimedOut,
    Restart,
    Request(Option<Request>),
}

async fn run_cage<T>(
    config: CageConfig,
    url: String,
    mut rx: mpsc::Receiver<Request>,
    mut ready: watch::Receiver<T>,
) {
    let card = card_for_connector(&config.connector);
    if card.is_none() {
        warn!(connector = %config.connector, "no DRM card drives this connector; release cannot confirm KMS is free");
    }
    let mut started = Instant::now();
    let mut child = None;
    let mut restart = Some(tokio::time::Instant::now());
    let mut deadline = None;
    let mut backoff = Duration::from_secs(1);

    loop {
        let event = tokio::select! {
            status = wait(&mut child) => Event::Exited(status),
            Ok(()) = ready.changed(), if deadline.is_some() => Event::Ready,
            () = wait_until(deadline) => Event::TimedOut,
            () = wait_until(restart) => Event::Restart,
            request = rx.recv() => Event::Request(request),
        };
        match event {
            Event::Ready => {
                info!(ms = started.elapsed().as_millis() as u64, "kiosk UI ready");
                deadline = None;
            }
            Event::Exited(_) | Event::TimedOut => {
                deadline = None;
                if started.elapsed() >= HEALTHY_RUN {
                    backoff = Duration::from_secs(1);
                }
                if let Event::Exited(status) = event {
                    warn!(?status, ?backoff, "cage exited unexpectedly; restarting");
                    child = None;
                } else {
                    warn!(?backoff, "kiosk UI did not report ready, restarting cage");
                    stop(&mut child).await;
                }
                restart = Some(tokio::time::Instant::now() + backoff);
                backoff = (backoff * 2).min(MAX_BACKOFF);
            }
            Event::Restart => {
                ready.mark_unchanged();
                child = start(&config, &url);
                started = Instant::now();
                deadline = child
                    .as_ref()
                    .map(|_| tokio::time::Instant::now() + UI_READY_TIMEOUT);
                restart = child
                    .is_none()
                    .then(|| tokio::time::Instant::now() + backoff);
                if restart.is_some() {
                    backoff = (backoff * 2).min(MAX_BACKOFF);
                }
            }
            Event::Request(None) => {
                stop(&mut child).await;
                return;
            }
            Event::Request(Some(Request::Release(reply))) => {
                let t0 = Instant::now();
                restart = None;
                deadline = None;
                stop(&mut child).await;
                let result = match &card {
                    Some(card) => match wait_display_free(card, MASTER_FREE_TIMEOUT).await {
                        Ok(true) => Ok(()),
                        Ok(false) => Err(anyhow!(
                            "{} still has a DRM master after cage stopped",
                            card.display()
                        )),
                        Err(e) => Err(anyhow!(e).context(format!("checking {}", card.display()))),
                    },
                    None => Err(anyhow!("no DRM card drives {}", config.connector)),
                };
                info!(
                    ms = t0.elapsed().as_millis() as u64,
                    ok = result.is_ok(),
                    "display released"
                );
                let _ = reply.send(result);
            }
            Event::Request(Some(Request::Restore(reply))) => {
                if child.is_none() {
                    restart = Some(tokio::time::Instant::now());
                    backoff = Duration::from_secs(1);
                }
                let _ = reply.send(());
            }
            Event::Request(Some(Request::Restart(reply))) => {
                stop(&mut child).await;
                deadline = None;
                restart = Some(tokio::time::Instant::now());
                backoff = Duration::from_secs(1);
                let _ = reply.send(());
            }
            Event::Request(Some(Request::Shutdown(reply))) => {
                stop(&mut child).await;
                let _ = reply.send(());
                return;
            }
        }
    }
}

async fn wait_until(at: Option<tokio::time::Instant>) {
    match at {
        Some(at) => tokio::time::sleep_until(at).await,
        None => std::future::pending().await,
    }
}

fn start(config: &CageConfig, url: &str) -> Option<ChildGroup> {
    let argv = config.argv(url);
    let mut cmd = Command::new(&argv[0]);
    cmd.args(&argv[1..])
        // cage reads WAYLAND_DISPLAY as "run nested inside that compositor".
        .env_remove("WAYLAND_DISPLAY")
        .env("LIBSEAT_BACKEND", &config.seat_backend);
    let spawned = ChildGroup::spawn(&mut cmd);
    match spawned {
        Ok(child) => {
            info!(pid = child.child.id(), "cage started");
            Some(child)
        }
        Err(e) => {
            warn!(error = %e, cage = %argv[0], "cannot start cage");
            None
        }
    }
}

async fn wait(child: &mut Option<ChildGroup>) -> std::io::Result<ExitStatus> {
    match child {
        Some(child) => child.wait().await,
        // Nothing running: only a request can wake the loop.
        None => std::future::pending().await,
    }
}

async fn stop(child: &mut Option<ChildGroup>) {
    let Some(mut running) = child.take() else {
        return;
    };
    running.terminate();
    if tokio::time::timeout(STOP_GRACE, running.wait())
        .await
        .is_err()
        && !running.kill(Duration::from_secs(2)).await
    {
        warn!("cage did not exit after SIGKILL");
    }
    info!("cage stopped");
}
