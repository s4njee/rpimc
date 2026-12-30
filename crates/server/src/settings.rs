use std::collections::BTreeMap;
use std::fs;
use std::io::{ErrorKind, Write};
use std::net::{IpAddr, SocketAddr, UdpSocket};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, ensure};
use axum::extract::{ConnectInfo, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::routing::{get, post};
use axum::{Json, Router};
use rpimc_library::Library;
use serde::{Deserialize, Serialize};
use tempfile::NamedTempFile;
use tokio::sync::{mpsc, oneshot};
use toml_edit::{Array, DocumentMut, Item, Table, value};
use ts_rs::TS;

use crate::library::{ApiError, require_local};
use crate::{AppState, Event};

#[derive(Clone)]
pub struct Settings {
    config: PathBuf,
    secrets: PathBuf,
    listen: SocketAddr,
    changes: Arc<Mutex<SavedChanges>>,
    provider_problems: Arc<Mutex<BTreeMap<String, String>>>,
    pairing: Arc<Mutex<Option<Pairing>>>,
    restart: Option<mpsc::Sender<RestartRequest>>,
}

pub type RestartRequest = oneshot::Sender<Result<(), String>>;

#[derive(Default)]
struct SavedChanges {
    preferences: bool,
    tmdb: bool,
    omdb: bool,
}

impl SavedChanges {
    fn any(&self) -> bool {
        self.preferences || self.tmdb || self.omdb
    }
}

struct Pairing {
    code: String,
    origin: String,
    expires: Instant,
    attempts: u8,
}

#[derive(Clone, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct Preferences {
    language: String,
    region: String,
    anime_titles: String,
    match_refresh_rate: bool,
    hdr_enabled: bool,
    audio_languages: Vec<String>,
    subtitle_languages: Vec<String>,
    bitstream: Vec<String>,
}

#[derive(Serialize, TS)]
#[ts(export)]
pub struct SettingsView {
    preferences: Preferences,
    tmdb_configured: bool,
    omdb_configured: bool,
    tmdb: ProviderStatus,
    omdb: ProviderStatus,
    restart_required: bool,
    restart_available: bool,
    playback_busy: bool,
    phone_pending: bool,
}

#[derive(Serialize, TS)]
#[ts(export)]
pub struct ProviderStatus {
    changed: bool,
    problem: Option<String>,
    queued: u32,
}

#[derive(Deserialize)]
struct Keys {
    tmdb: Option<String>,
    omdb: Option<String>,
}

#[derive(Deserialize)]
struct PhoneKeys {
    code: String,
    #[serde(flatten)]
    keys: Keys,
}

#[derive(Serialize, TS)]
#[ts(export)]
pub struct PhonePairing {
    url: String,
    code: String,
    qr_svg: String,
    expires_in: u16,
}

pub fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/api/settings", get(read).post(save))
        .route("/api/settings/keys", post(keys))
        .route("/api/settings/phone", post(pair))
        .route("/api/settings/restart", post(restart))
        .route("/api/phone/keys", post(phone_keys))
}

impl Settings {
    pub fn new(config: PathBuf, secrets: PathBuf, listen: SocketAddr) -> Self {
        Self {
            config,
            secrets,
            listen,
            changes: Default::default(),
            provider_problems: Default::default(),
            pairing: Default::default(),
            restart: None,
        }
    }

    pub fn with_restart(mut self, restart: Option<mpsc::Sender<RestartRequest>>) -> Self {
        self.restart = restart;
        self
    }

    pub fn provider_problem(&self, provider: &str, reason: &str) {
        self.provider_problems
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(provider.to_owned(), reason.to_owned());
    }

    fn read(&self, library: &Library, playback_busy: bool) -> Result<SettingsView> {
        // Read pairing before taking the write lock, in the same order as
        // phone saves. The pairing lock covers a phone save through commit.
        let pairing = self.pairing.lock().unwrap_or_else(|e| e.into_inner());
        let changes = self.changes.lock().unwrap_or_else(|e| e.into_inner());
        let phone_pending = pairing.as_ref().is_some_and(Pairing::active);
        drop(pairing);
        let config = document(&self.config)?;
        let secrets = document(&self.secrets)?;
        let nested = |section: &str, field: &str| {
            config
                .as_table()
                .get(section)
                .and_then(Item::as_table)
                .and_then(|t| t.get(field))
        };
        let string = |section, field, default: &str| {
            nested(section, field)
                .and_then(Item::as_str)
                .unwrap_or(default)
                .to_owned()
        };
        let strings = |field| {
            nested("player", field)
                .and_then(Item::as_array)
                .map(|list| {
                    list.iter()
                        .filter_map(|item| item.as_str().map(str::to_owned))
                        .collect()
                })
                .unwrap_or_default()
        };
        let flag = |field| {
            nested("player", field)
                .and_then(Item::as_bool)
                .unwrap_or(true)
        };
        let has_key = |key| {
            secrets
                .as_table()
                .get(key)
                .and_then(Item::as_str)
                .is_some_and(|s| !s.trim().is_empty())
        };
        let problems = self
            .provider_problems
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        Ok(SettingsView {
            preferences: Preferences {
                language: string("scrape", "language", "en-US"),
                region: string("scrape", "region", "US"),
                anime_titles: string("scrape", "anime_titles", "auto"),
                match_refresh_rate: flag("match_refresh_rate"),
                hdr_enabled: flag("hdr_enabled"),
                audio_languages: strings("audio_languages"),
                subtitle_languages: strings("subtitle_languages"),
                bitstream: strings("bitstream"),
            },
            tmdb_configured: has_key("tmdb"),
            omdb_configured: has_key("omdb"),
            tmdb: ProviderStatus {
                changed: changes.tmdb,
                problem: problems.get("tmdb").cloned(),
                queued: library
                    .pending_jobs("tmdb")?
                    .saturating_add(library.pending_series_jobs("tmdb")?),
            },
            omdb: ProviderStatus {
                changed: changes.omdb,
                problem: problems.get("omdb").cloned(),
                queued: library.pending_jobs("omdb")?,
            },
            restart_required: changes.any(),
            restart_available: self.restart.is_some(),
            playback_busy,
            phone_pending,
        })
    }

    fn save(&self, prefs: &Preferences) -> Result<()> {
        let mut changes = self.changes.lock().unwrap_or_else(|e| e.into_inner());
        let mut config = document(&self.config)?;
        let before = config.to_string();
        let scrape = section(&mut config, "scrape")?;
        scrape["language"] = value(&prefs.language);
        scrape["region"] = value(&prefs.region);
        if prefs.anime_titles == "auto" {
            scrape.remove("anime_titles");
        } else {
            scrape["anime_titles"] = value(&prefs.anime_titles);
        }
        let player = section(&mut config, "player")?;
        player["match_refresh_rate"] = value(prefs.match_refresh_rate);
        player["hdr_enabled"] = value(prefs.hdr_enabled);
        player["audio_languages"] = value(prefs.audio_languages.iter().collect::<Array>());
        player["subtitle_languages"] = value(prefs.subtitle_languages.iter().collect::<Array>());
        player["bitstream"] = value(prefs.bitstream.iter().collect::<Array>());
        if before != config.to_string() {
            write_document(&self.config, &config)?;
            changes.preferences = true;
        }
        Ok(())
    }

    fn save_keys(&self, keys: Keys) -> Result<()> {
        let mut changes = self.changes.lock().unwrap_or_else(|e| e.into_inner());
        let mut secrets = document(&self.secrets)?;
        let tmdb = update_key(&mut secrets, "tmdb", keys.tmdb.as_deref());
        let omdb = update_key(&mut secrets, "omdb", keys.omdb.as_deref());
        if tmdb || omdb {
            write_document(&self.secrets, &secrets)?;
            changes.tmdb |= tmdb;
            changes.omdb |= omdb;
        }
        Ok(())
    }

    fn save_phone_keys(&self, request: PhoneKeys, origin: Option<&str>) -> Result<(), ApiError> {
        let mut pending = self.pairing.lock().unwrap_or_else(|e| e.into_inner());
        let Some(pair) = pending.as_mut().filter(|pair| pair.active()) else {
            return Err(ApiError(
                StatusCode::FORBIDDEN,
                "Generate a fresh code on the TV".into(),
            ));
        };
        if origin != Some(pair.origin.as_str()) {
            return Err(ApiError(
                StatusCode::FORBIDDEN,
                "Use the address shown on the TV".into(),
            ));
        }
        if request.code != pair.code {
            pair.attempts -= 1;
            return Err(ApiError(StatusCode::FORBIDDEN, "Code did not match".into()));
        }
        self.save_keys(request.keys)?;
        *pending = None;
        Ok(())
    }

    fn pair(&self) -> Result<PhonePairing> {
        let ip = self.listen.ip();
        let ip = if ip.is_unspecified() {
            let socket = UdpSocket::bind("0.0.0.0:0")?;
            socket.connect("1.1.1.1:80")?;
            socket.local_addr()?.ip()
        } else {
            ip
        };
        ensure!(
            is_lan(ip) && !ip.is_loopback(),
            "rpimc has no LAN address for pairing"
        );
        let origin = format!("http://{}", SocketAddr::new(ip, self.listen.port()));
        let url = format!("{origin}/phone.html");
        let code = format!("{:06}", rand::random_range(0..1_000_000));
        let qr_svg = qrcode::QrCode::new(url.as_bytes())?
            .render::<qrcode::render::svg::Color>()
            .min_dimensions(240, 240)
            .build();
        let expires_in = 300;
        *self.pairing.lock().unwrap_or_else(|e| e.into_inner()) = Some(Pairing {
            code: code.clone(),
            origin,
            expires: Instant::now() + Duration::from_secs(expires_in.into()),
            attempts: 5,
        });
        Ok(PhonePairing {
            url,
            code,
            qr_svg,
            expires_in,
        })
    }
}

impl Pairing {
    fn active(&self) -> bool {
        self.expires > Instant::now() && self.attempts > 0
    }
}

fn update_key(doc: &mut DocumentMut, field: &str, input: Option<&str>) -> bool {
    let Some(input) = input else { return false };
    let input = input.trim();
    let saved = doc.get(field).and_then(Item::as_str);
    if saved.unwrap_or_default() == input {
        return false;
    }
    if input.is_empty() {
        doc.remove(field);
    } else {
        doc[field] = value(input);
    }
    true
}

fn document(path: &Path) -> Result<DocumentMut> {
    match fs::read_to_string(path) {
        Ok(text) => text
            .parse()
            .map_err(|_| anyhow::anyhow!("invalid TOML in {}", path.display())),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(DocumentMut::new()),
        Err(error) => Err(error).with_context(|| format!("reading {}", path.display())),
    }
}

fn section<'a>(doc: &'a mut DocumentMut, key: &str) -> Result<&'a mut Table> {
    doc.entry(key)
        .or_insert(Item::Table(Table::new()))
        .as_table_mut()
        .with_context(|| format!("invalid {key} section"))
}

fn write_document(path: &Path, doc: &DocumentMut) -> Result<()> {
    let dir = path
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    fs::create_dir_all(dir)?;
    let mut temp = NamedTempFile::new_in(dir)?;
    temp.write_all(doc.to_string().as_bytes())?;
    temp.as_file().sync_all()?;
    temp.persist(path)
        .with_context(|| format!("writing {}", path.display()))?;
    Ok(())
}

fn check_keys(keys: &Keys) -> Result<(), ApiError> {
    if keys.tmdb.is_none() && keys.omdb.is_none() {
        return Err(ApiError(
            StatusCode::BAD_REQUEST,
            "Enter a provider key".into(),
        ));
    }
    for key in [keys.tmdb.as_deref(), keys.omdb.as_deref()]
        .into_iter()
        .flatten()
    {
        if key.len() > 4096
            || !key
                .trim()
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
        {
            return Err(ApiError(
                StatusCode::BAD_REQUEST,
                "Invalid provider key format".into(),
            ));
        }
    }
    Ok(())
}

fn is_lan(ip: IpAddr) -> bool {
    match ip.to_canonical() {
        IpAddr::V4(ip) => ip.is_private() || ip.is_link_local() || ip.is_loopback(),
        IpAddr::V6(ip) => ip.is_unique_local() || ip.is_unicast_link_local() || ip.is_loopback(),
    }
}

fn settings(state: &AppState) -> Result<Settings, ApiError> {
    state.settings.clone().ok_or_else(|| {
        ApiError(
            StatusCode::SERVICE_UNAVAILABLE,
            "Settings unavailable".into(),
        )
    })
}

async fn read(
    State(state): State<Arc<AppState>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> Result<Json<SettingsView>, ApiError> {
    require_local(peer, &headers)?;
    let settings = settings(&state)?;
    let busy = state.player.busy();
    let library = state.library.clone();
    Ok(Json(
        tokio::task::spawn_blocking(move || settings.read(&library, busy)).await??,
    ))
}

async fn save(
    State(state): State<Arc<AppState>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(prefs): Json<Preferences>,
) -> Result<StatusCode, ApiError> {
    require_local(peer, &headers)?;
    let lang = |s: &str| {
        !s.is_empty() && s.len() <= 32 && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
    };
    let language_list = |values: &[String]| values.len() <= 16 && values.iter().all(|s| lang(s));
    if !lang(&prefs.language)
        || prefs.region.len() != 2
        || !prefs.region.bytes().all(|b| b.is_ascii_uppercase())
        || !matches!(
            prefs.anime_titles.as_str(),
            "auto" | "english" | "romaji" | "native"
        )
        || !language_list(&prefs.audio_languages)
        || !language_list(&prefs.subtitle_languages)
        || prefs.bitstream.len() > 4
        || !prefs
            .bitstream
            .iter()
            .all(|s| matches!(s.as_str(), "ac3" | "eac3" | "dts" | "truehd"))
    {
        return Err(ApiError(
            StatusCode::BAD_REQUEST,
            "Check the language codes, two-letter region and audio formats".into(),
        ));
    }
    let settings = settings(&state)?;
    tokio::task::spawn_blocking(move || settings.save(&prefs)).await??;
    let _ = state.events.send(Event::SettingsChanged);
    Ok(StatusCode::NO_CONTENT)
}

async fn keys(
    State(state): State<Arc<AppState>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(keys): Json<Keys>,
) -> Result<StatusCode, ApiError> {
    require_local(peer, &headers)?;
    check_keys(&keys)?;
    let settings = settings(&state)?;
    tokio::task::spawn_blocking(move || settings.save_keys(keys)).await??;
    let _ = state.events.send(Event::SettingsChanged);
    Ok(StatusCode::NO_CONTENT)
}

async fn pair(
    State(state): State<Arc<AppState>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> Result<Json<PhonePairing>, ApiError> {
    require_local(peer, &headers)?;
    let pair = settings(&state)?
        .pair()
        .map_err(|e| ApiError(StatusCode::SERVICE_UNAVAILABLE, e.to_string()))?;
    Ok(Json(pair))
}

async fn phone_keys(
    State(state): State<Arc<AppState>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(request): Json<PhoneKeys>,
) -> Result<StatusCode, ApiError> {
    if !is_lan(peer.ip()) {
        return Err(ApiError(
            StatusCode::FORBIDDEN,
            "Pairing is available on the local network".into(),
        ));
    }
    check_keys(&request.keys)?;
    let settings = settings(&state)?;
    tokio::task::spawn_blocking(move || {
        let origin = headers
            .get(header::ORIGIN)
            .and_then(|value| value.to_str().ok());
        settings.save_phone_keys(request, origin)
    })
    .await??;
    let _ = state.events.send(Event::SettingsChanged);
    Ok(StatusCode::NO_CONTENT)
}
async fn restart(
    State(state): State<Arc<AppState>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> Result<StatusCode, ApiError> {
    require_local(peer, &headers)?;
    let settings = settings(&state)?;
    let unavailable = || {
        ApiError(
            StatusCode::SERVICE_UNAVAILABLE,
            "Restart is unavailable".into(),
        )
    };
    let sender = settings.restart.ok_or_else(unavailable)?;
    if !state.player.reserve_restart() {
        return Err(ApiError(
            StatusCode::CONFLICT,
            "Stop playback before restarting, or wait for the restart in progress.".into(),
        ));
    }
    let (reply, acknowledged) = oneshot::channel();
    if sender.try_send(reply).is_err() {
        state.player.cancel_restart();
        return Err(unavailable());
    }
    acknowledged
        .await
        .map_err(|_| {
            state.player.cancel_restart();
            unavailable()
        })?
        .map_err(|message| ApiError(StatusCode::CONFLICT, message))?;
    Ok(StatusCode::ACCEPTED)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_phone_save_clears_pairing_and_marks_the_changed_provider() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("config.toml");
        let secrets = dir.path().join("secrets.toml");
        let settings = Settings::new(config, secrets, "192.168.1.2:8787".parse().unwrap());
        let library = Library::open_in_memory(dir.path().join("art")).unwrap();
        settings.provider_problem("tmdb", "TMDB refused the API key");
        let pair = settings.pair().unwrap();
        let origin = pair.url.strip_suffix("/phone.html").unwrap();
        let request = || PhoneKeys {
            code: pair.code.clone(),
            keys: Keys {
                tmdb: Some("new-test-key".into()),
                omdb: None,
            },
        };
        assert!(settings.read(&library, false).unwrap().phone_pending);
        assert!(settings.save_phone_keys(request(), Some(origin)).is_ok());
        let view = settings.read(&library, false).unwrap();
        assert!(!view.phone_pending);
        assert!(view.restart_required && view.tmdb_configured && view.tmdb.changed);
        assert!(!view.omdb.changed);
        assert_eq!(
            view.tmdb.problem.as_deref(),
            Some("TMDB refused the API key")
        );
        assert!(settings.save_phone_keys(request(), Some(origin)).is_err());
        let public = serde_json::to_string(&view).unwrap();
        assert!(!public.contains("new-test-key"));
    }

    #[test]
    fn a_pairing_code_locks_after_five_wrong_tries_and_expires() {
        let dir = tempfile::tempdir().unwrap();
        let secrets = dir.path().join("secrets.toml");
        let settings = Settings::new(
            dir.path().join("config.toml"),
            secrets.clone(),
            "192.168.1.2:8787".parse().unwrap(),
        );
        let pair = settings.pair().unwrap();
        let origin = pair.url.strip_suffix("/phone.html").unwrap().to_owned();
        let request = |code: &str| PhoneKeys {
            code: code.into(),
            keys: Keys {
                tmdb: Some("new-test-key".into()),
                omdb: None,
            },
        };
        for _ in 0..5 {
            assert!(
                settings
                    .save_phone_keys(request("wrong"), Some(&origin))
                    .is_err()
            );
        }
        assert!(
            settings
                .save_phone_keys(request(&pair.code), Some(&origin))
                .is_err()
        );

        let pair = settings.pair().unwrap();
        settings.pairing.lock().unwrap().as_mut().unwrap().expires = Instant::now();
        assert!(
            settings
                .save_phone_keys(request(&pair.code), Some(&origin))
                .is_err()
        );
        assert!(!secrets.exists());
    }
}
