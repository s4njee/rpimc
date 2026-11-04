//! Library and playback routes.

use std::sync::Arc;

use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use rpimc_library::MovieCard;
use rpimc_player::Route;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::{AppState, Event};

pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/api/movies", get(movies))
        .route("/api/movies/{id}/poster", get(poster))
        .route("/api/movies/{id}/play", post(play))
        .route("/api/movies/{id}/watched", post(watched))
        .route("/api/player/stop", post(stop))
        .route("/api/library/scan", post(scan))
}

/// An error as a status code with a message the UI can show.
pub struct ApiError(StatusCode, String);

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.0, Json(serde_json::json!({ "error": self.1 }))).into_response()
    }
}

impl From<anyhow::Error> for ApiError {
    fn from(e: anyhow::Error) -> Self {
        Self(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}"))
    }
}

impl From<tokio::task::JoinError> for ApiError {
    fn from(e: tokio::task::JoinError) -> Self {
        Self(StatusCode::INTERNAL_SERVER_ERROR, e.to_string())
    }
}

async fn movies(State(state): State<Arc<AppState>>) -> Result<Json<Vec<MovieCard>>, ApiError> {
    let lib = state.library.clone();
    Ok(Json(
        tokio::task::spawn_blocking(move || lib.movies()).await??,
    ))
}

async fn poster(
    State(state): State<Arc<AppState>>,
    Path(id): Path<i64>,
) -> Result<Response, ApiError> {
    let lib = state.library.clone();
    let Some(path) = tokio::task::spawn_blocking(move || lib.card_poster(id)).await?? else {
        return Err(ApiError(StatusCode::NOT_FOUND, "no poster".into()));
    };
    let bytes = tokio::fs::read(&path).await.map_err(anyhow::Error::from)?;
    Ok((
        [
            (header::CONTENT_TYPE, "image/jpeg"),
            // Short: a replaced poster file shows up within minutes.
            (header::CACHE_CONTROL, "max-age=300"),
        ],
        Body::from(bytes),
    )
        .into_response())
}

#[derive(Debug, Default, Deserialize, TS)]
#[ts(export)]
pub struct PlayRequest {
    /// Ignore the resume point.
    #[serde(default)]
    pub from_start: bool,
}

#[derive(Debug, Serialize, TS)]
#[ts(export)]
pub struct PlayResponse {
    pub route: Route,
}

async fn play(
    State(state): State<Arc<AppState>>,
    Path(id): Path<i64>,
    Json(req): Json<PlayRequest>,
) -> Result<Json<PlayResponse>, ApiError> {
    if state.player.busy() {
        return Err(ApiError(
            StatusCode::CONFLICT,
            "something is already playing".into(),
        ));
    }
    let route = state
        .player
        .play(id, req.from_start)
        .await
        .map_err(|e| ApiError(StatusCode::UNPROCESSABLE_ENTITY, format!("{e:#}")))?;
    Ok(Json(PlayResponse { route }))
}

#[derive(Debug, Deserialize, TS)]
#[ts(export)]
pub struct WatchedRequest {
    pub watched: bool,
}

async fn watched(
    State(state): State<Arc<AppState>>,
    Path(id): Path<i64>,
    Json(req): Json<WatchedRequest>,
) -> Result<StatusCode, ApiError> {
    let lib = state.library.clone();
    tokio::task::spawn_blocking(move || lib.set_watched(id, req.watched)).await??;
    let _ = state.events.send(Event::Library);
    Ok(StatusCode::NO_CONTENT)
}

async fn stop(State(state): State<Arc<AppState>>) -> StatusCode {
    state.player.stop().await;
    StatusCode::NO_CONTENT
}

async fn scan(State(state): State<Arc<AppState>>) -> StatusCode {
    // A full queue means a scan is already pending: nothing to add.
    let _ = state.rescan.try_send(());
    StatusCode::ACCEPTED
}
