use std::process::ExitStatus;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow};
use rustix::process::{Pid, Signal, kill_process_group};
use serde::Deserialize;
use tokio::process::{Child, Command};
use tokio::sync::{mpsc, oneshot};
use tracing::{info, warn};

use crate::cage::CageConfig;
use crate::drm_master::{card_for_connector, wait_display_free};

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
}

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
        tokio::spawn(async move {
            match mode {
                DisplayMode::None => run_headless(rx).await,
                DisplayMode::Cage => run_cage(config, url, rx).await,
            }
        });
        Self { tx }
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

    loop {
        let event = tokio::select! {
            status = wait(&mut child) => Event::Exited(status),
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

async fn wait(child: &mut Option<Child>) -> std::io::Result<ExitStatus> {
    match child {
        Some(child) => child.wait().await,
        // Nothing running: only a request can wake the loop.
        None => std::future::pending().await,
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
