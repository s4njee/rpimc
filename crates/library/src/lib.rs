//! The media library: sources, scanning, probing, play state.
//!
//! Every method blocks (SQLite, filesystem): async callers use
//! `spawn_blocking`. Probing is the exception, being an ffprobe subprocess.

mod anime;
mod art;
mod db;
pub mod episodes;
mod games;
mod loose;
mod meta;
pub mod names;
pub mod network;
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
use sha2::{Digest, Sha256};
use ts_rs::TS;

pub use anime::{AnimeMapRow, EpisodeNumber};
pub use games::{GameCard, GameFile};
pub use meta::{
    ArtKind, CastEntry, Job, MatchQuery, MissingArt, MovieDetail, MovieMetadata, Origin,
    RatingEntry,
};
pub use probe::Probe;
pub use scan::ScanStats;
pub use series::{ContinuingEpisode, EpisodeEntry, Item, SeasonEntry, SeriesCard, SeriesDetail};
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
    Games,
}

impl SourceKind {
    fn is_series(self) -> bool {
        matches!(self, Self::Shows | Self::Anime)
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Movies => "movies",
            Self::Shows => "shows",
            Self::Anime => "anime",
            Self::Games => "games",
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
    pub managed: bool,
    pub health: String,
    #[serde(skip)]
    #[ts(skip)]
    pub network_mount: Option<PathBuf>,
}

pub struct PreparedScan {
    source: Source,
    listing: vfs::Listing,
    stable_series_ids: Option<std::collections::HashMap<String, String>>,
    /// Discs of a games source that a playlist stands for.
    listed_discs: std::collections::HashSet<PathBuf>,
}

fn source_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Source> {
    let kind: String = r.get(3)?;
    Ok(Source {
        id: r.get(0)?,
        name: r.get(1)?,
        path: r.get(2)?,
        kind: match kind.as_str() {
            "shows" => SourceKind::Shows,
            "anime" => SourceKind::Anime,
            "games" => SourceKind::Games,
            _ => SourceKind::Movies,
        },
        origin: r.get(4)?,
        managed: r.get(5)?,
        health: r.get(6)?,
        network_mount: r.get::<_, Option<String>>(7)?.map(PathBuf::from),
    })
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
    pub genres: Vec<String>,
    pub rating: Option<f64>,
    #[ts(type = "number | null")]
    pub last_played: Option<i64>,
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
    pub fn scrape_queue_report(path: &Path) -> Result<Vec<String>> {
        let conn = rusqlite::Connection::open_with_flags(
            path,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )?;
        let mut output = Vec::new();
        for (label, table) in [("movies", "scrape_job"), ("series", "series_job")] {
            let mut stmt = conn.prepare(&format!("SELECT provider, state, COUNT(*) FROM {table} GROUP BY provider, state ORDER BY provider, state"))?;
            let rows = stmt.query_map([], |row| {
                Ok(format!(
                    "{label} {} {} {}",
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, u32>(2)?
                ))
            })?;
            output.extend(rows.collect::<rusqlite::Result<Vec<_>>>()?);
        }
        Ok(output)
    }

    pub fn backup_database(path: &Path, destination: &Path) -> Result<()> {
        let conn = rusqlite::Connection::open_with_flags(
            path,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )?;
        conn.backup(
            rusqlite::MAIN_DB,
            destination,
            rusqlite::backup::NO_PROGRESS,
        )?;
        Ok(())
    }

    pub fn validate_backup(path: &Path) -> Result<()> {
        let conn = rusqlite::Connection::open_with_flags(
            path,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )?;
        let result: String = conn.pragma_query_value(None, "quick_check", |row| row.get(0))?;
        anyhow::ensure!(result == "ok", "database integrity check failed");
        let version: u32 = conn.pragma_query_value(None, "user_version", |r| r.get(0))?;
        anyhow::ensure!(
            version > 0 && version as usize <= db::schema_version(),
            "unsupported library schema {version}"
        );
        conn.prepare("SELECT id, path, kind FROM source")?;
        conn.prepare("SELECT id, movie_id, path FROM file")?;
        Ok(())
    }

    pub fn restore_database(destination: &Path, source: &Path) -> Result<()> {
        let mut conn = rusqlite::Connection::open(destination)?;
        conn.restore(
            rusqlite::MAIN_DB,
            source,
            None::<fn(rusqlite::backup::Progress)>,
        )?;
        Ok(())
    }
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
        tx.execute(
            "UPDATE source SET enabled = 0 WHERE origin = 'config' AND managed = 0",
            [],
        )?;
        for s in sources {
            tx.execute(
                "INSERT INTO source (path, kind, name, origin, enabled) VALUES (?1, ?2, ?3, 'config', 1)
                 ON CONFLICT(path) DO UPDATE SET kind = excluded.kind, name = excluded.name,
                     origin = 'config', enabled = 1, managed = 0",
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

    pub fn add_local_source(&self, source: &SourceConfig) -> Result<bool> {
        let changed = self.db.lock().execute(
            "INSERT INTO source (path, kind, name, managed) VALUES (?1, ?2, ?3, 1)
             ON CONFLICT(path) DO UPDATE SET kind = excluded.kind, name = excluded.name, managed = 1,
                 origin = 'config', enabled = 1, health = 'checking' WHERE source.enabled = 0",
            params![source.path.to_str().context("source path must be UTF-8")?, source.kind.as_str(), source.name],
        )?;
        Ok(changed != 0)
    }

    pub fn disable_local_source(&self, id: i64) -> Result<bool> {
        let changed = self.db.lock().execute(
            "UPDATE source SET enabled = 0 WHERE id = ?1 AND managed = 1 AND enabled = 1",
            [id],
        )?;
        Ok(changed != 0)
    }

    pub fn set_source_health(&self, id: i64, health: &str) -> Result<()> {
        self.db.lock().execute(
            "UPDATE source SET health = ?2 WHERE id = ?1",
            params![id, health],
        )?;
        Ok(())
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
            "INSERT INTO source (path, kind, name, origin, enabled, network_mount)
             VALUES (?1, ?2, ?3, 'zeroconf', 1, ?1)
             ON CONFLICT(path) DO UPDATE SET enabled = 1, network_mount = ?1,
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
            "SELECT id, name, path, kind, origin, managed, health, network_mount FROM source WHERE enabled = 1 ORDER BY name",
        )?;
        let rows = stmt.query_map([], source_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn remember_network_mount(&self, source_id: i64, mount: &Path) -> Result<()> {
        self.db.lock().execute(
            "UPDATE source SET network_mount = ?2 WHERE id = ?1 AND network_mount IS NOT ?2",
            params![source_id, mount.to_string_lossy()],
        )?;
        Ok(())
    }

    pub fn file_source(&self, file_id: i64) -> Result<Source> {
        Ok(self.db.lock().query_row(
            "SELECT s.id, s.name, s.path, s.kind, s.origin, s.managed, s.health, s.network_mount
             FROM file f JOIN source s ON s.id = f.source_id WHERE f.id = ?1",
            [file_id],
            source_row,
        )?)
    }

    /// Scans one source. `progress` gets the running count of entries walked.
    pub fn scan(&self, source: &Source, progress: impl FnMut(u32)) -> Result<ScanStats> {
        self.scan_while(source, progress, || true)
    }

    /// A cancelled walk must leave the previous listing and play state intact.
    pub fn scan_while(
        &self,
        source: &Source,
        progress: impl FnMut(u32),
        active: impl FnOnce() -> bool,
    ) -> Result<ScanStats> {
        // An unmounted share leaves an empty folder: scanning it would mark
        // every film missing. Discovered shares must be mount points.
        if source.origin == "zeroconf" && !is_mount_point(Path::new(&source.path)) {
            bail!("{} is not mounted", source.path);
        }
        let scan = self.prepare_scan(source, progress, false, || true)?;
        let mut active = Some(active);
        self.commit_scan(scan, || active.take().is_none_or(|active| active()))
    }

    /// Collect the filesystem snapshot without holding the database lock.
    /// The caller can discard it if the mount went away during the walk.
    pub fn prepare_scan(
        &self,
        source: &Source,
        mut progress: impl FnMut(u32),
        network: bool,
        active: impl Fn() -> bool,
    ) -> Result<PreparedScan> {
        let root = Path::new(&source.path);
        let listing =
            vfs::Listing::new(self.vfs.walk_while(root, &mut progress, network, &active)?);
        let stable_series_ids = source
            .kind
            .is_series()
            .then(|| listing.stable_series_ids(&*self.vfs, root, network, &active))
            .transpose()?;
        let listed_discs = if source.kind == SourceKind::Games {
            games::listed_discs(&*self.vfs, &listing, network, &active)?
        } else {
            Default::default()
        };
        Ok(PreparedScan {
            source: source.clone(),
            listing,
            stable_series_ids,
            listed_discs,
        })
    }

    /// Apply a complete snapshot. A replaced mount can invalidate it at
    /// either end of the transaction. The guard must never do remote I/O.
    pub fn commit_scan(
        &self,
        scan: PreparedScan,
        mut active: impl FnMut() -> bool,
    ) -> Result<ScanStats> {
        let PreparedScan {
            source,
            listing,
            stable_series_ids,
            listed_discs,
        } = scan;
        let root = Path::new(&source.path);
        let stable_id_stamp = stable_series_ids.as_ref().map(vfs::stable_id_stamp);
        let mut conn = self.db.lock();
        let tx = conn.transaction()?;
        if !active() {
            bail!("scan cancelled for {}", source.name);
        }
        let (rules, sidecars, stable_before): (i64, Option<String>, Option<String>) = tx.query_row(
            "SELECT name_rules, sidecar_stamp, stable_id_stamp FROM source WHERE id = ?1 AND enabled = 1 AND kind = ?2",
            params![source.id, source.kind.as_str()],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?;
        let sidecar_stamp = listing.sidecar_stamp();
        let reparse = rules < names::NAME_RULES
            || (stable_before != stable_id_stamp
                && (stable_before.is_some()
                    || stable_series_ids
                        .as_ref()
                        .is_some_and(|ids| !ids.is_empty())));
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
            SourceKind::Games => games::scan_games(&tx, source.id, root, &listing, &listed_discs)?,
            kind => series_scan::scan_series(
                &tx,
                source.id,
                kind,
                root,
                &listing,
                stable_series_ids.as_ref().expect("series source"),
                reparse,
            )?,
        };
        if sidecars.as_deref() != Some(&sidecar_stamp) {
            if source.kind == SourceKind::Movies {
                tx.execute(
                    "INSERT INTO scrape_job (movie_id, provider)
                     SELECT DISTINCT movie_id, 'local' FROM file WHERE source_id = ?1 AND missing = 0 AND movie_id IS NOT NULL
                     ON CONFLICT(movie_id, provider) DO UPDATE SET state = 'pending', attempts = 0, next_attempt = 0, last_error = NULL",
                    [source.id],
                )?;
            } else if source.kind.is_series() {
                tx.execute(
                    "INSERT INTO series_job (series_id, provider)
                     SELECT DISTINCT e.series_id, 'local' FROM file f JOIN episode e ON f.episode_id = e.id WHERE f.source_id = ?1 AND f.missing = 0
                     ON CONFLICT(series_id, provider) DO UPDATE SET state = 'pending', attempts = 0, next_attempt = 0, last_error = NULL",
                    [source.id],
                )?;
            }
        }
        if reparse && source.kind.is_series() {
            // Files may have moved between episodes: match and map again.
            tx.execute(
                "UPDATE series_job SET state = 'pending', attempts = 0, next_attempt = 0
                 WHERE series_id IN (SELECT id FROM series WHERE source_id = ?1)",
                [source.id],
            )?;
        }
        tx.execute(
            "UPDATE source SET name_rules = ?2, sidecar_stamp = ?3, stable_id_stamp = ?4 WHERE id = ?1",
            params![source.id, names::NAME_RULES, sidecar_stamp, stable_id_stamp],
        )?;
        if !active() {
            bail!("scan cancelled for {}", source.name);
        }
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
                    COALESCE(p.position_s, 0), COALESCE(p.watched, 0), m.genres,
                    (SELECT r.value FROM rating r WHERE r.movie_id = m.id AND r.source = 'tmdb'),
                    p.last_played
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
                genres: meta::list_of(r.get(12)?),
                rating: r.get(13)?,
                last_played: r.get(14)?,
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

    pub fn unprobed_from_source(&self, id: i64, limit: u32) -> Result<Vec<(i64, PathBuf)>> {
        let conn = self.db.lock();
        let mut stmt = conn.prepare(
            "SELECT f.id, f.path FROM file f JOIN source s ON s.id = f.source_id
             WHERE s.id = ?1 AND s.enabled = 1 AND s.health = 'ok'
               AND f.probe IS NULL AND f.missing = 0 LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![id, limit], |r| {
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
        self.derived(movie_id, "COALESCE(local_logo, logo)", art::logo)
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

    /// Publishes a scaled file at a URL keyed by the bytes it will serve.
    /// A hard link avoids keeping a second copy for the immutable URL.
    pub fn publish_art(&self, path: &Path) -> Result<String> {
        let contents = std::fs::read(path)?;
        let ext = path
            .extension()
            .and_then(|ext| ext.to_str())
            .unwrap_or("jpg");
        let name = format!("{:x}.{ext}", Sha256::digest(contents));
        let dir = self.art_cache.join("content");
        std::fs::create_dir_all(&dir)?;
        match std::fs::hard_link(path, dir.join(&name)) {
            Ok(()) => Ok(name),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Ok(name),
            Err(e) => Err(e.into()),
        }
    }

    pub fn immutable_art(&self, name: &str) -> Option<PathBuf> {
        let (hash, ext) = name.split_once('.')?;
        (hash.len() == 64
            && hash.bytes().all(|b| b.is_ascii_hexdigit())
            && matches!(ext, "png" | "jpg"))
        .then(|| self.art_cache.join("content").join(name))
    }

    pub fn art_size(&self) -> Result<u64> {
        let mut bytes = 0;
        for dir in [
            &self.art_cache,
            &self.art_store.join("tmdb"),
            &self.art_store.join("anilist"),
        ] {
            let entries = match std::fs::read_dir(dir) {
                Ok(entries) => entries,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                Err(error) => return Err(error.into()),
            };
            for entry in entries.flatten() {
                let metadata = entry.metadata()?;
                if metadata.is_file() {
                    bytes += metadata.len();
                }
            }
        }
        Ok(bytes)
    }

    /// Deletes cached derivatives and downloaded originals no film uses.
    /// Returns (files removed, bytes left in the cache and store).
    pub fn sweep_art(&self) -> Result<(usize, u64)> {
        self.sweep_art_with_grace(std::time::Duration::ZERO)
    }

    pub fn sweep_art_with_grace(&self, grace: std::time::Duration) -> Result<(usize, u64)> {
        use std::os::unix::fs::MetadataExt;
        let old_enough = |metadata: &std::fs::Metadata| {
            grace.is_zero()
                || metadata
                    .modified()
                    .and_then(|t| t.elapsed().map_err(std::io::Error::other))
                    .is_ok_and(|age| age >= grace)
        };
        let sources: Vec<String> = {
            let conn = self.db.lock();
            let mut stmt = conn.prepare(
                "SELECT poster FROM movie UNION SELECT fanart FROM movie UNION SELECT provider_poster FROM movie
                 UNION SELECT provider_backdrop FROM movie UNION SELECT logo FROM movie UNION SELECT local_logo FROM movie
                 UNION SELECT poster FROM series UNION SELECT fanart FROM series
                 UNION SELECT provider_poster FROM series UNION SELECT provider_backdrop FROM series
                 UNION SELECT logo FROM series UNION SELECT local_logo FROM series UNION SELECT still FROM episode",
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
                let Ok(metadata) = entry.metadata() else {
                    continue;
                };
                if !metadata.is_file() {
                    continue;
                }
                if !keep.contains(&path)
                    && old_enough(&metadata)
                    && std::fs::remove_file(&path).is_ok()
                {
                    removed += 1;
                } else {
                    bytes += metadata.len();
                }
            }
        }
        if let Ok(entries) = std::fs::read_dir(self.art_cache.join("content")) {
            for entry in entries.flatten() {
                let Ok(metadata) = entry.metadata() else {
                    continue;
                };
                if !metadata.is_file() || metadata.nlink() > 1 {
                    continue;
                }
                if old_enough(&metadata) && std::fs::remove_file(entry.path()).is_ok() {
                    removed += 1;
                } else {
                    bytes += metadata.len();
                }
            }
        }
        Ok((removed, bytes))
    }
}

/// True when `path` is the root of a mounted filesystem (its device differs
/// from its parent's).
pub fn is_mount_point(path: &Path) -> bool {
    #[cfg(target_os = "linux")]
    return network::MountTable::read().is_mount_point(path);

    #[cfg(not(target_os = "linux"))]
    return is_mount_point_by_device(path);
}

#[cfg(not(target_os = "linux"))]
fn is_mount_point_by_device(path: &Path) -> bool {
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
