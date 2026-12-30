//! Streetlight: a PC's desktop and games on the TV, through its own viewer
//! (https://github.com/s4njee/streetlight), which finds and pairs with hosts.

use std::path::PathBuf;
use std::sync::Arc;

use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use rpimc_player::App;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::AppState;
use crate::library::ApiError;

/// `[streetlight]` in config.toml.
#[derive(Clone, Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct StreetlightConfig {
    /// The viewer; packaging/pi/streetlight-build.sh puts it here.
    pub client: PathBuf,
    /// Its arguments, e.g. a host's address to skip its list of computers.
    pub args: Vec<String>,
}

impl Default for StreetlightConfig {
    fn default() -> Self {
        Self {
            client: "/opt/rpimc-streetlight/bin/streetlight-client".into(),
            args: Vec::new(),
        }
    }
}

#[derive(Debug, Serialize, TS)]
#[ts(export)]
pub struct StreetlightStatus {
    pub installed: bool,
}

pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/api/streetlight", get(status))
        .route("/api/streetlight/open", post(open))
}

async fn status(State(state): State<Arc<AppState>>) -> Json<StreetlightStatus> {
    // Looked up each time: it can be installed while rpimc runs.
    Json(StreetlightStatus {
        installed: state.streetlight.client.is_file(),
    })
}

async fn open(State(state): State<Arc<AppState>>) -> Result<StatusCode, ApiError> {
    if state.player.busy() {
        return Err(ApiError(
            StatusCode::CONFLICT,
            "something is already playing".into(),
        ));
    }
    let config = &state.streetlight;
    let app = App {
        name: "Streetlight".into(),
        program: config.client.clone().into(),
        args: config.args.iter().map(Into::into).collect(),
        // Without it GTK could pick an X display from the environment.
        env: vec![("GDK_BACKEND".into(), "wayland".into())],
        // The viewer asks the PC for a monitor of the TV's present mode.
        mode: None,
    };
    state
        .player
        .launch(app)
        .await
        .map_err(|e| ApiError(StatusCode::UNPROCESSABLE_ENTITY, format!("{e:#}")))?;
    Ok(StatusCode::NO_CONTENT)
}
