//! Server-to-UI events over a WebSocket (`/api/events`).

use std::sync::Arc;

use axum::Extension;
use axum::extract::State;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::response::Response;
use rpimc_library::ScanStats;
use rpimc_player::{Player, PlayerStatus};
use serde::Serialize;
use tokio::sync::{broadcast, watch};
use ts_rs::TS;

use crate::AppState;
use crate::auth::Client;

#[derive(Clone, Debug, Serialize, TS)]
#[serde(tag = "type", rename_all = "snake_case")]
#[ts(export)]
pub enum Event {
    /// A scan is walking a source; `visited` counts entries so far.
    Scanning {
        source: String,
        visited: u32,
    },
    /// A scan finished.
    Scanned {
        stats: ScanStats,
    },
    /// Movies changed (new, gone, probed or play state): refetch the list.
    Library,
    Player {
        status: PlayerStatus,
    },
    /// Items still waiting for a provider (0 when matching is done):
    /// films under the provider's name ("tmdb"), series under
    /// "series:<provider>".
    Matching {
        provider: String,
        pending: u32,
    },
    /// A device asks to pair: show this code for `expires_s` seconds, or
    /// hide it. Only the TV's own page is told.
    Pairing {
        code: Option<String>,
        expires_s: u32,
    },
    /// A provider stopped working until the owner acts (e.g. a refused key).
    ProviderProblem {
        provider: String,
        message: String,
    },
}

/// Re-sends player updates as events and keeps the latest for new pages.
pub fn forward_player(
    player: &Player,
    events: broadcast::Sender<Event>,
) -> watch::Receiver<PlayerStatus> {
    let mut rx = player.subscribe();
    let (tx, latest) = watch::channel(PlayerStatus::idle());
    tokio::spawn(async move {
        loop {
            match rx.recv().await {
                Ok(status) => {
                    let ended = status.state == rpimc_player::PlayerState::Idle;
                    let _ = tx.send(status.clone());
                    let _ = events.send(Event::Player { status });
                    // Play state changed: cards show new progress.
                    if ended {
                        let _ = events.send(Event::Library);
                    }
                }
                Err(broadcast::error::RecvError::Lagged(_)) => continue,
                Err(broadcast::error::RecvError::Closed) => break,
            }
        }
    });
    latest
}

pub async fn stream(
    ws: WebSocketUpgrade,
    State(state): State<Arc<AppState>>,
    Extension(client): Extension<Client>,
) -> Response {
    ws.on_upgrade(move |socket| send_events(socket, state, client))
}

async fn send_events(mut socket: WebSocket, state: Arc<AppState>, client: Client) {
    let mut rx = state.events.subscribe();
    // A page opened mid-playback learns the player's state at once.
    let current = Event::Player {
        status: state.player_status.borrow().clone(),
    };
    if send(&mut socket, &current).await.is_err() {
        return;
    }
    loop {
        tokio::select! {
            event = rx.recv() => match event {
                Ok(Event::Pairing { .. }) if client != Client::Local => {}
                Ok(event) => if send(&mut socket, &event).await.is_err() { return },
                // Too slow to keep up: a refetch covers whatever was missed.
                Err(broadcast::error::RecvError::Lagged(_)) => {
                    if send(&mut socket, &Event::Library).await.is_err() { return }
                }
                Err(broadcast::error::RecvError::Closed) => return,
            },
            incoming = socket.recv() => if !matches!(incoming, Some(Ok(_))) { return },
        }
    }
}

async fn send(socket: &mut WebSocket, event: &Event) -> Result<(), axum::Error> {
    let text = serde_json::to_string(event).unwrap_or_default();
    socket.send(Message::Text(text.into())).await
}
