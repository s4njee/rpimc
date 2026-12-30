//! The Games screen: the games found in games sources, started in retroZ.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use rpimc_library::GameCard;
use rpimc_player::App;
use serde::Deserialize;

use crate::library::ApiError;
use crate::{AppState, Event};

/// Where packaging/pi/install.sh puts retroZ.
const PI_COMMAND: &str = "/opt/retroz/AppRun";
/// The Pi's GPU has no desktop OpenGL 3.3, which retroZ otherwise needs.
const PI_ARGS: &[&str] = &["--game-mode", "--renderer", "vulkan"];
/// A share that stopped answering fails instead of hanging.
const CHECK_TIMEOUT: Duration = Duration::from_secs(8);

/// `[games]` in config.toml: how a game is started. Unset keys depend on
/// whether rpimc owns the display (see [`GamesConfig::app`]).
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct GamesConfig {
    /// retroZ, or another program that takes a game's path.
    pub command: Option<String>,
    /// Arguments before the game's path.
    pub args: Option<Vec<String>>,
    pub env: BTreeMap<String, String>,
}

impl GamesConfig {
    fn app(&self, on_tv: bool, title: String, game: PathBuf) -> App {
        let command = self
            .command
            .clone()
            .unwrap_or_else(|| if on_tv { PI_COMMAND } else { "retroz" }.into());
        let args = self.args.clone().unwrap_or_else(|| {
            let args = if on_tv { PI_ARGS } else { &[] };
            args.iter().map(|&arg| arg.into()).collect()
        });
        let mut env = BTreeMap::new();
        if on_tv {
            // SDL would pick cage's X server.
            env.insert("SDL_VIDEO_DRIVER".to_owned(), "wayland".to_owned());
        }
        env.extend(self.env.clone());
        App {
            name: title,
            program: command.into(),
            args: args
                .into_iter()
                .map(Into::into)
                .chain([game.into_os_string()])
                .collect(),
            env: env.into_iter().map(|(k, v)| (k.into(), v.into())).collect(),
            mode: None,
        }
    }
}

pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/api/games", get(games))
        .route("/api/games/{id}/play", post(play))
}

async fn games(State(state): State<Arc<AppState>>) -> Result<Json<Vec<GameCard>>, ApiError> {
    let lib = state.library.clone();
    Ok(Json(
        tokio::task::spawn_blocking(move || lib.games()).await??,
    ))
}

/// Returns once the game's program is running.
async fn play(
    State(state): State<Arc<AppState>>,
    Path(id): Path<i64>,
) -> Result<StatusCode, ApiError> {
    if state.player.busy() {
        return Err(ApiError(
            StatusCode::CONFLICT,
            "something is already playing".into(),
        ));
    }
    let lib = state.library.clone();
    let game = tokio::task::spawn_blocking(move || lib.game_file(id))
        .await??
        .ok_or_else(|| ApiError(StatusCode::NOT_FOUND, "no such game".into()))?;
    let there = tokio::time::timeout(CHECK_TIMEOUT, tokio::fs::metadata(&game.path)).await;
    if !matches!(there, Ok(Ok(file)) if file.is_file()) {
        return Err(ApiError(
            StatusCode::NOT_FOUND,
            format!(
                "{} can't be read now. Is its folder's computer on?",
                game.title
            ),
        ));
    }
    let on_tv = state.display_mode == "cage";
    let app = state.games.app(on_tv, game.title, game.path);
    let program = PathBuf::from(&app.program);
    if program.is_absolute() && !program.exists() {
        return Err(ApiError(
            StatusCode::NOT_FOUND,
            "retroZ is not installed. Run tools/deploy.sh --install from the build computer".into(),
        ));
    }
    state
        .player
        .launch(app)
        .await
        .map_err(|e| ApiError(StatusCode::UNPROCESSABLE_ENTITY, format!("{e:#}")))?;
    let lib = state.library.clone();
    tokio::task::spawn_blocking(move || lib.set_game_played(id)).await??;
    let _ = state.events.send(Event::Library);
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_tv_gets_retroz_with_vulkan_and_wayland() {
        let app = GamesConfig::default().app(true, "Quest".into(), "/g/a b.sfc".into());
        assert_eq!(app.program, PI_COMMAND);
        assert_eq!(
            app.args,
            ["--game-mode", "--renderer", "vulkan", "/g/a b.sfc"]
        );
        assert_eq!(app.env, [("SDL_VIDEO_DRIVER".into(), "wayland".into())]);
    }

    #[test]
    fn the_config_replaces_the_program() {
        let config = GamesConfig {
            command: Some("retroarch".into()),
            args: Some(vec!["-f".into()]),
            env: [("SDL_VIDEO_DRIVER".into(), "x11".into())].into(),
        };
        let app = config.app(true, "Quest".into(), "/g/q.sfc".into());
        assert_eq!(app.program, "retroarch");
        assert_eq!(app.args, ["-f", "/g/q.sfc"]);
        assert_eq!(app.env, [("SDL_VIDEO_DRIVER".into(), "x11".into())]);
    }
}
