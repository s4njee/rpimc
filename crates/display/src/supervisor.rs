use std::process::ExitStatus;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow};
use rustix::process::{Pid, Signal, kill_process_group};
use serde::Deserialize;
use tokio::process::{Child, Command};
use tokio::sync::{mpsc, oneshot};
use tracing::{info, warn};

use crate::cage::CageConfig;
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
    Shutdown(oneshot::Sender<()>),
}

/// Handle to the task that owns cage. Cheap to clone.
#[derive(Clone)]
pub struct Supervisor {
    tx: mpsc::Sender<Request>,
    /// None when rpimc does not own the display.
    cage: Option<Arc<CageConfig>>,
}

/// wlr-randr answers at once; a compositor that is stuck must not hang Play.
const RANDR_TIMEOUT: Duration = Duration::from_secs(5);

/// How long cage gets to exit on SIGTERM before SIGKILL.
const STOP_GRACE: Duration = Duration::from_secs(5);
/// How long after cage exits the kernel may take to drop its DRM master.
const MASTER_FREE_TIMEOUT: Duration = Duration::from_secs(3);
/// A cage that ran this long counts as healthy and resets the restart backoff.
const HEALTHY_RUN: Duration = Duration::from_secs(60);
const MAX_BACKOFF: Duration = Duration::from_secs(30);

impl Supervisor {
    /// Starts the supervisor; in [`DisplayMode::Cage`] it launches cage with
    /// Chromium pointed at `url` straight away.
    pub fn spawn(mode: DisplayMode, config: CageConfig, url: String) -> Self {
        let (tx, rx) = mpsc::channel(8);
        let cage = (mode == DisplayMode::Cage).then(|| Arc::new(config.clone()));
        tokio::spawn(async move {
            match mode {
                DisplayMode::None => run_headless(rx).await,
                DisplayMode::Cage => run_cage(config, url, rx).await,
            }
        });
        Self { tx, cage }
    }

    /// The modes the TV offers, asked of the running cage at `wayland`.
    pub async fn output_modes(&self, wayland: &str) -> Result<Vec<OutputMode>> {
        let Some(cage) = &self.cage else {
            return Ok(Vec::new());
        };
        let listing = randr(cage, wayland, &[]).await?;
        Ok(parse_modes(&listing, &cage.connector))
    }

    /// Switches the running cage to `mode`. The scale keeps the UI behind
    /// the film at its 1080p layout.
    pub async fn set_output_mode(&self, wayland: &str, mode: OutputMode) -> Result<()> {
        self.apply_mode(wayland, &mode.to_string(), (mode.height / 1080).max(1))
            .await
    }

    /// Back to the mode the menus use.
    pub async fn restore_output_mode(&self, wayland: &str) -> Result<()> {
        let Some(cage) = &self.cage else {
            return Ok(());
        };
        self.apply_mode(wayland, &cage.output_mode, cage.scale)
            .await
    }

    async fn apply_mode(&self, wayland: &str, mode: &str, scale: u32) -> Result<()> {
        let Some(cage) = &self.cage else {
            return Ok(());
        };
        let scale = scale.to_string();
        let args = [
            "--output",
            &cage.connector,
            "--mode",
            mode,
            "--scale",
            &scale,
        ];
        randr(cage, wayland, &args).await.map(drop)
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

async fn randr(cage: &CageConfig, wayland: &str, args: &[&str]) -> Result<String> {
    let run = Command::new(&cage.wlr_randr)
        .args(args)
        .env("WAYLAND_DISPLAY", wayland)
        .kill_on_drop(true)
        .output();
    let out = tokio::time::timeout(RANDR_TIMEOUT, run)
        .await
        .context("wlr-randr did not answer")?
        .context("running wlr-randr")?;
    if !out.status.success() {
        return Err(anyhow!(
            "wlr-randr failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

async fn run_headless(mut rx: mpsc::Receiver<Request>) {
    while let Some(request) = rx.recv().await {
        match request {
            Request::Release(reply) => {
                let _ = reply.send(Ok(()));
            }
            Request::Restore(reply) => {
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
    Request(Option<Request>),
}

async fn run_cage(config: CageConfig, url: String, mut rx: mpsc::Receiver<Request>) {
    let card = card_for_connector(&config.connector);
    if card.is_none() {
        warn!(connector = %config.connector, "no DRM card drives this connector; release cannot confirm KMS is free");
    }
    let mut child = start(&config, &url);
    let mut started = Instant::now();
    let mut backoff = Duration::from_secs(1);
    // True between Release and Restore: cage is down on purpose.
    let mut released = false;

    loop {
        let event = tokio::select! {
            status = wait(&mut child, released) => Event::Exited(status),
            request = rx.recv() => Event::Request(request),
        };
        match event {
            Event::Exited(status) => {
                if started.elapsed() >= HEALTHY_RUN {
                    backoff = Duration::from_secs(1);
                }
                warn!(?status, ?backoff, "cage exited unexpectedly; restarting");
                tokio::time::sleep(backoff).await;
                backoff = (backoff * 2).min(MAX_BACKOFF);
                child = start(&config, &url);
                started = Instant::now();
            }
            Event::Request(None) => {
                stop(&mut child).await;
                return;
            }
            Event::Request(Some(Request::Release(reply))) => {
                let t0 = Instant::now();
                stop(&mut child).await;
                released = true;
                let result = match &card {
                    Some(card) => match wait_display_free(card, MASTER_FREE_TIMEOUT).await {
                        Ok(true) => Ok(()),
                        Ok(false) => Err(anyhow!(
                            "{} still has a DRM master after cage stopped",
                            card.display()
                        )),
                        Err(e) => Err(anyhow!(e).context(format!("checking {}", card.display()))),
                    },
                    None => Ok(()),
                };
                info!(
                    ms = t0.elapsed().as_millis() as u64,
                    ok = result.is_ok(),
                    "display released"
                );
                let _ = reply.send(result);
            }
            Event::Request(Some(Request::Restore(reply))) => {
                released = false;
                if child.is_none() {
                    child = start(&config, &url);
                    started = Instant::now();
                    backoff = Duration::from_secs(1);
                }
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

fn start(config: &CageConfig, url: &str) -> Option<Child> {
    let argv = config.argv(url);
    let spawned = Command::new(&argv[0])
        .args(&argv[1..])
        // cage reads WAYLAND_DISPLAY as "run nested inside that compositor".
        .env_remove("WAYLAND_DISPLAY")
        .env("LIBSEAT_BACKEND", &config.seat_backend)
        // Own process group: stopping cage means stopping Chromium too, or
        // cage waits on its client and keeps DRM master.
        .process_group(0)
        .kill_on_drop(true)
        .spawn();
    match spawned {
        Ok(child) => {
            info!(pid = child.id(), "cage started");
            Some(child)
        }
        Err(e) => {
            warn!(error = %e, cage = %argv[0], "cannot start cage");
            None
        }
    }
}

async fn wait(child: &mut Option<Child>, released: bool) -> std::io::Result<ExitStatus> {
    match child {
        Some(child) => child.wait().await,
        // Down on purpose: only a request can wake the loop.
        None if released => std::future::pending().await,
        // It could not be started: try again, or the TV stays black.
        None => Err(std::io::Error::other("cage did not start")),
    }
}

async fn stop(child: &mut Option<Child>) {
    let Some(mut running) = child.take() else {
        return;
    };
    let Some(pid) = running.id().and_then(|id| Pid::from_raw(id as i32)) else {
        return; // already reaped
    };
    let _ = kill_process_group(pid, Signal::TERM);
    if tokio::time::timeout(STOP_GRACE, running.wait())
        .await
        .is_err()
    {
        warn!("cage ignored SIGTERM; killing its process group");
        let _ = kill_process_group(pid, Signal::KILL);
        let _ = running.wait().await;
    }
    info!("cage stopped");
}
