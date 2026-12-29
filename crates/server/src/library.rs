//! Library and playback routes.

use std::sync::Arc;

use axum::body::Body;
use axum::extract::{Path, Query, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use rpimc_library::{Item, MovieCard, MovieDetail, SeriesCard, SeriesDetail, SourceKind};
use rpimc_player::Route;
use rpimc_scrape::tmdb::Tmdb;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::{AppState, Event};

pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/api/movies", get(movies))
        .route("/api/movies/{id}", get(detail))
        .route("/api/movies/{id}/poster", get(poster))
        .route("/api/movies/{id}/backdrop", get(backdrop))
        .route("/api/movies/{id}/logo", get(logo))
        .route("/api/movies/{id}/candidates", get(candidates))
        .route("/api/movies/{id}/match", post(set_match))
        .route("/api/movies/{id}/refresh", post(refresh))
        .route("/api/movies/{id}/play", post(play))
        .route("/api/movies/{id}/watched", post(watched))
        .route("/api/player/stop", post(stop))
        .route("/api/library/scan", post(scan))
        .route("/api/shows", get(shows))
        .route("/api/anime", get(anime))
        .route("/api/series/{id}", get(series_detail))
        .route("/api/series/{id}/poster", get(series_poster))
        .route("/api/series/{id}/backdrop", get(series_backdrop))
        .route("/api/series/{id}/refresh", post(series_refresh))
        .route("/api/series/{id}/candidates", get(series_candidates))
        .route("/api/series/{id}/match", post(series_match))
        .route("/api/episodes/{id}/still", get(episode_still))
        .route("/api/episodes/{id}/play", post(play_episode))
        .route("/api/episodes/{id}/watched", post(episode_watched))
}

/// An error as a status code with a message the UI can show.
pub struct ApiError(pub StatusCode, pub String);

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

async fn detail(
    State(state): State<Arc<AppState>>,
    Path(id): Path<i64>,
) -> Result<Json<MovieDetail>, ApiError> {
    let lib = state.library.clone();
    tokio::task::spawn_blocking(move || lib.movie_detail(id))
        .await??
        .map(Json)
        .ok_or_else(|| ApiError(StatusCode::NOT_FOUND, "no such film".into()))
}

/// Serves a scaled image made by `make`. Its file name changes whenever
/// the source does, but the URL does not, so caching stays short.
async fn image(
    state: &AppState,
    id: i64,
    make: fn(&rpimc_library::Library, i64) -> anyhow::Result<Option<std::path::PathBuf>>,
    content_type: &'static str,
) -> Result<Response, ApiError> {
    let lib = state.library.clone();
    let Some(path) = tokio::task::spawn_blocking(move || make(&lib, id)).await?? else {
        return Err(ApiError(StatusCode::NOT_FOUND, "no image".into()));
    };
    let bytes = tokio::fs::read(&path).await.map_err(anyhow::Error::from)?;
    Ok((
        [
            (header::CONTENT_TYPE, content_type),
            (header::CACHE_CONTROL, "max-age=300"),
        ],
        Body::from(bytes),
    )
        .into_response())
}

async fn poster(
    State(state): State<Arc<AppState>>,
    Path(id): Path<i64>,
) -> Result<Response, ApiError> {
    image(&state, id, |l, id| l.card_poster(id), "image/jpeg").await
}

async fn backdrop(
    State(state): State<Arc<AppState>>,
    Path(id): Path<i64>,
) -> Result<Response, ApiError> {
    image(&state, id, |l, id| l.hero(id), "image/jpeg").await
}

async fn logo(
    State(state): State<Arc<AppState>>,
    Path(id): Path<i64>,
) -> Result<Response, ApiError> {
    image(&state, id, |l, id| l.logo(id), "image/png").await
}

#[derive(Debug, Deserialize)]
pub struct CandidateQuery {
    /// Search text; defaults to the film's current title.
    q: Option<String>,
    year: Option<u16>,
}

/// A TMDB film to choose from when fixing a match.
#[derive(Debug, Serialize, TS)]
#[ts(export)]
pub struct MatchCandidate {
    #[ts(type = "number")]
    pub tmdb_id: u64,
    pub title: String,
    pub original_title: String,
    pub year: Option<u16>,
    /// A small poster from TMDB's image server, if it has one.
    pub poster_url: Option<String>,
}

async fn candidates(
    State(state): State<Arc<AppState>>,
    Path(id): Path<i64>,
    Query(query): Query<CandidateQuery>,
) -> Result<Json<Vec<MatchCandidate>>, ApiError> {
    let Some(tmdb) = state.tmdb.clone() else {
        return Err(ApiError(
            StatusCode::SERVICE_UNAVAILABLE,
            "no TMDB key in secrets.toml".into(),
        ));
    };
    let lib = state.library.clone();
    let film = tokio::task::spawn_blocking(move || lib.match_query(id)).await??;
    let (title, year) = match query.q.filter(|q| !q.trim().is_empty()) {
        Some(q) => (q, query.year),
        None => (film.title, query.year.or(film.year)),
    };
    let found = tmdb
        .search_movie(&title, year)
        .await
        .map_err(|e| ApiError(StatusCode::BAD_GATEWAY, e.to_string()))?;
    Ok(Json(
        found
            .into_iter()
            .take(20)
            .map(|c| MatchCandidate {
                tmdb_id: c.id,
                title: c.title,
                original_title: c.original_title,
                year: c.year,
                poster_url: c.poster_path.map(|p| Tmdb::image_url(&p, "w185")),
            })
            .collect(),
    ))
}

#[derive(Debug, Deserialize, TS)]
#[ts(export)]
pub struct MatchRequest {
    #[ts(type = "number")]
    pub tmdb_id: u64,
}

#[derive(Debug, Serialize, TS)]
#[ts(export)]
pub struct MatchResponse {
    /// The film's id afterwards: a match to a film already in the library
    /// merges into it.
    #[ts(type = "number")]
    pub movie_id: i64,
}

async fn set_match(
    State(state): State<Arc<AppState>>,
    Path(id): Path<i64>,
    Json(req): Json<MatchRequest>,
) -> Result<Json<MatchResponse>, ApiError> {
    let lib = state.library.clone();
    let movie_id =
        tokio::task::spawn_blocking(move || lib.set_manual_match(id, req.tmdb_id)).await??;
    state.scrape_wake.notify_one();
    let _ = state.events.send(Event::Library);
    Ok(Json(MatchResponse { movie_id }))
}

/// Fetches a film's details, artwork and ratings again.
async fn refresh(
    State(state): State<Arc<AppState>>,
    Path(id): Path<i64>,
) -> Result<StatusCode, ApiError> {
    let lib = state.library.clone();
    tokio::task::spawn_blocking(move || {
        lib.enqueue(id, "tmdb")?;
        lib.enqueue(id, "omdb")
    })
    .await??;
    state.scrape_wake.notify_one();
    Ok(StatusCode::ACCEPTED)
}

#[derive(Debug, Default, Deserialize, TS)]
#[ts(export)]
pub struct PlayRequest {
    /// Ignore the resume point.
    #[serde(default)]
    pub from_start: bool,
    /// A specific version; the best one when absent.
    #[serde(default)]
    #[ts(type = "number | null")]
    pub file_id: Option<i64>,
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
        .play(Item::Movie(id), req.from_start, req.file_id)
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

async fn series_of(
    state: Arc<AppState>,
    kind: SourceKind,
) -> Result<Json<Vec<SeriesCard>>, ApiError> {
    let lib = state.library.clone();
    Ok(Json(
        tokio::task::spawn_blocking(move || lib.series_cards(kind)).await??,
    ))
}

async fn shows(State(state): State<Arc<AppState>>) -> Result<Json<Vec<SeriesCard>>, ApiError> {
    series_of(state, SourceKind::Shows).await
}

async fn anime(State(state): State<Arc<AppState>>) -> Result<Json<Vec<SeriesCard>>, ApiError> {
    series_of(state, SourceKind::Anime).await
}

async fn series_detail(
    State(state): State<Arc<AppState>>,
    Path(id): Path<i64>,
) -> Result<Json<SeriesDetail>, ApiError> {
    let lib = state.library.clone();
    tokio::task::spawn_blocking(move || lib.series_detail(id))
        .await??
        .map(Json)
        .ok_or_else(|| ApiError(StatusCode::NOT_FOUND, "no such series".into()))
}

async fn series_poster(
    State(state): State<Arc<AppState>>,
    Path(id): Path<i64>,
) -> Result<Response, ApiError> {
    image(&state, id, |l, id| l.series_poster(id), "image/jpeg").await
}

async fn series_backdrop(
    State(state): State<Arc<AppState>>,
    Path(id): Path<i64>,
) -> Result<Response, ApiError> {
    image(&state, id, |l, id| l.series_hero(id), "image/jpeg").await
}

/// An AniList entry (anime) or TMDB series (shows) to choose from when
/// fixing a series' match.
#[derive(Debug, Serialize, TS)]
#[ts(export)]
pub struct SeriesCandidate {
    #[ts(type = "number")]
    pub id: u64,
    pub title: String,
    pub original_title: String,
    pub year: Option<u16>,
    /// AniList's TV, MOVIE, OVA…; None for TMDB.
    pub format: Option<String>,
    pub episodes: Option<u32>,
    pub poster_url: Option<String>,
}

async fn series_candidates(
    State(state): State<Arc<AppState>>,
    Path(id): Path<i64>,
    Query(query): Query<CandidateQuery>,
) -> Result<Json<Vec<SeriesCandidate>>, ApiError> {
    let lib = state.library.clone();
    let series = tokio::task::spawn_blocking(move || lib.series_query(id)).await??;
    let (title, year) = match query.q.filter(|q| !q.trim().is_empty()) {
        Some(q) => (q, query.year),
        None => (series.title, query.year.or(series.year)),
    };
    let bad_gateway =
        |e: rpimc_scrape::ProviderError| ApiError(StatusCode::BAD_GATEWAY, e.to_string());
    let found: Vec<SeriesCandidate> = if series.kind == SourceKind::Anime {
        let mut found = state.anilist.search(&title).await.map_err(bad_gateway)?;
        // AniList's order ignores the year; rank as the matcher scores.
        let score = |m: &rpimc_scrape::anilist::Media| {
            rpimc_scrape::score::score(&title, year, &m.candidate())
        };
        found.sort_by(|a, b| score(b).total_cmp(&score(a)));
        found
            .into_iter()
            .map(|m| SeriesCandidate {
                id: m.id,
                title: m.title(state.anime_titles).to_owned(),
                original_title: m.romaji.clone(),
                year: m.year,
                format: m.format,
                episodes: m.episodes,
                poster_url: m.cover,
            })
            .collect()
    } else {
        let Some(tmdb) = state.tmdb.clone() else {
            return Err(ApiError(
                StatusCode::SERVICE_UNAVAILABLE,
                "no TMDB key in secrets.toml".into(),
            ));
        };
        tmdb.search_tv(&title, year)
            .await
            .map_err(bad_gateway)?
            .into_iter()
            .take(20)
            .map(|c| SeriesCandidate {
                id: c.id,
                title: c.title,
                original_title: c.original_title,
                year: c.year,
                format: None,
                episodes: None,
                poster_url: c.poster_path.map(|p| Tmdb::image_url(&p, "w185")),
            })
            .collect()
    };
    Ok(Json(found))
}

#[derive(Debug, Deserialize, TS)]
#[ts(export)]
pub struct SeriesMatchRequest {
    /// The AniList id for anime, the TMDB id for shows.
    #[ts(type = "number")]
    pub id: u64,
}

#[derive(Debug, Serialize, TS)]
#[ts(export)]
pub struct SeriesMatchResponse {
    /// The series' id now: choosing an entry another folder has merges them.
    #[ts(type = "number")]
    pub series_id: i64,
}

async fn series_match(
    State(state): State<Arc<AppState>>,
    Path(id): Path<i64>,
    Json(req): Json<SeriesMatchRequest>,
) -> Result<Json<SeriesMatchResponse>, ApiError> {
    let lib = state.library.clone();
    let series_id =
        tokio::task::spawn_blocking(move || lib.set_series_manual_match(id, req.id)).await??;
    state.scrape_wake.notify_one();
    let _ = state.events.send(Event::Library);
    Ok(Json(SeriesMatchResponse { series_id }))
}

async fn series_refresh(
    State(state): State<Arc<AppState>>,
    Path(id): Path<i64>,
) -> Result<StatusCode, ApiError> {
    let lib = state.library.clone();
    tokio::task::spawn_blocking(move || {
        let provider = match lib.series_query(id)?.kind {
            SourceKind::Anime => "anilist",
            _ => "tmdb",
        };
        lib.enqueue_series(id, provider)
    })
    .await??;
    state.scrape_wake.notify_one();
    Ok(StatusCode::ACCEPTED)
}

/// An episode's still, downloaded from TMDB the first time a row shows it:
/// a long-running show has thousands, most never seen.
async fn episode_still(
    State(state): State<Arc<AppState>>,
    Path(id): Path<i64>,
) -> Result<Response, ApiError> {
    let lib = state.library.clone();
    let (card, remote) = tokio::task::spawn_blocking(move || {
        anyhow::Ok((lib.episode_still_card(id)?, lib.episode_still(id)?.1))
    })
    .await??;
    let card = match (card, remote) {
        (Some(card), _) => card,
        (None, Some(remote)) => {
            let name = rpimc_scrape::image::file_name(&remote)
                .ok_or_else(|| ApiError(StatusCode::NOT_FOUND, "no still".into()))?
                .to_owned();
            let url = Tmdb::image_url(&remote, "w300");
            let store = state.library.art_store().join("tmdb");
            let file = rpimc_scrape::image::fetch(&*state.http, &url, &store, &name)
                .await
                .map_err(|e| ApiError(StatusCode::BAD_GATEWAY, e))?;
            let lib = state.library.clone();
            tokio::task::spawn_blocking(move || lib.set_episode_still(id, &file)).await??
        }
        (None, None) => return Err(ApiError(StatusCode::NOT_FOUND, "no still".into())),
    };
    let bytes = tokio::fs::read(&card).await.map_err(anyhow::Error::from)?;
    Ok((
        [
            (header::CONTENT_TYPE, "image/jpeg"),
            (header::CACHE_CONTROL, "max-age=86400"),
        ],
        Body::from(bytes),
    )
        .into_response())
}

async fn play_episode(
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
        .play(Item::Episode(id), req.from_start, req.file_id)
        .await
        .map_err(|e| ApiError(StatusCode::UNPROCESSABLE_ENTITY, format!("{e:#}")))?;
    Ok(Json(PlayResponse { route }))
}

async fn episode_watched(
    State(state): State<Arc<AppState>>,
    Path(id): Path<i64>,
    Json(req): Json<WatchedRequest>,
) -> Result<StatusCode, ApiError> {
    let lib = state.library.clone();
    tokio::task::spawn_blocking(move || lib.set_item_watched(Item::Episode(id), req.watched))
        .await??;
    let _ = state.events.send(Event::Library);
    Ok(StatusCode::NO_CONTENT)
}
