//! Server-to-UI events over a WebSocket (`/api/events`).

use std::sync::Arc;

use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{ConnectInfo, State};
use axum::http::HeaderMap;
use axum::response::Response;
use rpimc_library::ScanStats;
use rpimc_player::{Player, PlayerStatus, RemoteAction};
use serde::Serialize;
use tokio::sync::{broadcast, watch};
use ts_rs::TS;

use crate::AppState;

#[derive(Clone, Debug, Serialize, TS)]
#[serde(tag = "type", rename_all = "snake_case")]
#[ts(export)]
pub enum Event {
    /// A scan is walking a source; `visited` counts entries so far.
    Scanning {
        #[ts(type = "number")]
        source_id: i64,
        source: String,
        visited: u32,
    },
    /// A scan finished.
    Scanned {
        stats: ScanStats,
    },
    /// Movies changed (new, gone, probed or play state): refetch the list.
    Library,
    /// The shares found on the network changed.
    Shares,
    /// Re-read Settings after a successful save, including a save from the phone.
    SettingsChanged,
    Player {
        status: PlayerStatus,
    },
    Remote {
        action: RemoteAction,
    },
    /// Items still waiting for a provider (0 when matching is done):
    /// films under the provider's name ("tmdb"), series under
    /// "series:<provider>".
    Matching {
        provider: String,
        pending: u32,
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
    let latest = rx.clone();
    tokio::spawn(async move {
        while rx.changed().await.is_ok() {
            let status = rx.borrow_and_update().clone();
            let ended = status.state == rpimc_player::PlayerState::Idle;
            let _ = events.send(Event::Player { status });
            if ended {
                let _ = events.send(Event::Library);
            }
        }
    });
    latest
}

pub async fn stream(
    ws: WebSocketUpgrade,
    State(state): State<Arc<AppState>>,
    ConnectInfo(peer): ConnectInfo<std::net::SocketAddr>,
    headers: HeaderMap,
) -> Response {
    let navigation = crate::library::require_local(peer, &headers)
        .is_ok()
        .then(|| state.player.subscribe_navigation());
    ws.on_upgrade(move |socket| send_events(socket, state, navigation))
}

async fn send_events(
    mut socket: WebSocket,
    state: Arc<AppState>,
    mut navigation: Option<broadcast::Receiver<RemoteAction>>,
) {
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
                Ok(event) => if send(&mut socket, &event).await.is_err() { return },
                // Too slow to keep up: a refetch covers whatever was missed.
                Err(broadcast::error::RecvError::Lagged(_)) => {
                    if send(&mut socket, &Event::Library).await.is_err() { return }
                }
                Err(broadcast::error::RecvError::Closed) => return,
            },
            Ok(action) = receive_navigation(&mut navigation) => {
                if send(&mut socket, &Event::Remote { action }).await.is_err() { return }
            },
            incoming = socket.recv() => if !matches!(incoming, Some(Ok(_))) { return },
        }
    }
}

async fn receive_navigation(
    navigation: &mut Option<broadcast::Receiver<RemoteAction>>,
) -> Result<RemoteAction, broadcast::error::RecvError> {
    let Some(navigation) = navigation else {
        return std::future::pending().await;
    };
    loop {
        match navigation.recv().await {
            // Skip buffered repeat events when a browser falls behind.
            Err(broadcast::error::RecvError::Lagged(_)) => {
                *navigation = navigation.resubscribe();
            }
            result => return result,
        }
    }
}

async fn send(socket: &mut WebSocket, event: &Event) -> Result<(), axum::Error> {
    let text = serde_json::to_string(event).unwrap_or_default();
    socket.send(Message::Text(text.into())).await
}
