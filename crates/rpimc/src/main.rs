mod backup;
mod config;
mod diagnostics;
mod library_task;
mod shares_task;
mod xsync_task;

use std::io::IsTerminal;
use std::net::SocketAddr;
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};
use rpimc_display::{DisplayMode, Supervisor};
use rpimc_library::Library;
use rpimc_player::Player;
use rpimc_server::{AppState, RestartRequest, Services, Settings};
use tokio::net::TcpListener;
use tokio::signal::unix::{SignalKind, signal};
use tokio::sync::{broadcast, mpsc};
use tracing::info;
use tracing_subscriber::prelude::*;

use crate::config::{Config, Secrets};

#[derive(Parser)]
#[command(version, about = "Raspberry Pi media center")]
struct Cli {
    /// Config file (default: ~/.config/rpimc/config.toml if present).
    #[arg(long, global = true)]
    config: Option<PathBuf>,
    /// Query string for the TV's page, e.g. `?bench&fake=1500` to run the
    /// UI benchmark on the Pi without a keyboard.
    #[arg(long, global = true, default_value = "")]
    ui_query: String,
    /// Print runtime versions, sources, display status and scrape queues.
    #[arg(long)]
    diagnose: bool,
    #[command(subcommand)]
    command: Option<Cmd>,
}

#[derive(Subcommand)]
enum Cmd {
    /// Serve the UI and API, and own the display (the default).
    Serve,
    /// Export or restore one library and settings archive (provider keys are separate).
    Backup {
        #[command(subcommand)]
        command: backup::Command,
    },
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
    /// Record the TMDB searches the scraper's corpus test replays (needs a
    /// TMDB key in secrets.toml). Run from the repository root.
    RecordFixtures {
        #[arg(long, default_value = "crates/scrape/tests/corpus.tsv")]
        corpus: PathBuf,
        #[arg(long, default_value = "crates/scrape/tests/fixtures/tmdb")]
        dir: PathBuf,
    },
}

struct Running {
    state: Arc<AppState>,
    display: Supervisor,
    _library_lock: std::fs::File,
    network: Option<Arc<rpimc_shares::Network>>,
    xsync: Option<(
        tokio::sync::oneshot::Sender<()>,
        tokio::task::JoinHandle<()>,
    )>,
}

fn main() -> Result<()> {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    let result = runtime.block_on(run());
    // A blocking filesystem call on a failed mount can outlive its scan.
    runtime.shutdown_timeout(Duration::from_secs(3));
    if result? {
        let path = std::env::current_exe().context("finding rpimc to restart")?;
        let error = std::process::Command::new(&path)
            .args(std::env::args_os().skip(1))
            .exec();
        return Err(error).with_context(|| format!("restarting {}", path.display()));
    }
    Ok(())
}

/// Returns true when the process should relaunch after shutdown.
async fn run() -> Result<bool> {
    let recent_errors = rpimc_server::RecentErrors::default();
    tracing_subscriber::registry()
        .with(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .with(tracing_subscriber::fmt::layer().with_ansi(std::io::stderr().is_terminal()))
        .with(diagnostics::RecentLayer(recent_errors.clone()))
        .init();
    let cli = Cli::parse();
    let config = Config::load(cli.config.as_deref())?;
    if cli.diagnose {
        return diagnostics::report(&config).await.map(|()| false);
    }
    if let Some(Cmd::Backup { command }) = &cli.command {
        return backup::run(&config, cli.config.as_deref(), command).map(|()| false);
    }
    if let Some(Cmd::RecordFixtures { corpus, dir }) = &cli.command {
        return record_fixtures(corpus, dir).await.map(|()| false);
    }
    let settings_path = cli
        .config
        .clone()
        .or_else(config::default_path)
        .context("missing settings path")?;
    let (restart_tx, restart_rx) = mpsc::channel(1);
    let restart = matches!(&cli.command, None | Some(Cmd::Serve)).then_some(restart_tx);
    let mut running = start(
        &config,
        &cli.ui_query,
        recent_errors,
        settings_path,
        restart,
    )
    .await?;

    let restart = match cli.command.unwrap_or(Cmd::Serve) {
        Cmd::Serve => wait_for_exit(&running.state.player, restart_rx, cli.config).await?,
        Cmd::HandoffTest {
            ready_timeout,
            command,
        } => {
            handoff_test(&running, Duration::from_secs(ready_timeout), &command).await?;
            false
        }
        Cmd::RecordFixtures { .. } => unreachable!("handled before start"),
        Cmd::Backup { .. } => unreachable!("handled before start"),
    };
    running.state.player.shutdown().await;
    running.display.shutdown().await?;
    if let Some(network) = &running.network
        && tokio::time::timeout(Duration::from_secs(8), network.shutdown())
            .await
            .is_err()
    {
        tracing::warn!("unmounting xs shares took too long");
    }
    if let Some((stop, task)) = running.xsync.take() {
        let _ = stop.send(());
        let _ = tokio::time::timeout(Duration::from_secs(10), task).await;
    }
    Ok(restart)
}

async fn start(
    config: &Config,
    ui_query: &str,
    recent_errors: rpimc_server::RecentErrors,
    settings_path: PathBuf,
    restart: Option<mpsc::Sender<RestartRequest>>,
) -> Result<Running> {
    let secrets = Secrets::load()?;
    let owns_display = config.display.mode == DisplayMode::Cage;
    let mut listen = config.server.listen;
    // A specific LAN address may be absent at boot. Keep a separate kiosk
    // listener in that case, without widening the configured LAN binding.
    let separate_lan = owns_display && !listen.ip().is_unspecified() && !listen.ip().is_loopback();
    let bind = if separate_lan {
        kiosk_address(listen)
    } else {
        listen
    };
    let listener = TcpListener::bind(bind)
        .await
        .with_context(|| format!("binding {bind}"))?;
    listen.set_port(listener.local_addr()?.port());
    let kiosk_addr = kiosk_address(listen);
    let host = std::fs::read_to_string("/proc/sys/kernel/hostname")
        .map(|h| h.trim().to_owned())
        .or_else(|_| {
            std::process::Command::new("hostname")
                .output()
                .map(|out| String::from_utf8_lossy(&out.stdout).trim().to_owned())
        })
        .unwrap_or_default();
    let mode = format!("{:?}", config.display.mode).to_lowercase();

    let db = config.library.db_path();
    let library_lock = backup::lock_library(&db)?;
    let library = Arc::new(Library::open(&db, config.library.art_cache_dir())?);
    let sources = library.sync_sources(&config.library.sources)?;
    info!(db = %db.display(), sources = sources.len(), "library open");

    // Chromium always loads from loopback, whatever address the API listens on.
    let url = format!("http://{kiosk_addr}/{ui_query}");
    let (display, pending) = Supervisor::prepare(config.display.mode, config.display.cage.clone());
    let player = Player::new(
        config.player.clone(),
        display.clone(),
        owns_display,
        library.clone(),
    );

    let events = broadcast::channel(256).0;
    let http: Arc<dyn rpimc_scrape::Http> = Arc::new(rpimc_scrape::Reqwest::new());
    let tmdb = secrets.tmdb.as_deref().map(|key| {
        Arc::new(rpimc_scrape::tmdb::Tmdb::with_rate(
            http.clone(),
            key,
            &config.scrape.language,
            &config.scrape.region,
            config.scrape.tmdb_requests_per_second,
        ))
    });
    let omdb = secrets.omdb.as_deref().map(|key| {
        rpimc_scrape::omdb::Omdb::with_daily_limit(
            http.clone(),
            key,
            config.scrape.omdb_daily_requests,
        )
    });
    info!(
        tmdb = tmdb.is_some(),
        omdb = omdb.is_some(),
        "metadata providers"
    );
    let anilist = Arc::new(rpimc_scrape::anilist::AniList::with_gap(
        http.clone(),
        Duration::from_millis(config.scrape.anilist_interval_ms),
    ));
    let scrape_wake = Arc::new(tokio::sync::Notify::new());
    let settings = Settings::new(settings_path, Secrets::path(), listen).with_restart(restart);
    tokio::spawn(
        rpimc_jobs::Scraper {
            library: library.clone(),
            http: http.clone(),
            tmdb: tmdb.clone(),
            omdb,
            anilist: Some(anilist.clone()),
            anime_titles: config.scrape.anime_titles(),
            events: job_events(&events, settings.clone()),
            wake: scrape_wake.clone(),
        }
        .run(),
    );

    let (rescan, rescan_rx) = mpsc::channel(1);
    let xsync = (!config.shares.xsync.is_empty()).then(|| {
        let (stop, stop_rx) = tokio::sync::oneshot::channel();
        let xsync = xsync_task::Task {
            sources: config.shares.xsync.clone(),
            // These targets are the owner's, reached with their own SSH setup.
            tools: rpimc_shares::xs::Tools {
                ssh: None,
                ..config.shares.xs_tools()
            },
            helper: config.shares.helper.clone(),
            library: library.clone(),
            rescan: rescan.clone(),
        };
        (stop, tokio::spawn(xsync.run(stop_rx)))
    });
    let network = config.shares.discover.then(|| {
        Arc::new(rpimc_shares::Network::new(
            config.shares.helper.clone(),
            config.shares.xs_tools(),
        ))
    });
    if let Some(network) = &network {
        tokio::spawn(
            shares_task::SharesTask {
                library: library.clone(),
                network: network.clone(),
                events: events.clone(),
                rescan: rescan.clone(),
                every: Duration::from_secs(config.shares.every_minutes.max(1) * 60),
            }
            .run(),
        );
    }
    tokio::spawn(library_task::run(library_task::Task {
        library: library.clone(),
        events: events.clone(),
        rescan: rescan_rx,
        every: Duration::from_secs(config.library.rescan_minutes.max(1) * 60),
        probe_jobs: config.library.probe_jobs.max(1),
        ffprobe: config.player.ffprobe.clone(),
        playing: player.subscribe(),
        scrape_wake: scrape_wake.clone(),
    }));

    let services = Services {
        library,
        player,
        events,
        rescan,
        tmdb,
        anilist,
        anime_titles: config.scrape.anime_titles(),
        http,
        scrape_wake,
        network: network.clone(),
        recent_errors,
        settings: Some(settings),
    };
    let state = AppState::new(host, mode, services);
    let app = rpimc_server::router(state.clone(), &config.server.web_dir);
    info!(listen = %listener.local_addr()?, web = %config.server.web_dir.display(), "serving");
    tokio::spawn(serve(listener, app.clone()));
    if separate_lan {
        tokio::spawn(async move {
            let mut delay = 1;
            loop {
                match TcpListener::bind(listen).await {
                    Ok(lan) => {
                        info!(%listen, "LAN listener ready");
                        return serve(lan, app).await;
                    }
                    Err(error) => {
                        if delay == 1 {
                            tracing::warn!(%listen, %error, "LAN unavailable, retrying in background");
                        }
                        tokio::time::sleep(Duration::from_secs(delay)).await;
                        delay = (delay * 2).min(30);
                    }
                }
            }
        });
    }
    if owns_display {
        wait_for_ui(kiosk_addr).await.with_context(|| format!(
            "Cannot load the kiosk at {kiosk_addr}. Check server.web_dir ({}) and redeploy the web UI",
            config.server.web_dir.display()
        ))?;
    }
    pending.start(url, state.ui_ready());
    Ok(Running {
        state,
        display,
        _library_lock: library_lock,
        xsync,
        network,
    })
}

async fn serve(listener: TcpListener, app: axum::Router) {
    if let Err(error) = axum::serve(
        listener,
        app.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .await
    {
        tracing::error!(%error, "HTTP server stopped");
    }
}

/// A bound port can still serve a 404 during deployment. Check the real
/// entry point over loopback, without depending on DNS or a system proxy.
async fn wait_for_ui(address: SocketAddr) -> Result<()> {
    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .build()?;
    let url = format!("http://{address}/");
    tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            if let Ok(response) = client.get(&url).send().await
                && response.status().is_success()
                && let Ok(body) = response.bytes().await
                && !body.is_empty()
            {
                return;
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    })
    .await
    .context("timed out waiting for index.html")
}

fn kiosk_address(listen: SocketAddr) -> SocketAddr {
    let ip = match listen.ip() {
        ip if ip.is_loopback() => ip,
        std::net::IpAddr::V4(_) => std::net::Ipv4Addr::LOCALHOST.into(),
        std::net::IpAddr::V6(_) => std::net::Ipv6Addr::LOCALHOST.into(),
    };
    std::net::SocketAddr::new(ip, listen.port())
}

/// The scraper's events (rpimc-jobs, shared with mpimc), passed on to the
/// UI's event stream.
fn job_events(
    events: &broadcast::Sender<rpimc_server::Event>,
    settings: Settings,
) -> broadcast::Sender<rpimc_jobs::Event> {
    use rpimc_jobs::Event as Job;
    use rpimc_server::Event;
    let (tx, mut rx) = broadcast::channel(64);
    let events = events.clone();
    tokio::spawn(async move {
        loop {
            let e = match rx.recv().await {
                Ok(e) => e,
                Err(broadcast::error::RecvError::Lagged(_)) => Job::Library,
                Err(broadcast::error::RecvError::Closed) => return,
            };
            let _ = events.send(match e {
                Job::Library => Event::Library,
                Job::Matching { provider, pending } => Event::Matching { provider, pending },
                Job::ProviderProblem { provider, message } => {
                    settings.provider_problem(&provider, &message);
                    Event::ProviderProblem { provider, message }
                }
            });
        }
    });
    tx
}

async fn wait_for_exit(
    player: &Player,
    mut restart: mpsc::Receiver<RestartRequest>,
    config_path: Option<PathBuf>,
) -> Result<bool> {
    let mut term = signal(SignalKind::terminate())?;
    loop {
        tokio::select! {
            _ = term.recv() => { info!("SIGTERM"); return Ok(false); }
            _ = tokio::signal::ctrl_c() => { info!("SIGINT"); return Ok(false); }
            Some(request) = restart.recv() => {
                let path = config_path.clone();
                let checks = tokio::task::spawn_blocking(move || -> Result<()> {
                    Config::load(path.as_deref())?;
                    Secrets::load()?;
                    Ok(())
                }).await.context("checking saved settings").and_then(|result| result);
                if let Err(error) = checks {
                    player.cancel_restart();
                    let _ = request.send(Err(format!("{error:#}")));
                    continue;
                }
                let _ = request.send(Ok(()));
                info!("restarting to apply saved settings");
                // Let the kiosk receive the accepted response before cage stops.
                tokio::time::sleep(Duration::from_millis(250)).await;
                return Ok(true);
            }
        }
    }
}

async fn handoff_test(
    running: &Running,
    ready_timeout: Duration,
    command: &[String],
) -> Result<()> {
    let mut ready = running.state.ui_ready();
    let t = Instant::now();
    tokio::time::timeout(ready_timeout, ready.wait_for(|r| r.count > 0))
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

/// Searches TMDB for every corpus name the way the scraper would, writing
/// each response as a fixture, then trims them to what scoring reads.
async fn record_fixtures(corpus: &std::path::Path, dir: &std::path::Path) -> Result<()> {
    use rpimc_library::names::{parse_movie_name, version_stem};

    let key = Secrets::load()?
        .tmdb
        .context("no tmdb key in ~/.config/rpimc/secrets.toml")?;
    // Keep raw responses and incomplete recordings out of the replay set.
    let staged = tempfile::tempdir()?;
    let net: Arc<dyn rpimc_scrape::Http> = Arc::new(rpimc_scrape::Reqwest::new());
    let recorder = Arc::new(rpimc_scrape::Record::new(net, staged.path()));
    // Same language as the corpus test replays with.
    let tmdb = rpimc_scrape::tmdb::Tmdb::new(recorder, &key, "en-US", "US");
    let text =
        std::fs::read_to_string(corpus).with_context(|| format!("reading {}", corpus.display()))?;
    let mut searched = 0;
    for line in text
        .lines()
        .filter(|l| !l.trim().is_empty() && !l.starts_with('#'))
    {
        let stem = line
            .split('\t')
            .next()
            .unwrap_or("")
            .trim_start_matches('?');
        let parsed = parse_movie_name(&version_stem(stem).0);
        let year = (parsed.year > 0).then_some(parsed.year);
        let found = tmdb
            .search_movie(&parsed.title, year)
            .await
            .map_err(|e| anyhow::anyhow!("{stem}: {e}"))?;
        info!(stem, results = found.len(), "recorded");
        searched += 1;
    }
    // Keep only the fields scoring reads: small fixtures, and no copies of
    // TMDB's descriptive text in the repository.
    const KEEP: &[&str] = &[
        "id",
        "title",
        "original_title",
        "release_date",
        "popularity",
        "poster_path",
    ];
    let fixtures = std::fs::read_dir(staged.path())?.collect::<std::io::Result<Vec<_>>>()?;
    for entry in &fixtures {
        let path = entry.path();
        let mut fixture: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path)?)?;
        let results = fixture["body"]["results"]
            .as_array_mut()
            .with_context(|| format!("{} has no TMDB search results array", path.display()))?;
        for result in results.iter_mut() {
            result
                .as_object_mut()
                .with_context(|| format!("{} has a malformed TMDB result", path.display()))?
                .retain(|key, _| KEEP.contains(&key.as_str()));
        }
        fixture["body"]
            .as_object_mut()
            .context("TMDB search body is not an object")?
            .retain(|key, _| key == "results");
        std::fs::write(&path, serde_json::to_string_pretty(&fixture)? + "\n")?;
    }
    std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    for entry in fixtures {
        let mut source = std::fs::File::open(entry.path())?;
        let mut output = tempfile::NamedTempFile::new_in(dir)?;
        std::io::copy(&mut source, output.as_file_mut())?;
        output.persist(dir.join(entry.file_name()))?;
    }
    println!("recorded {searched} searches into {}", dir.display());
    Ok(())
}
