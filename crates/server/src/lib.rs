//! HTTP API and static UI for rpimc.
//!
//! The TV's Chromium and, later, a phone remote talk to the same routes.
//! Types the UI reads derive `ts_rs::TS`; `cargo test` writes their
//! TypeScript into `web/src/api/generated/`.

mod auth;
mod events;
mod library;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use axum::extract::State;
use axum::routing::{get, post};
use axum::{Extension, Json, Router, middleware};
use rpimc_library::Library;
use rpimc_player::{Player, PlayerStatus};
use rpimc_scrape::Http;
use rpimc_scrape::anilist::{AniList, TitleLanguage};
use rpimc_scrape::tmdb::Tmdb;
use serde::{Deserialize, Serialize};
use tokio::sync::{Notify, broadcast, mpsc, watch};
use tower_http::services::{ServeDir, ServeFile};
use ts_rs::TS;

use auth::{Auth, Client};
pub use events::Event;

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
    auth: Auth,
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
    /// Where paired devices are kept; None forgets them on exit.
    pub devices: Option<PathBuf>,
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
            devices,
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
            auth: Auth::load(devices),
        })
    }

    /// Notified on every UI ready report.
    pub fn ui_ready(&self) -> watch::Receiver<UiReady> {
        self.ui_ready.subscribe()
    }
}

/// The API under `/api`, which only this machine and paired devices may use
/// (see `auth`; serve it with connect info), and the built UI (with index.html for unknown
/// paths, so client-side routes survive a reload).
pub fn router(state: Arc<AppState>, web_dir: &Path) -> Router {
    let ui = ServeDir::new(web_dir).fallback(ServeFile::new(web_dir.join("index.html")));
    let api = Router::new()
        .route("/api/health", get(health))
        .route("/api/ui/ready", post(ui_ready))
        .route("/api/bench", post(bench))
        .route("/api/events", get(events::stream))
        .merge(auth::routes())
        .merge(library::routes())
        .route_layer(middleware::from_fn_with_state(state.clone(), auth::guard));
    api.fallback_service(ui).with_state(state)
}

async fn health(State(state): State<Arc<AppState>>) -> Json<Health> {
    Json(Health {
        version: env!("CARGO_PKG_VERSION").into(),
        host: state.host.clone(),
        display_mode: state.display_mode.clone(),
        uptime_s: state.started.elapsed().as_secs(),
    })
}

/// Only the TV's own page counts: a phone's must not end a handoff's wait.
async fn ui_ready(
    State(state): State<Arc<AppState>>,
    Extension(client): Extension<Client>,
    Json(report): Json<ReadyReport>,
) -> Json<UiReady> {
    if client == Client::Local {
        state.ui_ready.send_modify(|r| {
            r.count += 1;
            r.load_ms = report.load_ms;
        });
    }
    Json(state.ui_ready.borrow().clone())
}

/// A UI benchmark result (web/src/bench.ts), logged as one JSON line under
/// the `bench` target for tools/bench.sh to pick out of the journal.
async fn bench(Json(result): Json<serde_json::Value>) -> Json<serde_json::Value> {
    tracing::info!(target: "bench", "{result}");
    Json(serde_json::json!({ "ok": true }))
}

#[cfg(test)]
mod tests;
