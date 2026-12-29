//! The Files screen: shares found on the network, their folders, and
//! playing any video in them.

use std::cmp::Ordering;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use rpimc_library::{Library, names::VIDEO_EXTENSIONS};
use rpimc_shares::{Network, Protocol, Remote, Share};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::library::{ApiError, PlayResponse};
use crate::{AppState, Event};

/// A folder on a server that stopped answering fails instead of hanging.
const READ_TIMEOUT: Duration = Duration::from_secs(20);

/// Folders servers keep for themselves.
const SYSTEM_FOLDERS: &[&str] = &[
    "lost+found",
    "@eaDir",
    "#recycle",
    "$RECYCLE.BIN",
    "System Volume Information",
];

pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/api/files/shares", get(shares))
        .route("/api/files/search", post(search))
        .route("/api/files/list", get(list))
        .route("/api/files/play", post(play))
        .route("/api/files/watched", post(watched))
}

#[derive(Debug, Serialize, TS)]
#[ts(export)]
pub struct ShareEntry {
    /// What the other file routes call it: "freya-local/raid6".
    pub id: String,
    /// The server's name without ".local".
    pub server: String,
    pub name: String,
    pub protocol: Protocol,
    /// The export path or share name on the server.
    pub remote: String,
}

impl From<&Share> for ShareEntry {
    fn from(s: &Share) -> Self {
        Self {
            id: s.id(),
            server: s.host.strip_suffix(".local").unwrap_or(&s.host).into(),
            name: s.name.clone(),
            protocol: s.protocol,
            remote: s.remote.clone(),
        }
    }
}

#[derive(Debug, Serialize, TS)]
#[ts(export)]
pub struct ShareList {
    /// False when `[shares] discover` is off.
    pub enabled: bool,
    /// The first search has not finished.
    pub searching: bool,
    pub shares: Vec<ShareEntry>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "lowercase")]
#[ts(export)]
pub enum FileKind {
    Folder,
    Video,
}

#[derive(Debug, Serialize, TS)]
#[ts(export)]
pub struct FileEntry {
    pub name: String,
    pub kind: FileKind,
    #[ts(type = "number")]
    pub size: u64,
    pub position_s: f64,
    pub duration_s: Option<f64>,
    pub watched: bool,
}

#[derive(Debug, Serialize, TS)]
#[ts(export)]
pub struct Folder {
    /// Folders first, then videos, each in natural order.
    pub entries: Vec<FileEntry>,
    /// Zero-length videos left out: nothing in them plays.
    pub empty_videos: u32,
}

#[derive(Debug, Deserialize)]
struct At {
    share: String,
    /// Relative to the share; empty for its top folder.
    #[serde(default)]
    path: String,
}

#[derive(Debug, Deserialize, TS)]
#[ts(export)]
pub struct FilePlayRequest {
    pub share: String,
    pub path: String,
    /// Ignore the resume point.
    #[serde(default)]
    pub from_start: bool,
}

#[derive(Debug, Deserialize, TS)]
#[ts(export)]
pub struct FileWatchedRequest {
    pub share: String,
    pub path: String,
    pub watched: bool,
}

async fn shares(State(state): State<Arc<AppState>>) -> Json<ShareList> {
    Json(match &state.network {
        Some(network) => ShareList {
            enabled: true,
            searching: !network.searched(),
            shares: {
                // By path, so /mnt/raid6 comes before the folders in it.
                let mut shares = network.shares();
                shares.sort_by(|a, b| (&a.host, &a.remote).cmp(&(&b.host, &b.remote)));
                shares.iter().map(Into::into).collect()
            },
        },
        None => ShareList {
            enabled: false,
            searching: false,
            shares: Vec::new(),
        },
    })
}

async fn search(State(state): State<Arc<AppState>>) -> StatusCode {
    if let Some(network) = &state.network {
        network.search_now();
    }
    StatusCode::ACCEPTED
}

/// Mounts the share if need be, then runs `work` on the resolved path off
/// the async threads, for at most [`READ_TIMEOUT`].
async fn at<T: Send + 'static>(
    state: &AppState,
    at: At,
    work: impl FnOnce(&Library, Remote, &dyn Fn(&str) -> Vec<PathBuf>) -> Result<T, ApiError>
    + Send
    + 'static,
) -> Result<T, ApiError> {
    let not_found = |m: String| ApiError(StatusCode::NOT_FOUND, m);
    let network: Arc<Network> = state
        .network
        .clone()
        .ok_or_else(|| not_found("network shares are turned off".into()))?;
    let share = network
        .share(&at.share)
        .ok_or_else(|| not_found("that share is not on the network now".into()))?;
    network.mount(&share).await.map_err(|e| {
        let what = format!("can't open {} on {}: {e}", share.name, share.host);
        ApiError(StatusCode::BAD_GATEWAY, what)
    })?;
    let library = state.library.clone();
    let task = tokio::task::spawn_blocking(move || {
        let found = network.resolve(&share, &at.path).map_err(not_found)?;
        let folder = found.aliases.clone();
        let children = move |name: &str| folder.iter().map(|p| p.join(name)).collect();
        work(&library, found, &children)
    });
    tokio::time::timeout(READ_TIMEOUT, task)
        .await
        .map_err(|_| {
            ApiError(
                StatusCode::GATEWAY_TIMEOUT,
                "the server is not answering".into(),
            )
        })??
}

async fn list(
    State(state): State<Arc<AppState>>,
    Query(query): Query<At>,
) -> Result<Json<Folder>, ApiError> {
    at(&state, query, |library, found, children| {
        Ok(Json(read_folder(library, &found.path, children)?))
    })
    .await
}

fn is_video(name: &str) -> bool {
    Path::new(name)
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| VIDEO_EXTENSIONS.contains(&e.to_ascii_lowercase().as_str()))
}

fn read_folder(
    library: &Library,
    dir: &Path,
    children: &dyn Fn(&str) -> Vec<PathBuf>,
) -> anyhow::Result<Folder> {
    let mut entries = Vec::new();
    let mut empty_videos = 0;
    for entry in std::fs::read_dir(dir)?.flatten() {
        // A name that is not UTF-8 could not be asked for again.
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        if name.starts_with('.') || SYSTEM_FOLDERS.contains(&name.as_str()) {
            continue;
        }
        // The listing says what most entries are; only videos and links
        // cost a request each.
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        let mut item = FileEntry {
            name,
            kind: FileKind::Folder,
            size: 0,
            position_s: 0.0,
            duration_s: None,
            watched: false,
        };
        if kind.is_file() && !is_video(&item.name) {
            continue;
        }
        if !kind.is_dir() {
            let Ok(meta) = std::fs::metadata(entry.path()) else {
                continue;
            };
            if !meta.is_dir() {
                if !meta.is_file() || !is_video(&item.name) {
                    continue;
                }
                if meta.len() == 0 {
                    empty_videos += 1;
                    continue;
                }
                item.kind = FileKind::Video;
                item.size = meta.len();
                if let Some((known, _)) = library.item_at(&children(&item.name))? {
                    let state = library.item_playstate(known)?;
                    item.position_s = state.position_s;
                    item.duration_s = state.duration_s;
                    item.watched = state.watched;
                }
            }
        }
        entries.push(item);
    }
    entries.sort_by(|a, b| {
        (a.kind == FileKind::Video)
            .cmp(&(b.kind == FileKind::Video))
            .then_with(|| natural(&a.name, &b.name))
    });
    Ok(Folder {
        entries,
        empty_videos,
    })
}

/// Case-insensitive order with numbers by value: "Episode 2" before
/// "Episode 10".
fn natural(a: &str, b: &str) -> Ordering {
    let (mut x, mut y) = (a, b);
    while let (Some(cx), Some(cy)) = (x.chars().next(), y.chars().next()) {
        if cx.is_ascii_digit() && cy.is_ascii_digit() {
            let digits =
                |s: &str| s.len() - s.trim_start_matches(|c: char| c.is_ascii_digit()).len();
            let (nx, rx) = x.split_at(digits(x));
            let (ny, ry) = y.split_at(digits(y));
            let (nx, ny) = (nx.trim_start_matches('0'), ny.trim_start_matches('0'));
            let order = nx.len().cmp(&ny.len()).then_with(|| nx.cmp(ny));
            if order.is_ne() {
                return order;
            }
            (x, y) = (rx, ry);
        } else {
            let order = cx.to_lowercase().cmp(cy.to_lowercase());
            if order.is_ne() {
                return order;
            }
            (x, y) = (&x[cx.len_utf8()..], &y[cy.len_utf8()..]);
        }
    }
    x.len().cmp(&y.len()).then_with(|| a.cmp(b))
}

fn video(found: &Remote) -> Result<(), ApiError> {
    if found.path.is_file() && is_video(&found.path.to_string_lossy()) {
        Ok(())
    } else {
        Err(ApiError(
            StatusCode::UNPROCESSABLE_ENTITY,
            "not a video".into(),
        ))
    }
}

async fn play(
    State(state): State<Arc<AppState>>,
    Json(req): Json<FilePlayRequest>,
) -> Result<Json<PlayResponse>, ApiError> {
    if state.player.busy() {
        return Err(ApiError(
            StatusCode::CONFLICT,
            "something is already playing".into(),
        ));
    }
    let file = At {
        share: req.share,
        path: req.path,
    };
    let (item, file_id) = at(&state, file, |library, found, _| {
        video(&found)?;
        Ok(library.open_item_at(&found.path, &found.aliases)?)
    })
    .await?;
    let route = state
        .player
        .play(item, req.from_start, file_id)
        .await
        .map_err(|e| ApiError(StatusCode::UNPROCESSABLE_ENTITY, format!("{e:#}")))?;
    Ok(Json(PlayResponse { route }))
}

async fn watched(
    State(state): State<Arc<AppState>>,
    Json(req): Json<FileWatchedRequest>,
) -> Result<StatusCode, ApiError> {
    let file = At {
        share: req.share,
        path: req.path,
    };
    at(&state, file, move |library, found, _| {
        video(&found)?;
        let (item, _) = library.open_item_at(&found.path, &found.aliases)?;
        Ok(library.set_item_watched(item, req.watched)?)
    })
    .await?;
    let _ = state.events.send(Event::Library);
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_sort_as_people_read_them() {
        let mut names = [
            "Episode 10.mkv",
            "episode 2.mkv",
            "Episode 01.mkv",
            "Épisode",
            "Akira",
        ];
        names.sort_by(|a, b| natural(a, b));
        assert_eq!(
            names,
            [
                "Akira",
                "Episode 01.mkv",
                "episode 2.mkv",
                "Episode 10.mkv",
                "Épisode"
            ]
        );
        assert_eq!(natural("a1", "a01"), "a1".cmp("a01"));
    }
}
