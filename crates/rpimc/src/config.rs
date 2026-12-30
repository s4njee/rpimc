use std::net::SocketAddr;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use rpimc_display::{CageConfig, DisplayMode};
use rpimc_library::SourceConfig;
use rpimc_player::PlayerConfig;
use rpimc_scrape::anilist::TitleLanguage;
use rpimc_shares::xs::{self, Tools};
use serde::Deserialize;

/// `~/.config/rpimc/config.toml`. Every key has a default, so the file is
/// optional on a desktop; the Pi's sets `display.mode = "cage"`.
#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub server: ServerConfig,
    pub display: DisplayConfig,
    pub library: LibraryConfig,
    pub player: PlayerConfig,
    pub scrape: ScrapeConfig,
    pub shares: SharesConfig,
}

/// Network shares found by zeroconf (plan.md L1.2).
#[derive(Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SharesConfig {
    /// Find xs, NFS and SMB servers by zeroconf and mount their library shares.
    pub discover: bool,
    pub every_minutes: u64,
    /// The root mount helper, run through `sudo -n`.
    pub helper: PathBuf,
    /// xsync's `xs`. Unset: `~/.local/bin/xs`, where `xs deploy` puts it,
    /// else the one on the PATH.
    pub xs_binary: Option<PathBuf>,
    pub xsync: Vec<XsyncSource>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct XsyncSource {
    pub name: String,
    pub target: String,
    pub kind: rpimc_library::SourceKind,
}

impl SharesConfig {
    /// How to run xs for the shares zeroconf finds.
    pub fn xs_tools(&self) -> Tools {
        let home = std::env::var_os("HOME").map(PathBuf::from);
        let xs = self
            .xs_binary
            .clone()
            .or_else(|| xs::installed(home.as_deref()?))
            .unwrap_or_else(|| PathBuf::from("xs"));
        // Deployed next to rpimc's own `bin` (tools/deploy.sh).
        let ssh = std::env::current_exe()
            .ok()
            .and_then(|exe| Some(exe.parent()?.parent()?.join("packaging/pi/xs-ssh")))
            .filter(|p| p.is_file());
        Tools { xs, ssh }
    }
}

impl Default for SharesConfig {
    fn default() -> Self {
        Self {
            discover: false,
            every_minutes: 5,
            helper: PathBuf::from("/usr/local/libexec/rpimc-mount"),
            xs_binary: None,
            xsync: Vec::new(),
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ScrapeConfig {
    /// Metadata language, e.g. "en-US" or "de-DE".
    pub language: String,
    /// Country whose age certification is shown, e.g. "US", "GB", "DE".
    pub region: String,
    /// Anime titles: "english", "romaji" or "native"; each falls back to
    /// the others. Unset: English for an English `language`, else romaji.
    pub anime_titles: Option<TitleLanguage>,
    pub tmdb_requests_per_second: u32,
    pub anilist_interval_ms: u64,
    pub omdb_daily_requests: u32,
}

impl ScrapeConfig {
    pub fn anime_titles(&self) -> TitleLanguage {
        self.anime_titles
            .unwrap_or(if self.language.starts_with("en") {
                TitleLanguage::English
            } else {
                TitleLanguage::Romaji
            })
    }
}

impl Default for ScrapeConfig {
    fn default() -> Self {
        Self {
            language: "en-US".into(),
            region: "US".into(),
            anime_titles: None,
            tmdb_requests_per_second: 20,
            anilist_interval_ms: 2500,
            omdb_daily_requests: 1000,
        }
    }
}

/// `~/.config/rpimc/secrets.toml` (mode 0600): provider keys, kept apart
/// from config.toml so the config can be shared and backed up freely.
#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Secrets {
    /// A TMDB v3 API key or v4 read access token.
    pub tmdb: Option<String>,
    pub omdb: Option<String>,
}

impl std::fmt::Debug for Secrets {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Secrets")
            .field("tmdb", &self.tmdb.as_ref().map(|_| "<set>"))
            .field("omdb", &self.omdb.as_ref().map(|_| "<set>"))
            .finish()
    }
}

impl Secrets {
    pub(crate) fn path() -> PathBuf {
        xdg("XDG_CONFIG_HOME", ".config").join("rpimc/secrets.toml")
    }

    /// Loads the secrets file beside the config, if there is one. Warns
    /// when others can read it; never prints a key.
    pub fn load() -> Result<Self> {
        use std::os::unix::fs::PermissionsExt;
        let path = Self::path();
        let Ok(meta) = std::fs::metadata(&path) else {
            return Ok(Self::default());
        };
        if meta.permissions().mode() & 0o077 != 0 {
            tracing::warn!(path = %path.display(), "secrets file is readable by others: chmod 600 it");
        }
        let text = std::fs::read_to_string(&path)
            .with_context(|| format!("reading {}", path.display()))?;
        let secrets: Self = parse_settings(&path, &text)?;
        Ok(Self {
            tmdb: secrets.tmdb.filter(|k| !k.trim().is_empty()),
            omdb: secrets.omdb.filter(|k| !k.trim().is_empty()),
        })
    }
}

#[derive(Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct LibraryConfig {
    /// Default: ~/.local/share/rpimc/library.db
    pub db: Option<PathBuf>,
    /// Scaled artwork. Default: ~/.cache/rpimc/art
    pub art_cache: Option<PathBuf>,
    pub sources: Vec<SourceConfig>,
    /// Rescan every source this often (inotify for local folders comes later).
    pub rescan_minutes: u64,
    /// ffprobe processes at once; two keep a Pi responsive while it scans.
    pub probe_jobs: usize,
}

impl Default for LibraryConfig {
    fn default() -> Self {
        Self {
            db: None,
            art_cache: None,
            sources: Vec::new(),
            rescan_minutes: 30,
            probe_jobs: 2,
        }
    }
}

impl LibraryConfig {
    pub fn db_path(&self) -> PathBuf {
        self.db
            .clone()
            .unwrap_or_else(|| xdg("XDG_DATA_HOME", ".local/share").join("rpimc/library.db"))
    }

    pub fn art_cache_dir(&self) -> PathBuf {
        self.art_cache
            .clone()
            .unwrap_or_else(|| xdg("XDG_CACHE_HOME", ".cache").join("rpimc/art"))
    }
}

fn xdg(var: &str, home_relative: &str) -> PathBuf {
    std::env::var_os(var)
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(home_relative)))
        .unwrap_or_else(|| PathBuf::from("."))
}

#[derive(Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ServerConfig {
    pub listen: SocketAddr,
    /// The built UI (`web/dist`).
    pub web_dir: PathBuf,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            listen: SocketAddr::from(([0, 0, 0, 0], 8787)),
            web_dir: PathBuf::from("web/dist"),
        }
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct DisplayConfig {
    pub mode: DisplayMode,
    pub cage: CageConfig,
}

impl Config {
    /// Loads `path`, else the default location if it exists, else defaults.
    pub fn load(path: Option<&Path>) -> Result<Self> {
        let path = match path {
            Some(p) => p.to_path_buf(),
            None => match default_path() {
                Some(p) if p.exists() => p,
                _ => return Ok(Self::default()),
            },
        };
        let text = std::fs::read_to_string(&path)
            .with_context(|| format!("reading {}", path.display()))?;
        parse_settings(&path, &text)
    }
}

// A TOML error can include the input line and even the offending value in
// its message. Keep both out of stderr (the service journal), including
// when a key has accidentally been pasted into config.toml.
fn parse_settings<T: serde::de::DeserializeOwned>(path: &Path, text: &str) -> Result<T> {
    toml::from_str(text).map_err(|error| {
        let location = error.span().map_or_else(String::new, |span| {
            let before = &text.as_bytes()[..span.start.min(text.len())];
            let line = 1 + before.iter().filter(|&&b| b == b'\n').count();
            format!(" at line {line}")
        });
        anyhow::anyhow!(
            "Invalid TOML or setting in {}{location}. Correct the file and restart rpimc (sudo systemctl restart rpimc.service on the Pi).",
            path.display()
        )
    })
}

pub(crate) fn default_path() -> Option<PathBuf> {
    Some(xdg("XDG_CONFIG_HOME", ".config").join("rpimc/config.toml"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pi_config_parses() {
        let config: Config = toml::from_str(
            r#"
            [server]
            web_dir = "/home/sanjee/rpimc/web"
            [display]
            mode = "cage"
            [display.cage]
            output_mode = "1920x1080@60"
            scale = 1
            [[library.sources]]
            name = "Films"
            path = "/mnt/films"
            kind = "movies"
            [player.hdr]
            mpv = "/opt/mpv-dev/bin/mpv"
            args = ["--drm-mode={mode}"]
            "#,
        )
        .unwrap();
        assert_eq!(config.display.mode, DisplayMode::Cage);
        assert_eq!(config.display.cage.scale, 1);
        assert_eq!(config.server.listen.port(), 8787);
        assert_eq!(
            config.library.sources[0].kind,
            rpimc_library::SourceKind::Movies
        );
        let hdr = config.player.hdr.unwrap();
        assert_eq!((hdr.connector.as_str(), hdr.max_bpc), ("HDMI-A-1", 12));
    }

    #[test]
    fn secrets_never_print() {
        let s: Secrets = toml::from_str("tmdb = \"abc123\"").unwrap();
        assert!(!format!("{s:?}").contains("abc123"));
    }

    #[test]
    fn the_shipped_sample_parses() {
        let text = include_str!("../../../packaging/pi/config.toml");
        let config: Config = toml::from_str(text).unwrap();
        assert_eq!(config.scrape.anime_titles(), TitleLanguage::English);
        let romaji: Config = toml::from_str("[scrape]\nlanguage = \"de-DE\"").unwrap();
        assert_eq!(romaji.scrape.anime_titles(), TitleLanguage::Romaji);
        let native: Config = toml::from_str("[scrape]\nanime_titles = \"native\"").unwrap();
        assert_eq!(native.scrape.anime_titles(), TitleLanguage::Native);
    }

    #[test]
    fn unknown_keys_are_errors() {
        assert!(toml::from_str::<Config>("[display]\nmoed = \"cage\"").is_err());
    }
}
