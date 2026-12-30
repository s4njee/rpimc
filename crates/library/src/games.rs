//! Games: ROMs and disc images found in a games source, sorted by console.
//!
//! A folder named after a console settles which one its files are for, by the
//! names front ends use ("snes", "Nintendo - Game Boy"). Elsewhere a file
//! extension only one console uses does. Archives and disc images that
//! neither settles are listed under "other": retroZ looks inside them when
//! they start. Consoles rpimc's retroZ package has no emulator for are left out.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};
use rusqlite::{OptionalExtension, Transaction, params};
use serde::Serialize;
use ts_rs::TS;

use crate::Library;
use crate::names::sort_title;
use crate::scan::{ScanStats, now};
use crate::vfs::{Listing, Vfs, VfsEntry};

struct Console {
    /// retroZ's key for it.
    key: &'static str,
    name: &'static str,
    extensions: &'static [&'static str],
    /// Other folder names, lower case; the key and the name count too.
    folders: &'static [&'static str],
}

const fn console(
    key: &'static str,
    name: &'static str,
    extensions: &'static [&'static str],
    folders: &'static [&'static str],
) -> Console {
    Console {
        key,
        name,
        extensions,
        folders,
    }
}

/// Consoles with an emulator in retroZ's ARM64 package, as its
/// `src/systems/Systems.cpp` and `src/library/Scan.cpp` have them.
#[rustfmt::skip]
const CONSOLES: &[Console] = &[
    console("nes", "NES", &["nes", "fds", "unf", "unif"],
        &["famicom", "nintendo entertainment system", "family computer", "family computer disk system", "fds"]),
    console("snes", "Super Nintendo", &["sfc", "smc", "swc", "fig", "bs", "st"],
        &["sfc", "super famicom", "super nintendo entertainment system"]),
    console("n64", "Nintendo 64", &["z64", "n64", "v64"], &[]),
    console("gb", "Game Boy", &["gb"], &[]),
    console("gbc", "Game Boy Color", &["gbc", "cgb"], &[]),
    console("gba", "Game Boy Advance", &["gba"], &[]),
    console("nds", "Nintendo DS", &["nds", "dsi", "ids"], &["ds"]),
    console("virtualboy", "Virtual Boy", &["vb", "vboy"], &[]),
    console("genesis", "Genesis / Mega Drive", &["md", "gen", "smd", "bin"],
        &["genesis", "md", "megadrive", "mega drive", "sega genesis", "sega mega drive", "mega drive - genesis"]),
    console("sms", "Master System", &["sms", "bin"],
        &["mastersystem", "sega master system", "master system - mark iii"]),
    console("gg", "Game Gear", &["gg", "bin"], &["gamegear", "sega game gear"]),
    console("segacd", "Sega CD", &["cue", "chd", "iso", "bin", "m3u"],
        &["megacd", "mega cd", "mega-cd", "mega cd & sega cd"]),
    console("32x", "Sega 32X", &["32x", "bin"], &["sega32x"]),
    console("saturn", "Sega Saturn", &["cue", "chd", "toc", "ccd", "m3u"], &[]),
    console("dreamcast", "Sega Dreamcast", &["gdi", "cdi", "chd", "cue", "m3u"], &["dc"]),
    console("psx", "PlayStation", &["cue", "chd", "pbp", "m3u", "iso", "bin"],
        &["ps1", "psone", "playstation 1", "sony playstation"]),
    console("pce", "PC Engine / TurboGrafx-16", &["pce", "sgx"],
        &["pc engine", "pcengine", "turbografx-16", "tg16", "supergrafx", "sgx"]),
    console("pcecd", "PC Engine CD", &["cue", "chd", "iso"],
        &["pcenginecd", "turbografx-cd", "tgcd"]),
    console("ngp", "Neo Geo Pocket", &["ngp", "ngc"], &["neo geo pocket color", "ngpc"]),
    console("wonderswan", "WonderSwan", &["ws", "wsc"], &["wonderswan color", "wsc"]),
    console("atari2600", "Atari 2600", &["a26"], &[]),
    console("atari7800", "Atari 7800", &["a78", "bin"], &[]),
    console("lynx", "Atari Lynx", &["lnx", "lyx"], &["atari lynx"]),
    console("arcade", "Arcade", &[], &["mame", "fbneo", "fba", "neogeo", "neo geo"]),
];

/// Folders of consoles without an emulator here: their images must not turn
/// up under "other".
const UNSUPPORTED: &[&str] = &[
    "gamecube",
    "gc",
    "ngc",
    "nintendo gamecube",
    "wii",
    "nintendo wii",
    "wiiu",
    "wii u",
    "nintendo wii u",
    "ps2",
    "playstation 2",
    "sony playstation 2",
    "ps3",
    "playstation 3",
    "sony playstation 3",
    "psp",
    "playstation portable",
    "sony psp",
    "3ds",
    "nintendo 3ds",
    "switch",
    "nintendo switch",
    "xbox",
    "xbox360",
];

/// Pictures, videos and BIOS files that front ends keep beside games.
const NOT_GAMES: &[&str] = &[
    "media",
    "downloaded_media",
    "images",
    "videos",
    "manuals",
    "bios",
    "saves",
    "states",
];

/// BIOS sets that sit among arcade games.
const ARCADE_BIOS: &[&str] = &[
    "neogeo", "neocdz", "pgm", "qsound", "decocass", "cchip", "skns", "nmk004", "isgsm", "ym2608",
    "midssio", "bubsys",
];

const OTHER: &str = "other";
const ARCHIVES: &[&str] = &["zip", "7z"];
/// Disc images that could be for any of several consoles.
const DISCS: &[&str] = &[
    "cue", "chd", "iso", "m3u", "pbp", "gdi", "cdi", "ccd", "toc",
];
/// retroZ unpacks archives in memory and refuses bigger ones.
const BIGGEST_ARCHIVE: u64 = 512 * 1024 * 1024;
/// A .md this small is a text file, unless a Genesis folder holds it.
const SMALLEST_MD: u64 = 64 * 1024;
const BIGGEST_PLAYLIST: u64 = 64 * 1024;

/// A console's name on screen.
pub fn console_name(key: &str) -> &'static str {
    CONSOLES
        .iter()
        .find(|c| c.key == key)
        .map_or("Other", |c| c.name)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Folder {
    Console(&'static Console),
    Unsupported,
    NotGames,
}

impl PartialEq for Console {
    fn eq(&self, other: &Self) -> bool {
        self.key == other.key
    }
}
impl Eq for Console {}
impl std::fmt::Debug for Console {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.key)
    }
}

fn folder(name: &str) -> Option<Folder> {
    let name = name.trim().to_lowercase();
    if name.starts_with('.') || NOT_GAMES.contains(&name.as_str()) {
        return Some(Folder::NotGames);
    }
    let known = |name: &str| {
        if UNSUPPORTED.contains(&name) {
            return Some(Folder::Unsupported);
        }
        CONSOLES
            .iter()
            .find(|c| c.key == name || c.name.to_lowercase() == name || c.folders.contains(&name))
            .map(Folder::Console)
    };
    // "Nintendo - Game Boy Advance", as No-Intro and Redump name them.
    known(&name).or_else(|| name.split_once(" - ").and_then(|(_, rest)| known(rest)))
}

fn extension(path: &Path) -> String {
    path.extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase()
}

/// Which console a file is for; None when it is no game.
fn place(root: &Path, file: &VfsEntry) -> Option<&'static str> {
    let rel = file.path.strip_prefix(root).unwrap_or(&file.path);
    let name = rel.file_name()?.to_str()?;
    if file.size == 0 || name.starts_with('.') || name.to_lowercase().starts_with("[bios]") {
        return None;
    }
    let mut console = root.file_name().and_then(|n| n.to_str()).and_then(folder);
    if console == Some(Folder::NotGames) {
        console = None;
    }
    for part in rel.parent()?.components() {
        match part.as_os_str().to_str().and_then(folder) {
            Some(Folder::NotGames) => return None,
            Some(found) => console = Some(found),
            None => {}
        }
    }
    let ext = extension(rel);
    let ext = ext.as_str();
    let archive = ARCHIVES.contains(&ext);
    if archive && file.size > BIGGEST_ARCHIVE {
        return None;
    }
    match console {
        Some(Folder::Unsupported) => return None,
        Some(Folder::Console(c)) if c.extensions.contains(&ext) => return Some(c.key),
        Some(Folder::Console(c)) if archive => {
            let bios = c.key == "arcade"
                && rel
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .is_some_and(|s| ARCADE_BIOS.contains(&s));
            return (!bios).then_some(c.key);
        }
        _ => {}
    }
    if ext == "md" && file.size < SMALLEST_MD {
        return None;
    }
    let mut plays = CONSOLES.iter().filter(|c| c.extensions.contains(&ext));
    match (plays.next(), plays.next()) {
        (Some(only), None) => Some(only.key),
        _ if archive || DISCS.contains(&ext) => Some(OTHER),
        _ => None,
    }
}

/// The discs a playlist stands for.
fn playlist(list: &Path, text: &str) -> Vec<PathBuf> {
    let dir = list.parent().unwrap_or(Path::new(""));
    text.lines()
        .map(|line| line.trim().trim_start_matches('\u{feff}'))
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        // Written on Windows, some use its separator.
        .map(|line| dir.join(line.replace('\\', "/")))
        .collect()
}

/// Reads the playlists in a walk: the discs they name are not games of their own.
pub(crate) fn listed_discs(
    vfs: &dyn Vfs,
    listing: &Listing,
    strict: bool,
    active: &dyn Fn() -> bool,
) -> Result<HashSet<PathBuf>> {
    let mut discs = HashSet::new();
    for file in &listing.files {
        if extension(&file.path) != "m3u" || file.size > BIGGEST_PLAYLIST {
            continue;
        }
        ensure!(active(), "scan cancelled");
        match vfs.read(&file.path) {
            Ok(bytes) => discs.extend(
                playlist(&file.path, &String::from_utf8_lossy(&bytes))
                    .into_iter()
                    // Playlists that name each other would all vanish.
                    .filter(|disc| extension(disc) != "m3u"),
            ),
            Err(error) if strict => return Err(error),
            Err(_) => {}
        }
    }
    Ok(discs)
}

/// "Legend of Zelda, The - Link's Awakening (USA, Europe) [!]" as a title
/// ("The Legend of Zelda - Link's Awakening") and what sets this copy apart
/// ("USA, Europe").
fn title(stem: &str) -> (String, Option<String>) {
    let spaced = if stem.contains(' ') {
        stem.to_owned()
    } else {
        stem.replace('_', " ")
    };
    let cut = [" (", " ["]
        .iter()
        .filter_map(|open| spaced.find(open))
        .filter(|&at| at > 0)
        .min()
        .unwrap_or(spaced.len());
    let mut name = spaced[..cut].trim().to_owned();
    for article in ["The", "A", "An"] {
        let moved = format!(", {article}");
        if let Some(at) = name.find(&moved) {
            let rest = &name[at + moved.len()..];
            if rest.is_empty() || rest.starts_with(" - ") {
                name = format!("{article} {}{rest}", &name[..at]);
                break;
            }
        }
    }
    let details: Vec<&str> = spaced[cut..]
        .split('(')
        .skip(1)
        .filter_map(|part| part.split(')').next())
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .collect();
    (name, (!details.is_empty()).then(|| details.join(" · ")))
}

pub(crate) fn scan_games(
    tx: &Transaction<'_>,
    source_id: i64,
    root: &Path,
    listing: &Listing,
    listed: &HashSet<PathBuf>,
) -> Result<ScanStats> {
    // What else a folder holds decides about tracks and archives.
    let mut cue_dirs = HashSet::new();
    let mut unpacked = HashSet::new();
    let mut found = Vec::new();
    for file in &listing.files {
        let ext = extension(&file.path);
        if matches!(ext.as_str(), "cue" | "gdi" | "ccd" | "toc") {
            cue_dirs.extend(file.path.parent());
        }
        // A name that is not UTF-8 could not be started later.
        if let Some(key) = place(root, file)
            && file.path.to_str().is_some()
        {
            if !ARCHIVES.contains(&ext.as_str()) {
                unpacked.insert(file.path.with_extension(""));
            }
            found.push((file, ext, key));
        }
    }
    found.retain(|(file, ext, _)| {
        let track = matches!(ext.as_str(), "bin" | "iso")
            && file.path.parent().is_some_and(|dir| cue_dirs.contains(dir));
        let twin =
            ARCHIVES.contains(&ext.as_str()) && unpacked.contains(&file.path.with_extension(""));
        !track && !twin && !listed.contains(&file.path)
    });

    let mut known: HashMap<String, (i64, i64, i64, String, bool)> = tx
        .prepare("SELECT path, id, size, mtime, console, missing FROM game WHERE source_id = ?1")?
        .query_map([source_id], |r| {
            Ok((
                r.get(0)?,
                (r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?),
            ))
        })?
        .collect::<rusqlite::Result<_>>()?;
    let mut stats = ScanStats {
        files: found.len() as u32,
        titles: found.len() as u32,
        ..Default::default()
    };
    let added_at = now();
    for (file, _, key) in &found {
        let path = file.path.to_string_lossy();
        let (size, mtime) = (file.size as i64, file.mtime);
        if let Some((id, old_size, old_mtime, old_key, missing)) = known.remove(path.as_ref()) {
            if (old_size, old_mtime, old_key.as_str(), missing) != (size, mtime, *key, false) {
                tx.execute(
                    "UPDATE game SET size = ?2, mtime = ?3, console = ?4, missing = 0 WHERE id = ?1",
                    params![id, size, mtime, key],
                )?;
                stats.changed += 1;
            }
            continue;
        }
        let stem = file.path.file_stem().unwrap_or_default().to_string_lossy();
        let (title, detail) = title(&stem);
        // A folder can move from one source to another above or below it.
        tx.execute(
            "INSERT INTO game (source_id, path, size, mtime, console, title, sort_title, detail, added_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
             ON CONFLICT(path) DO UPDATE SET source_id = excluded.source_id, size = excluded.size,
                 mtime = excluded.mtime, console = excluded.console, missing = 0",
            params![source_id, path, size, mtime, key, title, sort_title(&title), detail, added_at],
        )?;
        stats.new += 1;
    }
    for (id, .., missing) in known.values() {
        if !missing {
            tx.execute("UPDATE game SET missing = 1 WHERE id = ?1", [id])?;
            stats.missing += 1;
        }
    }
    Ok(stats)
}

#[derive(Clone, Debug, Serialize, TS)]
#[ts(export)]
pub struct GameCard {
    #[ts(type = "number")]
    pub id: i64,
    pub title: String,
    pub sort_title: String,
    /// What sets this copy apart: "USA", "Japan · Disc 2".
    pub detail: Option<String>,
    /// A console's key ("snes"), or "other".
    pub console: String,
    pub console_name: String,
    #[ts(type = "number")]
    pub added_at: i64,
    #[ts(type = "number | null")]
    pub last_played: Option<i64>,
}

/// What starting a game takes.
#[derive(Clone, Debug)]
pub struct GameFile {
    pub title: String,
    pub path: PathBuf,
}

impl Library {
    pub fn games(&self) -> Result<Vec<GameCard>> {
        let conn = self.db.lock();
        let mut stmt = conn.prepare(
            "SELECT g.id, g.title, g.sort_title, g.detail, g.console, g.added_at, g.last_played
             FROM game g JOIN source s ON s.id = g.source_id
             WHERE g.missing = 0 AND s.enabled = 1 ORDER BY g.sort_title, g.path",
        )?;
        let rows = stmt.query_map([], |r| {
            let console: String = r.get(4)?;
            Ok(GameCard {
                id: r.get(0)?,
                title: r.get(1)?,
                sort_title: r.get(2)?,
                detail: r.get(3)?,
                console_name: console_name(&console).into(),
                console,
                added_at: r.get(5)?,
                last_played: r.get(6)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn game_file(&self, id: i64) -> Result<Option<GameFile>> {
        Ok(self
            .db
            .lock()
            .query_row("SELECT title, path FROM game WHERE id = ?1", [id], |r| {
                Ok(GameFile {
                    title: r.get(0)?,
                    path: PathBuf::from(r.get::<_, String>(1)?),
                })
            })
            .optional()?)
    }

    pub fn set_game_played(&self, id: i64) -> Result<()> {
        let changed = self.db.lock().execute(
            "UPDATE game SET last_played = ?2, play_count = play_count + 1 WHERE id = ?1",
            params![id, now()],
        )?;
        (changed == 1).then_some(()).context("no such game")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn placed(path: &str, size: u64) -> Option<&'static str> {
        let file = VfsEntry {
            path: Path::new("/g/roms").join(path),
            size,
            mtime: 0,
        };
        place(Path::new("/g/roms"), &file)
    }

    #[test]
    fn folders_and_extensions_name_the_console() {
        for (path, key) in [
            ("snes/Game.zip", Some("snes")),
            ("Nintendo - Game Boy Advance/Game.zip", Some("gba")),
            ("Sega - Mega Drive - Genesis/Game.bin", Some("genesis")),
            ("loose.gba", Some("gba")),
            ("psx/RPG/Game.chd", Some("psx")),
            ("loose.chd", Some("other")),
            ("loose.zip", Some("other")),
            ("loose.bin", None),
            ("snes/Game.txt", None),
            ("snes/media/covers/Game.zip", None),
            ("ps2/Game.iso", None),
            ("arcade/sf2.zip", Some("arcade")),
            ("arcade/neogeo.zip", None),
            ("snes/.hidden.sfc", None),
        ] {
            assert_eq!(placed(path, 1 << 20), key, "{path}");
        }
        assert_eq!(placed("README.md", 2000), None);
        assert_eq!(placed("genesis/Tiny.md", 2000), Some("genesis"));
        assert_eq!(placed("snes/Empty.sfc", 0), None);
        assert_eq!(placed("loose.zip", BIGGEST_ARCHIVE + 1), None);
    }

    #[test]
    fn a_source_can_be_one_consoles_folder() {
        let file = VfsEntry {
            path: "/g/genesis/Game.bin".into(),
            size: 9,
            mtime: 0,
        };
        assert_eq!(place(Path::new("/g/genesis"), &file), Some("genesis"));
    }

    #[test]
    fn titles_lose_their_tags() {
        let t = |stem: &str| {
            let (name, detail) = title(stem);
            (name, detail.unwrap_or_default())
        };
        assert_eq!(
            t("Legend of Zelda, The - Link's Awakening (USA, Europe) (Rev 1) [!]"),
            (
                "The Legend of Zelda - Link's Awakening".into(),
                "USA, Europe · Rev 1".into()
            )
        );
        assert_eq!(t("super_game"), ("super game".into(), String::new()));
        assert_eq!(t("(1942)"), ("(1942)".into(), String::new()));
    }
}
