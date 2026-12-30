//! HTTP API and static UI for rpimc.
//!
//! The TV's Chromium and, later, a phone remote talk to the same routes.
//! Types the UI reads derive `ts_rs::TS`; `cargo test` writes their
//! TypeScript into `web/src/api/generated/`.

mod events;
mod files;
mod library;
mod settings;
mod streetlight;

use std::collections::VecDeque;
use std::net::SocketAddr;
use std::path::Path;
use std::sync::Arc;
use std::sync::Mutex;
use std::time::Instant;

use axum::extract::{ConnectInfo, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use rpimc_library::Library;
use rpimc_player::{Player, PlayerStatus};
use rpimc_scrape::Http;
use rpimc_scrape::anilist::{AniList, TitleLanguage};
use rpimc_scrape::tmdb::Tmdb;
use rpimc_shares::Network;
use serde::{Deserialize, Serialize};
use tokio::sync::{Notify, broadcast, mpsc, watch};
use tower_http::services::{ServeDir, ServeFile};
use ts_rs::TS;

pub use events::Event;
pub use settings::{RestartRequest, Settings};
pub use streetlight::StreetlightConfig;

#[derive(Clone, Default)]
pub struct RecentErrors(Arc<Mutex<VecDeque<String>>>);

impl RecentErrors {
    pub fn push(&self, error: String) {
        let mut errors = self.0.lock().unwrap_or_else(|error| error.into_inner());
        if errors.front() == Some(&error) {
            return;
        }
        errors.push_front(error);
        errors.truncate(30);
    }

    fn list(&self) -> Vec<String> {
        self.0
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .iter()
            .cloned()
            .collect()
    }
}

/// Shared state behind every route.
pub struct AppState {
    pub host: String,
    pub display_mode: String,
    started: Instant,
    /// Bumped each time a UI page reports it has loaded; the handoff waits on
    /// it to know the interface is back.
    ui_ready: watch::Sender<UiReady>,
    pub library: Arc<Library>,
    pub player: Player,
    player_status: watch::Receiver<PlayerStatus>,
    events: broadcast::Sender<Event>,
    rescan: mpsc::Sender<()>,
    tmdb: Option<Arc<Tmdb>>,
    /// For anime fix-match searches; needs no key.
    anilist: Arc<AniList>,
    /// Which anime title fix-match results show.
    anime_titles: TitleLanguage,
    /// Fetches episode stills when first shown.
    http: Arc<dyn Http>,
    scrape_wake: Arc<Notify>,
    network: Option<Arc<Network>>,
    pub recent_errors: RecentErrors,
    settings: Option<Settings>,
    streetlight: StreetlightConfig,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, TS)]
#[ts(export)]
pub struct UiReady {
    /// Times a UI page has reported ready since the server started.
    #[ts(type = "number")]
    pub count: u64,
    /// The page's own load time (performance.now() at ready), in ms.
    #[ts(type = "number | null")]
    pub load_ms: Option<u64>,
}

#[derive(Debug, Deserialize, Serialize, TS)]
#[ts(export)]
pub struct Health {
    pub version: String,
    pub host: String,
    pub display_mode: String,
    #[ts(type = "number")]
    pub uptime_s: u64,
}

#[derive(Debug, Deserialize, TS)]
#[ts(export)]
pub struct ReadyReport {
    #[ts(type = "number | null")]
    pub load_ms: Option<u64>,
}

/// What the server needs from the rest of the program.
pub struct Services {
    pub library: Arc<Library>,
    pub player: Player,
    /// Library-side events (scans); player events are forwarded here too.
    pub events: broadcast::Sender<Event>,
    /// Asks the library task for a rescan.
    pub rescan: mpsc::Sender<()>,
    /// For manual-match searches; None without a TMDB key.
    pub tmdb: Option<Arc<Tmdb>>,
    pub anilist: Arc<AniList>,
    pub anime_titles: TitleLanguage,
    pub http: Arc<dyn Http>,
    /// Tells the scraper a film was queued.
    pub scrape_wake: Arc<Notify>,
    /// Shares to browse; None with discovery turned off.
    pub network: Option<Arc<Network>>,
    pub recent_errors: RecentErrors,
    pub settings: Option<Settings>,
    pub streetlight: StreetlightConfig,
}

impl AppState {
    pub fn new(host: String, display_mode: String, services: Services) -> Arc<Self> {
        let Services {
            library,
            player,
            events,
            rescan,
            tmdb,
            anilist,
            anime_titles,
            http,
            scrape_wake,
            network,
            recent_errors,
            settings,
            streetlight,
        } = services;
        let player_status = events::forward_player(&player, events.clone());
        Arc::new(Self {
            host,
            display_mode,
            started: Instant::now(),
            ui_ready: watch::channel(UiReady::default()).0,
            library,
            player,
            player_status,
            events,
            rescan,
            tmdb,
            anilist,
            anime_titles,
            http,
            scrape_wake,
            network,
            recent_errors,
            settings,
            streetlight,
        })
    }

    /// Notified on every UI ready report.
    pub fn ui_ready(&self) -> watch::Receiver<UiReady> {
        self.ui_ready.subscribe()
    }
}

/// The API under `/api`, and the built UI (with index.html for unknown
/// paths, so client-side routes survive a reload). Other devices get only
/// what a phone needs to enter provider keys, unless `lan_control` opens the
/// library and playback to them too. Settings always stay on the device.
pub fn router(state: Arc<AppState>, web_dir: &Path, lan_control: bool) -> Router {
    let ui = ServeDir::new(web_dir).fallback(ServeFile::new(web_dir.join("index.html")));
    let router = Router::new()
        .route("/api/health", get(health))
        .route("/api/ui/ready", post(ui_ready))
        .route("/api/bench", post(bench))
        .route("/api/events", get(events::stream))
        .route("/api/diagnostics/errors", get(recent_errors))
        .merge(library::routes())
        .merge(files::routes())
        .merge(settings::routes())
        .merge(streetlight::routes())
        .fallback_service(ui)
        .with_state(state);
    if lan_control {
        router
    } else {
        router.layer(axum::middleware::from_fn(kiosk_only))
    }
}

/// `/api/phone/keys` checks its own pairing code.
const LAN_PATHS: &[&str] = &["/api/health", "/api/phone/keys", "/phone.html", "/phone.js"];

async fn kiosk_only(
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    let open = LAN_PATHS.contains(&request.uri().path());
    if open || library::require_local(peer, request.headers()).is_ok() {
        return next.run(request).await;
    }
    (
        StatusCode::FORBIDDEN,
        "rpimc is controlled from its TV. lan_control in config.toml opens it to this network.\n",
    )
        .into_response()
}

async fn recent_errors(
    State(state): State<Arc<AppState>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> Result<Json<Vec<String>>, library::ApiError> {
    library::require_local(peer, &headers)?;
    Ok(Json(state.recent_errors.list()))
}

async fn health(State(state): State<Arc<AppState>>) -> Json<Health> {
    Json(Health {
        version: env!("CARGO_PKG_VERSION").into(),
        host: state.host.clone(),
        display_mode: state.display_mode.clone(),
        uptime_s: state.started.elapsed().as_secs(),
    })
}

async fn ui_ready(
    State(state): State<Arc<AppState>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(report): Json<ReadyReport>,
) -> Result<Json<UiReady>, library::ApiError> {
    // A browser on another device must not cancel the kiosk startup timer.
    library::require_local(peer, &headers)?;
    state.ui_ready.send_modify(|r| {
        r.count += 1;
        r.load_ms = report.load_ms;
    });
    Ok(Json(state.ui_ready.borrow().clone()))
}

/// A UI benchmark result (web/src/bench.ts), logged as one JSON line under
/// the `bench` target for tools/bench.sh to pick out of the journal.
async fn bench(Json(result): Json<serde_json::Value>) -> Json<serde_json::Value> {
    tracing::info!(target: "bench", "{result}");
    Json(serde_json::json!({ "ok": true }))
}

#[cfg(test)]
mod tests;
