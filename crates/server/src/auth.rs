//! Who may use the API.
//!
//! The TV's own browser and command-line tools on the Pi connect over
//! loopback and are trusted. Every other client pairs once: it asks for a
//! code, the TV shows it, and typing it in returns a token. The token is
//! kept as a cookie by browsers and sent as `Authorization: Bearer` by apps.
//!
//! Loopback alone is not proof: a web page can point its own host name at
//! 127.0.0.1, or a proxy on this machine can forward strangers. So the Host
//! header must name loopback too. Requests a browser marks as coming from
//! another site (`Origin`) are refused whoever sends them.

use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use axum::extract::{ConnectInfo, Request, State};
use axum::http::header::{AUTHORIZATION, COOKIE, HOST, ORIGIN, RETRY_AFTER, SET_COOKIE};
use axum::http::{HeaderMap, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tracing::{info, warn};
use ts_rs::TS;

use crate::{AppState, Event};

const COOKIE_NAME: &str = "rpimc_token";
/// Browsers cap a cookie's life at 400 days.
const COOKIE_MAX_AGE_S: u64 = 400 * 24 * 3600;
const CODE_LIFE: Duration = Duration::from_secs(120);
/// Wrong guesses before a code dies. A new one comes only when its time is
/// up, so guessing a six-digit code takes most of a year.
const MAX_ATTEMPTS: u32 = 5;
const MAX_NAME: usize = 60;

/// How a request was let in; handlers read it as an `Extension`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Client {
    /// This machine: the TV's browser.
    Local,
    Paired,
    /// Not paired: may only reach the pairing routes.
    Unknown,
}

/// A paired client, as stored in devices.json. Only the token's hash is kept.
#[derive(Clone, Debug, Deserialize, Serialize)]
struct Device {
    name: String,
    token_sha256: String,
    /// Unix seconds.
    paired_at: u64,
}

struct Pairing {
    code: String,
    expires: Instant,
    attempts: u32,
}

#[derive(Default)]
struct Inner {
    devices: Vec<Device>,
    pairing: Option<Pairing>,
}

pub struct Auth {
    /// None keeps devices in memory only (tests).
    store: Option<PathBuf>,
    inner: Mutex<Inner>,
}

#[derive(Debug, PartialEq, Eq)]
enum Refused {
    WrongCode,
    NoCode,
    /// Too many wrong guesses; seconds until a new code can be asked for.
    TooMany(u64),
}

impl Auth {
    /// Loads the paired devices. An unreadable file means nobody is paired:
    /// the TV must still start, and clients can pair again.
    pub fn load(store: Option<PathBuf>) -> Self {
        let devices = match &store {
            Some(path) if path.exists() => read_devices(path).unwrap_or_else(|e| {
                warn!(error = %format!("{e:#}"), "paired devices not loaded; they must pair again");
                Vec::new()
            }),
            _ => Vec::new(),
        };
        Self {
            store,
            inner: Mutex::new(Inner {
                devices,
                pairing: None,
            }),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The code to show and how long it lasts. Asking again while one is
    /// live returns the same code, so asking cannot reset the guess count.
    fn start_pairing(&self) -> Result<(String, Duration), Refused> {
        let now = Instant::now();
        let mut inner = self.lock();
        if let Some(p) = inner.pairing.as_ref().filter(|p| p.expires > now) {
            let left = p.expires - now;
            if p.attempts >= MAX_ATTEMPTS {
                return Err(Refused::TooMany(left.as_secs() + 1));
            }
            return Ok((p.code.clone(), left));
        }
        let code = new_code();
        inner.pairing = Some(Pairing {
            code: code.clone(),
            expires: now + CODE_LIFE,
            attempts: 0,
        });
        Ok((code, CODE_LIFE))
    }

    /// Trades the code for a token, which works from now on.
    fn pair(&self, code: &str, name: &str) -> Result<String, Refused> {
        let now = Instant::now();
        let mut inner = self.lock();
        let Some(p) = inner.pairing.as_mut().filter(|p| p.expires > now) else {
            return Err(Refused::NoCode);
        };
        if p.attempts >= MAX_ATTEMPTS {
            return Err(Refused::TooMany((p.expires - now).as_secs() + 1));
        }
        if p.code != code.trim() {
            p.attempts += 1;
            return Err(Refused::WrongCode);
        }
        inner.pairing = None;
        let token = hex(&random::<32>());
        let name: String = name.trim().chars().take(MAX_NAME).collect();
        inner.devices.push(Device {
            name: if name.is_empty() {
                "Unnamed device".into()
            } else {
                name
            },
            token_sha256: digest(&token),
            paired_at: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| d.as_secs()),
        });
        if let Some(path) = &self.store
            && let Err(e) = write_devices(path, &inner.devices)
        {
            warn!(error = %format!("{e:#}"), "paired device not saved; it must pair again after a restart");
        }
        Ok(token)
    }

    fn knows(&self, token: &str) -> bool {
        let digest = digest(token);
        self.lock().devices.iter().any(|d| d.token_sha256 == digest)
    }
}

fn read_devices(path: &Path) -> Result<Vec<Device>> {
    let text =
        std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    serde_json::from_str(&text).with_context(|| format!("parsing {}", path.display()))
}

/// Writes beside the file and renames, so a power cut leaves the old one.
fn write_devices(path: &Path, devices: &[Device]) -> Result<()> {
    use std::io::Write;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    }
    let new = path.with_extension("json.new");
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = options
        .open(&new)
        .with_context(|| format!("writing {}", new.display()))?;
    file.write_all(serde_json::to_string_pretty(devices)?.as_bytes())?;
    file.sync_all()?;
    drop(file);
    std::fs::rename(&new, path).with_context(|| format!("replacing {}", path.display()))
}

fn random<const N: usize>() -> [u8; N] {
    let mut bytes = [0; N];
    getrandom::fill(&mut bytes).expect("the system's random source works");
    bytes
}

fn new_code() -> String {
    // 64 bits over a million codes: the bias is far too small to matter.
    format!("{:06}", u64::from_le_bytes(random()) % 1_000_000)
}

fn digest(token: &str) -> String {
    hex(&Sha256::digest(token.as_bytes()))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// In front of every API route: refuses other sites, then unpaired clients.
pub async fn guard(State(state): State<Arc<AppState>>, mut req: Request, next: Next) -> Response {
    let headers = req.headers();
    let host = headers.get(HOST).and_then(|h| h.to_str().ok());
    if let Some(origin) = headers.get(ORIGIN)
        && !origin
            .to_str()
            .is_ok_and(|o| host.is_some_and(|h| same_origin(o, h)))
    {
        return error(
            StatusCode::FORBIDDEN,
            "requests from other sites are refused",
        );
    }
    let peer = req
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map(|c| c.0.ip());
    let client = if peer.is_some_and(is_loopback) && host.is_none_or(is_loopback_host) {
        Client::Local
    } else if token(headers).is_some_and(|t| state.auth.knows(t)) {
        Client::Paired
    } else {
        Client::Unknown
    };
    let pairing = matches!(req.uri().path(), "/api/pair" | "/api/pair/start");
    if client == Client::Unknown && !pairing {
        return error(StatusCode::UNAUTHORIZED, "pair this device first");
    }
    req.extensions_mut().insert(client);
    next.run(req).await
}

fn error(status: StatusCode, message: &str) -> Response {
    (status, Json(serde_json::json!({ "error": message }))).into_response()
}

fn is_loopback(ip: IpAddr) -> bool {
    ip.to_canonical().is_loopback()
}

fn is_loopback_host(host: &str) -> bool {
    let name = match host.strip_prefix('[') {
        Some(v6) => v6.split(']').next().unwrap_or(""),
        None => host.split(':').next().unwrap_or(""),
    };
    name.eq_ignore_ascii_case("localhost")
        || name.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

/// `Origin` is scheme://host[:port]; a page we served names our own Host.
fn same_origin(origin: &str, host: &str) -> bool {
    origin
        .split_once("://")
        .is_some_and(|(_, authority)| authority.eq_ignore_ascii_case(host))
}

fn token(headers: &HeaderMap) -> Option<&str> {
    let bearer = headers
        .get(AUTHORIZATION)
        .and_then(|h| h.to_str().ok())
        .and_then(|h| h.strip_prefix("Bearer "));
    bearer.or_else(|| {
        headers
            .get_all(COOKIE)
            .iter()
            .filter_map(|h| h.to_str().ok())
            .flat_map(|h| h.split(';'))
            .filter_map(|c| c.trim().split_once('='))
            .find_map(|(name, value)| (name == COOKIE_NAME).then_some(value))
    })
}

#[derive(Debug, Deserialize, TS)]
#[ts(export)]
pub struct PairRequest {
    /// The code on the TV.
    pub code: String,
    /// What to call this device.
    #[serde(default)]
    pub name: String,
}

#[derive(Debug, Serialize, TS)]
#[ts(export)]
pub struct PairResponse {
    /// For apps, sent as `Authorization: Bearer`. Browsers get it as a cookie.
    pub token: String,
}

pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/api/pair/start", post(start))
        .route("/api/pair", post(pair))
}

/// Shows a code on the TV. The reply never contains it.
async fn start(State(state): State<Arc<AppState>>) -> Response {
    match state.auth.start_pairing() {
        Ok((code, left)) => {
            // For a server with no TV: the log is as private as the screen.
            info!("pairing code: {code}");
            let _ = state.events.send(Event::Pairing {
                code: Some(code),
                expires_s: left.as_secs() as u32,
            });
            StatusCode::NO_CONTENT.into_response()
        }
        Err(e) => refused(e),
    }
}

async fn pair(State(state): State<Arc<AppState>>, Json(req): Json<PairRequest>) -> Response {
    let hide = Event::Pairing {
        code: None,
        expires_s: 0,
    };
    match state.auth.pair(&req.code, &req.name) {
        Ok(token) => {
            info!(name = %req.name, "device paired");
            let _ = state.events.send(hide);
            let cookie = format!(
                "{COOKIE_NAME}={token}; Path=/; Max-Age={COOKIE_MAX_AGE_S}; HttpOnly; SameSite=Strict"
            );
            ([(SET_COOKIE, cookie)], Json(PairResponse { token })).into_response()
        }
        Err(e) => {
            if matches!(e, Refused::TooMany(_)) {
                let _ = state.events.send(hide);
            }
            refused(e)
        }
    }
}

fn refused(why: Refused) -> Response {
    match why {
        Refused::WrongCode => error(StatusCode::FORBIDDEN, "that is not the code on the TV"),
        Refused::NoCode => error(StatusCode::GONE, "the code has expired: ask for a new one"),
        Refused::TooMany(wait_s) => (
            [(RETRY_AFTER, wait_s.to_string())],
            error(
                StatusCode::TOO_MANY_REQUESTS,
                &format!("too many wrong codes: try again in {wait_s} seconds"),
            ),
        )
            .into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loopback_hosts() {
        for ok in [
            "localhost",
            "LOCALHOST:8787",
            "127.0.0.1:8787",
            "[::1]:8787",
        ] {
            assert!(is_loopback_host(ok), "{ok}");
        }
        for bad in [
            "",
            "192.168.1.5:8787",
            "127.0.0.1.evil.example",
            "localhost.evil.example",
            "[fe80::1]:80",
        ] {
            assert!(!is_loopback_host(bad), "{bad}");
        }
        assert!(is_loopback("::ffff:127.0.0.1".parse().unwrap()));
        assert!(!is_loopback("::ffff:192.168.1.5".parse().unwrap()));
    }

    #[test]
    fn origins() {
        assert!(same_origin("http://tv.local:8787", "tv.local:8787"));
        assert!(same_origin("https://media.example", "media.example"));
        assert!(!same_origin("http://evil.example", "tv.local:8787"));
        assert!(!same_origin("http://tv.local:9999", "tv.local:8787"));
        assert!(!same_origin("null", "tv.local:8787"));
    }

    #[test]
    fn a_code_works_once() {
        let auth = Auth::load(None);
        assert_eq!(auth.pair("123456", ""), Err(Refused::NoCode));
        let (code, _) = auth.start_pairing().unwrap();
        assert_eq!(code.len(), 6);
        let token = auth.pair(&code, "phone").unwrap();
        assert!(auth.knows(&token));
        assert!(!auth.knows("something else"));
        assert_eq!(auth.pair(&code, "again"), Err(Refused::NoCode));
    }

    #[test]
    fn guessing_stops_and_asking_again_does_not_reset_it() {
        let auth = Auth::load(None);
        let (code, _) = auth.start_pairing().unwrap();
        for _ in 0..MAX_ATTEMPTS {
            assert_eq!(auth.start_pairing().unwrap().0, code);
            assert_eq!(auth.pair("wrong", ""), Err(Refused::WrongCode));
        }
        assert!(matches!(auth.pair(&code, ""), Err(Refused::TooMany(_))));
        assert!(matches!(auth.start_pairing(), Err(Refused::TooMany(_))));
    }

    #[test]
    fn devices_survive_a_restart_without_their_tokens() {
        let dir = std::env::temp_dir().join(format!("rpimc-auth-{}", std::process::id()));
        let path = dir.join("devices.json");
        let auth = Auth::load(Some(path.clone()));
        let (code, _) = auth.start_pairing().unwrap();
        let token = auth.pair(&code, "phone").unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("phone") && !text.contains(&token));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        assert!(Auth::load(Some(path.clone())).knows(&token));
        std::fs::write(&path, "not json").unwrap();
        assert!(!Auth::load(Some(path)).knows(&token));
        let _ = std::fs::remove_dir_all(dir);
    }
}
