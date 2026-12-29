//! The media library: sources, scanning, probing, play state.
//!
//! Every method blocks (SQLite, filesystem): async callers use
//! `spawn_blocking`. Probing is the exception, being an ffprobe subprocess.

mod anime;
mod art;
mod db;
pub mod episodes;
mod loose;
mod meta;
pub mod names;
pub mod probe;
mod scan;
mod series;
mod series_meta;
mod series_scan;
pub mod vfs;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result, bail};
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

pub use anime::{AnimeMapRow, EpisodeNumber};
pub use meta::{
    ArtKind, CastEntry, Job, MatchQuery, MissingArt, MovieDetail, MovieMetadata, Origin,
    RatingEntry,
};
pub use probe::Probe;
pub use scan::ScanStats;
pub use series::{EpisodeEntry, Item, SeasonEntry, SeriesCard, SeriesDetail};
pub use series_meta::{EpisodeMetadata, SeriesMetadata, SeriesQuery};
pub use vfs::VfsEntry;

use crate::db::Db;
use crate::vfs::{LocalFs, Vfs};

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq, TS)]
#[serde(rename_all = "lowercase")]
#[ts(export)]
pub enum SourceKind {
    Movies,
    Shows,
    Anime,
}

impl SourceKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Movies => "movies",
            Self::Shows => "shows",
            Self::Anime => "anime",
        }
    }
}

/// A `[[library.sources]]` entry in config.toml.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SourceConfig {
    pub name: String,
    pub path: PathBuf,
    pub kind: SourceKind,
}

#[derive(Clone, Debug, Serialize, TS)]
#[ts(export)]
pub struct Source {
    #[ts(type = "number")]
    pub id: i64,
    pub name: String,
    pub path: String,
    pub kind: SourceKind,
    /// "config" (config.toml) or "zeroconf" (a share found on the network,
    /// mounted by rpimc: scanned only while actually mounted).
    pub origin: String,
}

/// One card in the Movies grid.
#[derive(Clone, Debug, Serialize, TS)]
#[ts(export)]
pub struct MovieCard {
    #[ts(type = "number")]
    pub id: i64,
    pub title: String,
    pub sort_title: String,
    pub year: Option<u16>,
    #[ts(type = "number")]
    pub added_at: i64,
    pub has_poster: bool,
    /// "pending", "matched", "unmatched" or "manual".
    pub match_state: String,
    /// Best available version.
    pub height: Option<u32>,
    pub hdr: Option<String>,
    pub duration_s: Option<f64>,
    pub position_s: f64,
    pub watched: bool,
}

/// A playable file of a movie.
#[derive(Clone, Debug, Serialize, TS)]
#[ts(export)]
pub struct MovieFile {
    #[ts(type = "number")]
    pub id: i64,
    pub path: String,
    pub edition: Option<String>,
    pub part: u32,
    pub probe: Option<Probe>,
}

#[derive(Clone, Debug, Default, Serialize, TS)]
#[ts(export)]
pub struct PlayState {
    pub position_s: f64,
    pub duration_s: Option<f64>,
    pub watched: bool,
    pub play_count: u32,
}

pub struct Library {
    db: Db,
    /// Where sources (and local artwork) are read from.
    vfs: Arc<dyn Vfs>,
    /// Scaled copies; safe to delete.
    art_cache: PathBuf,
    /// Downloaded originals; kept with the database.
    art_store: PathBuf,
}

impl Library {
    /// Opens the database; downloaded artwork is kept in `art/` beside it.
    pub fn open(db_path: &Path, art_cache: PathBuf) -> Result<Self> {
        Ok(Self {
            db: Db::open(db_path)?,
            vfs: Arc::new(LocalFs),
            art_cache,
            art_store: db_path.parent().unwrap_or(Path::new(".")).join("art"),
        })
    }

    pub fn open_in_memory(art_cache: PathBuf) -> Result<Self> {
        Ok(Self {
            db: Db::open_in_memory()?,
            vfs: Arc::new(LocalFs),
            art_store: art_cache.join("store"),
            art_cache,
        })
    }

    /// Reads sources through `vfs` instead of the local filesystem
    /// (mpimc: SMB and NFS from a phone). Downloaded artwork and the cache
    /// stay local, so `vfs` must read local paths too.
    pub fn with_vfs(mut self, vfs: Arc<dyn Vfs>) -> Self {
        self.vfs = vfs;
        self
    }

    /// Where sources are read from (the local filesystem, unless
    /// [`Library::with_vfs`] replaced it).
    pub fn vfs(&self) -> &Arc<dyn Vfs> {
        &self.vfs
    }

    /// Makes the source table match the config: adds new paths and updates
    /// names and kinds. Sources dropped from the config keep their rows
    /// (and play state) until removed explicitly.
    pub fn sync_sources(&self, sources: &[SourceConfig]) -> Result<Vec<Source>> {
        let mut conn = self.db.lock();
        let tx = conn.transaction()?;
        // Configured sources gone from the config stop being scanned; their
        // films and play state stay until removed explicitly.
        tx.execute("UPDATE source SET enabled = 0 WHERE origin = 'config'", [])?;
        for s in sources {
            tx.execute(
                "INSERT INTO source (path, kind, name, origin, enabled) VALUES (?1, ?2, ?3, 'config', 1)
                 ON CONFLICT(path) DO UPDATE SET kind = excluded.kind, name = excluded.name,
                     origin = 'config', enabled = 1",
                params![s.path.to_string_lossy(), s.kind.as_str(), s.name],
            )?;
        }
        tx.commit()?;
        drop(conn);
        Ok(self
            .sources()?
            .into_iter()
            .filter(|s| sources.iter().any(|c| c.path.to_string_lossy() == s.path))
            .collect())
    }

    /// Records a share found and mounted by zeroconf discovery as a source.
    /// A path the config already names stays a config source.
    pub fn add_discovered_source(
        &self,
        name: &str,
        path: &Path,
        kind: SourceKind,
    ) -> Result<Source> {
        let path = path.to_string_lossy();
        self.db.lock().execute(
            "INSERT INTO source (path, kind, name, origin, enabled) VALUES (?1, ?2, ?3, 'zeroconf', 1)
             ON CONFLICT(path) DO UPDATE SET enabled = 1,
                 kind = CASE origin WHEN 'zeroconf' THEN excluded.kind ELSE kind END,
                 name = CASE origin WHEN 'zeroconf' THEN excluded.name ELSE name END",
            params![path, kind.as_str(), name],
        )?;
        self.sources()?
            .into_iter()
            .find(|s| s.path == path)
            .context("source vanished after insert")
    }

    /// Enabled sources: those in the config and those discovery found.
    pub fn sources(&self) -> Result<Vec<Source>> {
        let conn = self.db.lock();
        let mut stmt = conn.prepare(
            "SELECT id, name, path, kind, origin FROM source WHERE enabled = 1 ORDER BY name",
        )?;
        let rows = stmt.query_map([], |r| {
            let kind: String = r.get(3)?;
            Ok(Source {
                id: r.get(0)?,
                name: r.get(1)?,
                path: r.get(2)?,
                kind: match kind.as_str() {
                    "shows" => SourceKind::Shows,
                    "anime" => SourceKind::Anime,
                    _ => SourceKind::Movies,
                },
                origin: r.get(4)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Scans one source. `progress` gets the running count of entries walked.
    pub fn scan(&self, source: &Source, progress: impl FnMut(u32)) -> Result<ScanStats> {
        // An unmounted share leaves an empty folder: scanning it would mark
        // every film missing. Discovered shares must be mount points.
        if source.origin == "zeroconf" && !is_mount_point(Path::new(&source.path)) {
            bail!("{} is not mounted", source.path);
        }
        let root = Path::new(&source.path);
        // Walk before taking the database: over a network this is the slow part.
        let mut progress = progress;
        let listing = vfs::Listing::new(self.vfs.walk(root, &mut progress)?);
        let mut conn = self.db.lock();
        let tx = conn.transaction()?;
        let rules: i64 = tx.query_row(
            "SELECT name_rules FROM source WHERE id = ?1",
            [source.id],
            |r| r.get(0),
        )?;
        let reparse = rules < names::NAME_RULES;
        if reparse {
            // Folds depend on where files land: they are rebuilt when the
            // series are matched again after this scan.
            tx.execute(
                "DELETE FROM episode_alias WHERE series_id IN (SELECT id FROM series WHERE source_id = ?1)",
                [source.id],
            )?;
        }
        let mut stats = match source.kind {
            SourceKind::Movies => scan::scan_movies(&tx, source.id, root, &listing, reparse)?,
            kind => series_scan::scan_series(&tx, source.id, kind, root, &listing, reparse)?,
        };
        if reparse && source.kind != SourceKind::Movies {
            // Files may have moved between episodes: match and map again.
            tx.execute(
                "UPDATE series_job SET state = 'pending', attempts = 0, next_attempt = 0
                 WHERE series_id IN (SELECT id FROM series WHERE source_id = ?1)",
                [source.id],
            )?;
        }
        tx.execute(
            "UPDATE source SET name_rules = ?2 WHERE id = ?1",
            params![source.id, names::NAME_RULES],
        )?;
        tx.commit()?;
        stats.source = source.name.clone();
        Ok(stats)
    }

    /// Movies with at least one file present, best version first per card.
    pub fn movies(&self) -> Result<Vec<MovieCard>> {
        self.cards("1", &[])
    }

    pub fn movie_card(&self, movie_id: i64) -> Result<Option<MovieCard>> {
        Ok(self.cards("m.id = ?1", &[&movie_id])?.pop())
    }

    fn cards(&self, filter: &str, args: &[&dyn rusqlite::ToSql]) -> Result<Vec<MovieCard>> {
        let conn = self.db.lock();
        let mut stmt = conn.prepare(&format!(
            "SELECT m.id, m.title, m.sort_title, m.year, m.added_at,
                    COALESCE(m.poster, m.provider_poster) IS NOT NULL, m.match_state,
                    (SELECT f.height FROM file f WHERE f.movie_id = m.id AND f.missing = 0
                       ORDER BY f.height DESC NULLS LAST LIMIT 1),
                    (SELECT f.hdr FROM file f WHERE f.movie_id = m.id AND f.missing = 0
                       ORDER BY f.height DESC NULLS LAST, f.hdr IS NULL LIMIT 1),
                    -- A single file's length, else the sum of a stack's parts.
                    COALESCE(
                      (SELECT MAX(f.duration_s) FROM file f WHERE f.movie_id = m.id AND f.missing = 0 AND f.part = 0),
                      (SELECT SUM(f.duration_s) FROM file f WHERE f.movie_id = m.id AND f.missing = 0 AND f.part > 0)),
                    COALESCE(p.position_s, 0), COALESCE(p.watched, 0)
             FROM movie m LEFT JOIN playstate p ON p.movie_id = m.id
             WHERE EXISTS (SELECT 1 FROM file f WHERE f.movie_id = m.id AND f.missing = 0) AND {filter}
             ORDER BY m.sort_title, m.year"
        ))?;
        let rows = stmt.query_map(args, |r| {
            Ok(MovieCard {
                id: r.get(0)?,
                title: r.get(1)?,
                sort_title: r.get(2)?,
                year: r.get(3)?,
                added_at: r.get(4)?,
                has_poster: r.get(5)?,
                match_state: r.get(6)?,
                height: r.get(7)?,
                hdr: r.get(8)?,
                duration_s: r.get(9)?,
                position_s: r.get(10)?,
                watched: r.get(11)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// The files of a movie, best version first (highest resolution, then
    /// HDR), parts in order.
    pub fn movie_files(&self, movie_id: i64) -> Result<Vec<MovieFile>> {
        let conn = self.db.lock();
        let mut stmt = conn.prepare(
            "SELECT id, path, edition, part, probe FROM file
             WHERE movie_id = ?1 AND missing = 0
             ORDER BY height DESC NULLS LAST, hdr IS NULL, edition IS NOT NULL, part",
        )?;
        let rows = stmt.query_map([movie_id], |r| {
            let probe: Option<String> = r.get(4)?;
            Ok(MovieFile {
                id: r.get(0)?,
                path: r.get(1)?,
                edition: r.get(2)?,
                part: r.get(3)?,
                probe: probe.and_then(|p| serde_json::from_str(&p).ok()),
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn movie_title(&self, movie_id: i64) -> Result<String> {
        let conn = self.db.lock();
        conn.query_row("SELECT title FROM movie WHERE id = ?1", [movie_id], |r| {
            r.get(0)
        })
        .context("no such movie")
    }

    /// Present files nobody has probed yet.
    pub fn unprobed(&self, limit: u32) -> Result<Vec<(i64, PathBuf)>> {
        let conn = self.db.lock();
        let mut stmt =
            conn.prepare("SELECT id, path FROM file WHERE probe IS NULL AND missing = 0 LIMIT ?1")?;
        let rows = stmt.query_map([limit], |r| {
            Ok((r.get(0)?, PathBuf::from(r.get::<_, String>(1)?)))
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn set_probe(&self, file_id: i64, probe: &Probe) -> Result<()> {
        let v = probe.video.as_ref();
        self.db.lock().execute(
            "UPDATE file SET probe = ?2, width = ?3, height = ?4, fps = ?5, hdr = ?6, duration_s = ?7 WHERE id = ?1",
            params![
                file_id,
                serde_json::to_string(probe)?,
                v.map(|v| v.width),
                v.map(|v| v.height),
                v.map(|v| v.fps()),
                v.and_then(|v| v.hdr.clone()),
                probe.duration_s,
            ],
        )?;
        Ok(())
    }

    /// Marks a file unprobeable so it is not retried every pass.
    pub fn set_probe_failed(&self, file_id: i64) -> Result<()> {
        self.db
            .lock()
            .execute("UPDATE file SET probe = '{}' WHERE id = ?1", [file_id])?;
        Ok(())
    }

    pub fn playstate(&self, movie_id: i64) -> Result<PlayState> {
        let conn = self.db.lock();
        Ok(conn
            .query_row(
                "SELECT position_s, duration_s, watched, play_count FROM playstate WHERE movie_id = ?1",
                [movie_id],
                |r| {
                    Ok(PlayState {
                        position_s: r.get(0)?,
                        duration_s: r.get(1)?,
                        watched: r.get(2)?,
                        play_count: r.get(3)?,
                    })
                },
            )
            .optional()?
            .unwrap_or_default())
    }

    /// Saves a resume point during or after playback.
    pub fn save_progress(
        &self,
        movie_id: i64,
        position_s: f64,
        duration_s: Option<f64>,
    ) -> Result<()> {
        self.db.lock().execute(
            "INSERT INTO playstate (movie_id, position_s, duration_s, last_played) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(movie_id) DO UPDATE SET position_s = excluded.position_s,
                 duration_s = COALESCE(excluded.duration_s, duration_s), last_played = excluded.last_played",
            params![movie_id, position_s, duration_s, scan::now()],
        )?;
        Ok(())
    }

    /// Watched clears the resume point and counts a play; unwatched only
    /// clears the flag.
    pub fn set_watched(&self, movie_id: i64, watched: bool) -> Result<()> {
        let conn = self.db.lock();
        if watched {
            conn.execute(
                "INSERT INTO playstate (movie_id, position_s, watched, play_count, last_played) VALUES (?1, 0, 1, 1, ?2)
                 ON CONFLICT(movie_id) DO UPDATE SET position_s = 0, watched = 1,
                     play_count = play_count + 1, last_played = excluded.last_played",
                params![movie_id, scan::now()],
            )?;
        } else {
            conn.execute(
                "UPDATE playstate SET watched = 0 WHERE movie_id = ?1",
                [movie_id],
            )?;
        }
        Ok(())
    }

    /// The movie's poster scaled to card size, cached on disk. A local
    /// poster beside the files wins over a downloaded one.
    pub fn card_poster(&self, movie_id: i64) -> Result<Option<PathBuf>> {
        self.derived(movie_id, "COALESCE(poster, provider_poster)", art::card)
    }

    /// The backdrop at hero size (1920×1080), local fanart first.
    pub fn hero(&self, movie_id: i64) -> Result<Option<PathBuf>> {
        self.derived(movie_id, "COALESCE(fanart, provider_backdrop)", art::hero)
    }

    /// The clear logo, scaled down and kept transparent.
    pub fn logo(&self, movie_id: i64) -> Result<Option<PathBuf>> {
        self.derived(movie_id, "logo", art::logo)
    }

    fn derived(
        &self,
        movie_id: i64,
        column: &str,
        make: fn(&dyn Vfs, &Path, &Path) -> Result<PathBuf>,
    ) -> Result<Option<PathBuf>> {
        let src: Option<String> = self
            .db
            .lock()
            .query_row(
                &format!("SELECT {column} FROM movie WHERE id = ?1"),
                [movie_id],
                |r| r.get(0),
            )
            .optional()?
            .flatten();
        match src {
            Some(src) => make(&*self.vfs, Path::new(&src), &self.art_cache).map(Some),
            None => Ok(None),
        }
    }

    /// Deletes cached derivatives and downloaded originals no film uses.
    /// Returns (files removed, bytes left in the cache and store).
    pub fn sweep_art(&self) -> Result<(usize, u64)> {
        let sources: Vec<String> = {
            let conn = self.db.lock();
            let mut stmt = conn.prepare(
                "SELECT poster FROM movie UNION SELECT fanart FROM movie UNION SELECT provider_poster FROM movie
                 UNION SELECT provider_backdrop FROM movie UNION SELECT logo FROM movie
                 UNION SELECT poster FROM series UNION SELECT fanart FROM series
                 UNION SELECT provider_poster FROM series UNION SELECT provider_backdrop FROM series
                 UNION SELECT logo FROM series UNION SELECT still FROM episode",
            )?;
            stmt.query_map([], |r| r.get::<_, Option<String>>(0))?
                .filter_map(|r| r.ok().flatten())
                .collect()
        };
        let mut keep: std::collections::HashSet<PathBuf> =
            sources.iter().map(PathBuf::from).collect();
        for src in &sources {
            for name in art::derived_names(&*self.vfs, Path::new(src)) {
                keep.insert(self.art_cache.join(name));
            }
        }
        let mut removed = 0;
        let mut bytes = 0;
        for dir in [
            &self.art_cache,
            &self.art_store.join("tmdb"),
            &self.art_store.join("anilist"),
        ] {
            let Ok(entries) = std::fs::read_dir(dir) else {
                continue;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                if !path.is_file() {
                    continue;
                }
                if keep.contains(&path) {
                    bytes += entry.metadata().map(|m| m.len()).unwrap_or(0);
                } else if std::fs::remove_file(&path).is_ok() {
                    removed += 1;
                }
            }
        }
        Ok((removed, bytes))
    }
}

/// True when `path` is the root of a mounted filesystem (its device differs
/// from its parent's).
pub fn is_mount_point(path: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    let (Ok(own), Some(Ok(parent))) = (
        std::fs::metadata(path),
        path.parent().map(std::fs::metadata),
    ) else {
        return false;
    };
    own.dev() != parent.dev()
}

#[cfg(test)]
mod tests;
