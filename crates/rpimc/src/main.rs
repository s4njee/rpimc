mod config;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};
use rpimc_display::Supervisor;
use rpimc_server::AppState;
use tokio::net::TcpListener;
use tokio::signal::unix::{SignalKind, signal};
use tracing::info;

use crate::config::Config;

#[derive(Parser)]
#[command(version, about = "Raspberry Pi media center")]
struct Cli {
    /// Config file (default: ~/.config/rpimc/config.toml if present).
    #[arg(long, global = true)]
    config: Option<PathBuf>,
    #[command(subcommand)]
    command: Option<Cmd>,
}

#[derive(Subcommand)]
enum Cmd {
    /// Serve the UI and API, and own the display (the default).
    Serve,
    /// Start normally, then hand the display to a command and take it back,
    /// printing the timings as JSON. Measures the HDR handoff without a
    /// player: `rpimc handoff-test -- /opt/mpv-dev/bin/mpv ... clip.mkv`.
    HandoffTest {
        /// Seconds to wait for the UI to report ready, each time.
        #[arg(long, default_value_t = 60)]
        ready_timeout: u64,
        #[arg(required = true, last = true)]
        command: Vec<String>,
    },
}

struct Running {
    state: Arc<AppState>,
    display: Supervisor,
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .init();
    let cli = Cli::parse();
    let config = Config::load(cli.config.as_deref())?;
    let running = start(&config).await?;

    match cli.command.unwrap_or(Cmd::Serve) {
        Cmd::Serve => wait_for_signal().await?,
        Cmd::HandoffTest {
            ready_timeout,
            command,
        } => {
            handoff_test(&running, Duration::from_secs(ready_timeout), &command).await?;
        }
    }
    running.display.shutdown().await?;
    Ok(())
}

async fn start(config: &Config) -> Result<Running> {
    let host = std::fs::read_to_string("/proc/sys/kernel/hostname")
        .map(|h| h.trim().to_owned())
        .unwrap_or_default();
    let mode = format!("{:?}", config.display.mode).to_lowercase();
    let state = AppState::new(host, mode);

    let listener = TcpListener::bind(config.server.listen)
        .await
        .with_context(|| format!("binding {}", config.server.listen))?;
    let app = rpimc_server::router(state.clone(), &config.server.web_dir);
    tokio::spawn(async move { axum::serve(listener, app).await });
    info!(listen = %config.server.listen, web = %config.server.web_dir.display(), "serving");

    // Chromium always loads from loopback, whatever address the API listens on.
    let url = format!("http://127.0.0.1:{}/", config.server.listen.port());
    let display = Supervisor::spawn(config.display.mode, config.display.cage.clone(), url);
    Ok(Running { state, display })
}

async fn wait_for_signal() -> Result<()> {
    let mut term = signal(SignalKind::terminate())?;
    tokio::select! {
        _ = term.recv() => info!("SIGTERM"),
        _ = tokio::signal::ctrl_c() => info!("SIGINT"),
    }
    Ok(())
}

async fn handoff_test(
    running: &Running,
    ready_timeout: Duration,
    command: &[String],
) -> Result<()> {
    let mut ready = running.state.ui_ready();
    let t = Instant::now();
    tokio::time::timeout(ready_timeout, ready.changed())
        .await
        .context("the UI never reported ready")??;
    let first_ready_ms = t.elapsed().as_millis();
    let first_load_ms = ready.borrow_and_update().load_ms;

    let t = Instant::now();
    running.display.release().await?;
    let release_ms = t.elapsed().as_millis();

    let t = Instant::now();
    let status = tokio::process::Command::new(&command[0])
        .args(&command[1..])
        .status()
        .await
        .with_context(|| format!("running {}", command[0]))?;
    let command_ms = t.elapsed().as_millis();

    let t = Instant::now();
    running.display.restore().await?;
    tokio::time::timeout(ready_timeout, ready.changed())
        .await
        .context("the UI never came back after the handoff")??;
    let restore_ms = t.elapsed().as_millis();
    let restore_load_ms = ready.borrow().load_ms;

    println!(
        "{}",
        serde_json::json!({
            "first_ready_ms": first_ready_ms,
            "first_load_ms": first_load_ms,
            "release_ms": release_ms,
            "command_ms": command_ms,
            "command_exit": status.code(),
            "restore_ms": restore_ms,
            "restore_load_ms": restore_load_ms,
        })
    );
    if !status.success() {
        bail!("{} exited with {status}", command[0]);
    }
    Ok(())
}
