//! HTTP API and static UI for rpimc.
//!
//! The TV's Chromium and, later, a phone remote talk to the same routes.
//! Types the UI reads derive `ts_rs::TS`; `cargo test` writes their
//! TypeScript into `web/src/api/generated/`.

use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

use axum::extract::State;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use tokio::sync::watch;
use tower_http::services::{ServeDir, ServeFile};
use ts_rs::TS;

/// Shared state behind every route.
pub struct AppState {
    pub host: String,
    pub display_mode: String,
    started: Instant,
    /// Bumped each time a UI page reports it has loaded; the handoff waits on
    /// it to know the interface is back.
    ui_ready: watch::Sender<UiReady>,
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

impl AppState {
    pub fn new(host: String, display_mode: String) -> Arc<Self> {
        Arc::new(Self {
            host,
            display_mode,
            started: Instant::now(),
            ui_ready: watch::channel(UiReady::default()).0,
        })
    }

    /// Notified on every UI ready report.
    pub fn ui_ready(&self) -> watch::Receiver<UiReady> {
        self.ui_ready.subscribe()
    }
}

/// The API under `/api`, and the built UI (with index.html for unknown
/// paths, so client-side routes survive a reload).
pub fn router(state: Arc<AppState>, web_dir: &Path) -> Router {
    let ui = ServeDir::new(web_dir).fallback(ServeFile::new(web_dir.join("index.html")));
    Router::new()
        .route("/api/health", get(health))
        .route("/api/ui/ready", post(ui_ready))
        .route("/api/bench", post(bench))
        .fallback_service(ui)
        .with_state(state)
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
    Json(report): Json<ReadyReport>,
) -> Json<UiReady> {
    state.ui_ready.send_modify(|r| {
        r.count += 1;
        r.load_ms = report.load_ms;
    });
    Json(state.ui_ready.borrow().clone())
}

/// A UI benchmark result (web/src/bench.ts), logged as one JSON line under
/// the `bench` target for tools/bench.sh to pick out of the journal.
async fn bench(Json(result): Json<serde_json::Value>) -> Json<serde_json::Value> {
    tracing::info!(target: "bench", "{result}");
    Json(serde_json::json!({ "ok": true }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::{Body, to_bytes};
    use axum::http::{Request, StatusCode};
    use tower::ServiceExt;

    fn app() -> (Arc<AppState>, Router) {
        let dir = std::env::temp_dir().join(format!("rpimc-web-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("index.html"),
            "<!doctype html><title>rpimc</title>",
        )
        .unwrap();
        let state = AppState::new("test-host".into(), "none".into());
        let router = router(state.clone(), &dir);
        (state, router)
    }

    #[tokio::test]
    async fn health_reports_host_and_mode() {
        let (_, app) = app();
        let res = app
            .oneshot(Request::get("/api/health").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        let body: serde_json::Value =
            serde_json::from_slice(&to_bytes(res.into_body(), 4096).await.unwrap()).unwrap();
        assert_eq!(body["host"], "test-host");
        assert_eq!(body["display_mode"], "none");
    }

    #[tokio::test]
    async fn unknown_paths_get_the_app_shell() {
        let (_, app) = app();
        let res = app
            .oneshot(Request::get("/movies/42").body(Body::empty()).unwrap())
            .await
            .unwrap();
        let body = to_bytes(res.into_body(), 4096).await.unwrap();
        assert!(
            std::str::from_utf8(&body)
                .unwrap()
                .contains("<title>rpimc</title>")
        );
    }

    #[tokio::test]
    async fn ready_reports_wake_waiters() {
        let (state, app) = app();
        let mut rx = state.ui_ready();
        let req = Request::post("/api/ui/ready")
            .header("content-type", "application/json")
            .body(Body::from(r#"{"load_ms":450}"#))
            .unwrap();
        app.oneshot(req).await.unwrap();
        assert!(rx.has_changed().unwrap());
        assert_eq!(rx.borrow_and_update().load_ms, Some(450));
    }
}
