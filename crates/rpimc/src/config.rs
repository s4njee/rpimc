use std::net::SocketAddr;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use rpimc_display::{CageConfig, DisplayMode};
use serde::Deserialize;

/// `~/.config/rpimc/config.toml`. Every key has a default, so the file is
/// optional on a desktop; the Pi's sets `display.mode = "cage"`.
#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub server: ServerConfig,
    pub display: DisplayConfig,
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
        toml::from_str(&text).with_context(|| format!("parsing {}", path.display()))
    }
}

fn default_path() -> Option<PathBuf> {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))?;
    Some(base.join("rpimc/config.toml"))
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
            output_mode = "3840x2160@60"
            "#,
        )
        .unwrap();
        assert_eq!(config.display.mode, DisplayMode::Cage);
        assert_eq!(config.display.cage.scale, 2);
        assert_eq!(config.server.listen.port(), 8787);
    }

    #[test]
    fn unknown_keys_are_errors() {
        assert!(toml::from_str::<Config>("[display]\nmoed = \"cage\"").is_err());
    }
}
