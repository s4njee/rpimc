mod config;
mod library_task;
mod shares_task;

use std::io::IsTerminal;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};
use rpimc_display::{DisplayMode, Supervisor};
use rpimc_library::Library;
use rpimc_player::Player;
use rpimc_server::{AppState, Services};
use tokio::net::TcpListener;
use tokio::signal::unix::{SignalKind, signal};
use tokio::sync::{broadcast, mpsc};
use tracing::info;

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
    #[command(subcommand)]
    command: Option<Cmd>,
}

#[derive(Subcommand)]
enum Cmd {
    /// Serve the UI and API, and own the display (the default).
    Serve,
    /// Start normally, then hand the display to a command and take it back,
    /// printing the timings as JSON. Measures the HDR handoff without a
    /// player: `rpimc handoff-test -- /opt/rpimc-mpv/bin/mpv ... clip.mkv`.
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
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        // Colour only on a terminal: the journal and log files get plain text.
        .with_ansi(std::io::stderr().is_terminal())
        .init();
    let cli = Cli::parse();
    let config = Config::load(cli.config.as_deref())?;
    if let Some(Cmd::RecordFixtures { corpus, dir }) = &cli.command {
        return record_fixtures(corpus, dir).await;
    }
    let running = start(&config, &cli.ui_query).await?;

    match cli.command.unwrap_or(Cmd::Serve) {
        Cmd::Serve => wait_for_signal().await?,
        Cmd::HandoffTest {
            ready_timeout,
            command,
        } => {
            handoff_test(&running, Duration::from_secs(ready_timeout), &command).await?;
        }
        Cmd::RecordFixtures { .. } => unreachable!("handled before start"),
    }
    running.display.shutdown().await?;
    Ok(())
}

async fn start(config: &Config, ui_query: &str) -> Result<Running> {
    let host = std::fs::read_to_string("/proc/sys/kernel/hostname")
        .map(|h| h.trim().to_owned())
        .unwrap_or_default();
    let mode = format!("{:?}", config.display.mode).to_lowercase();

    let db = config.library.db_path();
    let library = Arc::new(Library::open(&db, config.library.art_cache_dir())?);
    let sources = library.sync_sources(&config.library.sources)?;
    info!(db = %db.display(), sources = sources.len(), "library open");

    // Chromium always loads from loopback, whatever address the API listens on.
    let url = format!(
        "http://127.0.0.1:{}/{ui_query}",
        config.server.listen.port()
    );
    let display = Supervisor::spawn(config.display.mode, config.display.cage.clone(), url);
    let owns_display = config.display.mode == DisplayMode::Cage;
    let player = Player::new(
        config.player.clone(),
        display.clone(),
        owns_display,
        library.clone(),
    );

    let events = broadcast::channel(256).0;
    let secrets = Secrets::load()?;
    let http: Arc<dyn rpimc_scrape::Http> = Arc::new(rpimc_scrape::Reqwest::new());
    let tmdb = secrets.tmdb.as_deref().map(|key| {
        Arc::new(rpimc_scrape::tmdb::Tmdb::new(
            http.clone(),
            key,
            &config.scrape.language,
            &config.scrape.region,
        ))
    });
    let omdb = secrets
        .omdb
        .as_deref()
        .map(|key| rpimc_scrape::omdb::Omdb::new(http.clone(), key));
    info!(
        tmdb = tmdb.is_some(),
        omdb = omdb.is_some(),
        "metadata providers"
    );
    let anilist = Arc::new(rpimc_scrape::anilist::AniList::new(http.clone()));
    let scrape_wake = Arc::new(tokio::sync::Notify::new());
    tokio::spawn(
        rpimc_jobs::Scraper {
            library: library.clone(),
            http: http.clone(),
            tmdb: tmdb.clone(),
            omdb,
            anilist: Some(anilist.clone()),
            anime_titles: config.scrape.anime_titles(),
            events: job_events(&events),
            wake: scrape_wake.clone(),
        }
        .run(),
    );

    let (rescan, rescan_rx) = mpsc::channel(1);
    if config.shares.discover {
        tokio::spawn(
            shares_task::SharesTask {
                library: library.clone(),
                rescan: rescan.clone(),
                every: Duration::from_secs(config.shares.every_minutes.max(1) * 60),
                helper: config.shares.helper.clone(),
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
        devices: Some(config::devices_path()),
    };
    let state = AppState::new(host, mode, services);
    let listener = TcpListener::bind(config.server.listen)
        .await
        .with_context(|| format!("binding {}", config.server.listen))?;
    let app = rpimc_server::router(state.clone(), &config.server.web_dir);
    // The peer's address tells the TV's own browser from other machines.
    let app = app.into_make_service_with_connect_info::<SocketAddr>();
    tokio::spawn(async move { axum::serve(listener, app).await });
    info!(listen = %config.server.listen, web = %config.server.web_dir.display(), "serving");
    Ok(Running { state, display })
}

/// The scraper's events (rpimc-jobs, shared with mpimc), passed on to the
/// UI's event stream.
fn job_events(
    events: &broadcast::Sender<rpimc_server::Event>,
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
                    Event::ProviderProblem { provider, message }
                }
            });
        }
    });
    tx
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

/// Searches TMDB for every corpus name the way the scraper would, writing
/// each response as a fixture, then trims them to what scoring reads.
async fn record_fixtures(corpus: &std::path::Path, dir: &std::path::Path) -> Result<()> {
    use rpimc_library::names::{parse_movie_name, version_stem};

    let key = Secrets::load()?
        .tmdb
        .context("no tmdb key in ~/.config/rpimc/secrets.toml")?;
    let net: Arc<dyn rpimc_scrape::Http> = Arc::new(rpimc_scrape::Reqwest::new());
    let recorder = Arc::new(rpimc_scrape::Record::new(net, dir));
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
    for entry in std::fs::read_dir(dir)?.flatten() {
        let path = entry.path();
        let mut fixture: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path)?)?;
        if let Some(results) = fixture["body"]["results"].as_array_mut() {
            for r in results.iter_mut() {
                if let Some(obj) = r.as_object_mut() {
                    obj.retain(|k, _| KEEP.contains(&k.as_str()));
                }
            }
            std::fs::write(&path, serde_json::to_string_pretty(&fixture)? + "\n")?;
        }
    }
    println!("recorded {searched} searches into {}", dir.display());
    Ok(())
}
