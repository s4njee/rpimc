//! Series and episode metadata from AniList and TMDB TV, the series scrape
//! queue, and episode stills fetched on demand.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use rusqlite::types::ToSql;
use rusqlite::{OptionalExtension, params};

use crate::meta::{ArtKind, Job, MissingArt, Origin};
use crate::names::sort_title;
use crate::scan::now;
use crate::{Library, SourceKind, art};

/// Series metadata from one source; `None` leaves a field alone.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SeriesMetadata {
    pub alternate_titles: Option<Vec<String>>,
    pub cast: Option<Vec<crate::CastEntry>>,
    pub tmdb_id: Option<u64>,
    pub anilist_id: Option<u64>,
    pub imdb_id: Option<String>,
    pub title: Option<String>,
    pub original_title: Option<String>,
    pub year: Option<u16>,
    pub overview: Option<String>,
    pub genres: Option<Vec<String>>,
    pub status: Option<String>,
    pub first_air_date: Option<String>,
    pub certification: Option<String>,
    /// AniList's TV, MOVIE, OVA…
    pub format: Option<String>,
    /// 0–10.
    pub score: Option<f64>,
    pub next_episode: Option<u32>,
    pub next_airing_at: Option<i64>,
}

/// One episode's metadata, found by season and episode number (or by air
/// date for date-based shows).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct EpisodeMetadata {
    pub season: u32,
    pub episode: u32,
    pub title: Option<String>,
    pub overview: Option<String>,
    pub air_date: Option<String>,
    pub still_url: Option<String>,
    pub runtime_min: Option<u32>,
}

/// What a series matcher needs to know.
#[derive(Clone, Debug)]
pub struct SeriesQuery {
    pub title: String,
    pub year: Option<u16>,
    pub kind: SourceKind,
    pub tmdb_id: Option<u64>,
    pub anilist_id: Option<u64>,
    pub match_state: String,
    /// Seasons with files, in order, specials (0) first.
    pub seasons: Vec<u32>,
    /// Episodes numbered absolutely (anime without seasons).
    pub absolute: bool,
    /// Episodes known only by air date (daily shows).
    pub dated: bool,
    /// Episodes with a file present.
    pub episodes: u32,
}

impl Library {
    pub fn series_query(&self, series_id: i64) -> Result<SeriesQuery> {
        let conn = self.db.lock();
        let (title, year, kind, tmdb_id, anilist_id, match_state): (String, Option<u16>, String, Option<i64>, Option<i64>, String) = conn
            .query_row(
                "SELECT title, year, kind, tmdb_id, anilist_id, match_state FROM series WHERE id = ?1",
                [series_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)),
            )
            .context("no such series")?;
        let mut stmt = conn.prepare(
            "SELECT DISTINCT e.season FROM episode e JOIN episode_media f ON f.episode_id = e.id
             WHERE e.series_id = ?1 AND f.missing = 0 AND e.season IS NOT NULL ORDER BY e.season",
        )?;
        let seasons = stmt
            .query_map([series_id], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        let episodes = conn.query_row(
            "SELECT COUNT(DISTINCT e.id) FROM episode e JOIN episode_media f ON f.episode_id = e.id
             WHERE e.series_id = ?1 AND f.missing = 0",
            [series_id],
            |r| r.get(0),
        )?;
        let dated = conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM episode WHERE series_id = ?1 AND episode IS NULL AND air_date IS NOT NULL)",
            [series_id],
            |r| r.get(0),
        )?;
        let absolute = conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM episode WHERE series_id = ?1 AND season IS NULL AND episode IS NOT NULL)",
            [series_id],
            |r| r.get(0),
        )?;
        Ok(SeriesQuery {
            title,
            year,
            kind: if kind == "anime" {
                SourceKind::Anime
            } else {
                SourceKind::Shows
            },
            tmdb_id: tmdb_id.map(|i| i as u64),
            anilist_id: anilist_id.map(|i| i as u64),
            match_state,
            seasons,
            absolute,
            dated,
            episodes,
        })
    }

    /// Writes series metadata; owner-locked fields (Local) win over a
    /// provider's, as for films.
    ///
    /// A provider id another series of the same kind already has merges this
    /// series into that one (two folders of one show); returns the id the
    /// series now has.
    pub fn apply_series_metadata(
        &self,
        series_id: i64,
        meta: &SeriesMetadata,
        origin: Origin,
    ) -> Result<i64> {
        let mut conn = self.db.lock();
        let tx = conn.transaction()?;
        // Only ids that will be applied can merge: a provider's never
        // overrides the owner's choice.
        let text: String = tx.query_row(
            "SELECT locked FROM series WHERE id = ?1",
            [series_id],
            |r| r.get(0),
        )?;
        let locked_before: BTreeSet<String> = serde_json::from_str(&text).unwrap_or_default();
        let applies = |field: &str| origin == Origin::Local || !locked_before.contains(field);
        let anilist = meta
            .anilist_id
            .filter(|_| applies("anilist_id"))
            .map(|i| i as i64);
        let tmdb = meta
            .tmdb_id
            .filter(|_| applies("tmdb_id"))
            .map(|i| i as i64);
        let other: Option<i64> = tx
            .query_row(
                "SELECT o.id FROM series o JOIN series s ON s.id = ?1
                 WHERE o.kind = s.kind AND o.id != s.id
                   AND ((?2 IS NOT NULL AND o.anilist_id = ?2) OR (?3 IS NOT NULL AND o.tmdb_id = ?3))
                 ORDER BY o.id LIMIT 1",
                params![series_id, anilist, tmdb],
                |r| r.get(0),
            )
            .optional()?;
        let series_id = match other {
            Some(into) => {
                merge_series(&tx, series_id, into)?;
                into
            }
            None => series_id,
        };
        let text: String = tx.query_row(
            "SELECT locked FROM series WHERE id = ?1",
            [series_id],
            |r| r.get(0),
        )?;
        let mut locked: BTreeSet<String> = serde_json::from_str(&text).unwrap_or_default();
        let mut set = |field: &str, value: &dyn ToSql| -> Result<()> {
            if origin == Origin::Provider && locked.contains(field) {
                return Ok(());
            }
            tx.execute(
                &format!("UPDATE series SET {field} = ?2 WHERE id = ?1"),
                params![series_id, value],
            )?;
            if origin == Origin::Local {
                locked.insert(field.to_owned());
            }
            Ok(())
        };
        for (field, value) in [
            ("title", &meta.title),
            ("original_title", &meta.original_title),
            ("overview", &meta.overview),
            ("status", &meta.status),
            ("first_air_date", &meta.first_air_date),
            ("certification", &meta.certification),
            ("format", &meta.format),
            ("imdb_id", &meta.imdb_id),
        ] {
            if let Some(v) = value.as_ref().filter(|v| !v.is_empty()) {
                set(field, v)?;
            }
        }
        if let Some(id) = meta.tmdb_id {
            set("tmdb_id", &(id as i64))?;
        }
        if let Some(id) = meta.anilist_id {
            set("anilist_id", &(id as i64))?;
        }
        if let Some(y) = meta.year {
            set("year", &y)?;
        }
        if let Some(g) = &meta.genres {
            set("genres", &serde_json::to_string(g)?)?;
        }
        if let Some(titles) = &meta.alternate_titles {
            set("alternate_titles", &serde_json::to_string(titles)?)?;
        }
        if let Some(cast) = &meta.cast {
            set("cast_json", &serde_json::to_string(cast)?)?;
        }
        if let Some(sc) = meta.score {
            set("score", &sc)?;
        }
        // Airing state is never locked: it changes week to week.
        tx.execute(
            "UPDATE series SET next_episode = ?2, next_airing_at = ?3 WHERE id = ?1",
            params![series_id, meta.next_episode, meta.next_airing_at],
        )?;
        let title: String =
            tx.query_row("SELECT title FROM series WHERE id = ?1", [series_id], |r| {
                r.get(0)
            })?;
        tx.execute(
            "UPDATE series SET sort_title = ?2, locked = ?3 WHERE id = ?1",
            params![
                series_id,
                sort_title(&title),
                serde_json::to_string(&locked)?
            ],
        )?;
        if origin == Origin::Provider {
            tx.execute(
                "UPDATE series SET match_state = CASE match_state WHEN 'manual' THEN 'manual' ELSE 'matched' END,
                     matched_at = ?2 WHERE id = ?1",
                params![series_id, now()],
            )?;
        }
        tx.commit()?;
        Ok(series_id)
    }

    /// Fills episode titles, plots, dates, stills and runtimes. Episodes are
    /// found by season and number; date-named ones by air date. Returns how
    /// many episodes on disk were described.
    pub fn apply_episode_metadata(
        &self,
        series_id: i64,
        episodes: &[EpisodeMetadata],
    ) -> Result<usize> {
        let mut conn = self.db.lock();
        let tx = conn.transaction()?;
        let mut described = 0;
        for e in episodes {
            let mut n = tx.execute(
                "UPDATE episode SET title = IIF(local & 1, title, COALESCE(?4, title)),
                     overview = IIF(local & 2, overview, COALESCE(?5, overview)),
                     air_date = COALESCE(air_date, ?6), still_url = COALESCE(?7, still_url),
                     runtime_min = COALESCE(?8, runtime_min)
                 WHERE series_id = ?1 AND season = ?2 AND episode = ?3",
                params![
                    series_id,
                    e.season,
                    e.episode,
                    e.title,
                    e.overview,
                    e.air_date,
                    e.still_url,
                    e.runtime_min
                ],
            )?;
            if n == 0
                && let Some(date) = &e.air_date
            {
                n = tx.execute(
                    "UPDATE episode SET title = IIF(local & 1, title, COALESCE(?3, title)),
                         overview = IIF(local & 2, overview, COALESCE(?4, overview)),
                         still_url = COALESCE(?5, still_url), runtime_min = COALESCE(?6, runtime_min),
                         season = COALESCE(season, ?7), episode = COALESCE(episode, ?8)
                     WHERE series_id = ?1 AND air_date = ?2 AND episode IS NULL",
                    params![series_id, date, e.title, e.overview, e.still_url, e.runtime_min, e.season, e.episode],
                )?;
            }
            described += n;
        }
        tx.commit()?;
        Ok(described)
    }

    /// The top-level folders the series' files are in, on every source (a
    /// merged series can span shares). Files at a source's root have none.
    pub fn series_folders(&self, series_id: i64) -> Result<Vec<PathBuf>> {
        let conn = self.db.lock();
        let mut stmt = conn.prepare(
            "SELECT DISTINCT f.path, s.path FROM file f JOIN episode e ON e.id = f.episode_id
             JOIN source s ON s.id = f.source_id
             WHERE e.series_id = ?1 AND f.missing = 0",
        )?;
        let mut dirs: Vec<PathBuf> = stmt
            .query_map([series_id], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            })?
            .filter_map(Result::ok)
            .filter_map(|(file, root)| {
                let rel = Path::new(&file).strip_prefix(&root).ok()?;
                let top = rel.components().next()?;
                (rel.components().count() > 1).then(|| Path::new(&root).join(top))
            })
            .collect();
        dirs.sort();
        dirs.dedup();
        Ok(dirs)
    }

    /// The owner's choice of entry (AniList for anime, TMDB for shows):
    /// locked, with the old match's artwork dropped and details refetched.
    /// Returns the series' id, which changes if it joins another series
    /// with that entry.
    pub fn set_series_manual_match(&self, series_id: i64, provider_id: u64) -> Result<i64> {
        let (meta, provider) = match self.series_query(series_id)?.kind {
            SourceKind::Anime => (
                SeriesMetadata {
                    anilist_id: Some(provider_id),
                    ..Default::default()
                },
                "anilist",
            ),
            _ => (
                SeriesMetadata {
                    tmdb_id: Some(provider_id),
                    ..Default::default()
                },
                "tmdb",
            ),
        };
        self.db.lock().execute(
            "UPDATE series SET provider_poster = NULL, provider_backdrop = NULL, logo = NULL WHERE id = ?1",
            [series_id],
        )?;
        let id = self.apply_series_metadata(series_id, &meta, Origin::Local)?;
        self.db.lock().execute(
            "UPDATE series SET match_state = 'manual' WHERE id = ?1",
            [id],
        )?;
        self.enqueue_series(id, provider)?;
        Ok(id)
    }

    /// The owner's episode NFO: sets and keeps title, plot and air date.
    pub fn apply_local_episode(
        &self,
        episode_id: i64,
        title: Option<&str>,
        plot: Option<&str>,
        aired: Option<&str>,
    ) -> Result<()> {
        self.db.lock().execute(
            "UPDATE episode SET title = COALESCE(?2, title), overview = COALESCE(?3, overview),
                 air_date = COALESCE(?4, air_date), local = local | ?5 WHERE id = ?1",
            params![
                episode_id,
                title,
                plot,
                aired,
                i64::from(title.is_some())
                    | (i64::from(plot.is_some()) << 1)
                    | (i64::from(aired.is_some()) << 2)
            ],
        )?;
        Ok(())
    }

    pub fn apply_local_season(
        &self,
        series_id: i64,
        season: u32,
        title: Option<&str>,
        overview: Option<&str>,
    ) -> Result<()> {
        self.db.lock().execute(
            "INSERT INTO local_season (series_id, season, title, overview) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(series_id, season) DO UPDATE SET title = COALESCE(excluded.title, title), overview = COALESCE(excluded.overview, overview)",
            params![series_id, season, title, overview],
        )?;
        Ok(())
    }

    /// Present files of a series with their episode.
    pub fn series_files(&self, series_id: i64) -> Result<Vec<(i64, PathBuf)>> {
        let conn = self.db.lock();
        let mut stmt = conn.prepare(
            "SELECT f.episode_id, f.path FROM episode_media f JOIN episode e ON e.id = f.episode_id
             WHERE e.series_id = ?1 AND f.missing = 0 ORDER BY f.path, e.season, e.episode",
        )?;
        let rows = stmt.query_map([series_id], |r| {
            Ok((r.get(0)?, PathBuf::from(r.get::<_, String>(1)?)))
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn set_series_unmatched(&self, series_id: i64) -> Result<()> {
        self.db.lock().execute(
            "UPDATE series SET match_state = 'unmatched' WHERE id = ?1 AND match_state != 'manual'",
            [series_id],
        )?;
        Ok(())
    }

    pub fn enqueue_series(&self, series_id: i64, provider: &str) -> Result<()> {
        self.db.lock().execute(
            "INSERT INTO series_job (series_id, provider) VALUES (?1, ?2)
             ON CONFLICT(series_id, provider) DO UPDATE SET state = 'pending', attempts = 0, next_attempt = 0, last_error = NULL",
            params![series_id, provider],
        )?;
        Ok(())
    }

    /// Series jobs whose time has come, oldest first. `Job::movie_id` holds
    /// the series id.
    pub fn next_series_jobs(&self, provider: &str, limit: u32) -> Result<Vec<Job>> {
        let conn = self.db.lock();
        let mut stmt = conn.prepare(
            "SELECT id, series_id, attempts FROM series_job
             WHERE provider = ?1 AND state = 'pending' AND next_attempt <= ?2
             ORDER BY next_attempt, id LIMIT ?3",
        )?;
        let rows = stmt.query_map(params![provider, now(), limit], |r| {
            Ok(Job {
                id: r.get(0)?,
                movie_id: r.get(1)?,
                attempts: r.get(2)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Queues airing series whose next episode has aired, so its number
    /// and the next date are fetched again. Returns how many.
    pub fn requeue_aired_series(&self, provider: &str) -> Result<usize> {
        Ok(self.db.lock().execute(
            "UPDATE series_job SET state = 'pending', attempts = 0, next_attempt = 0
             WHERE provider = ?1 AND state = 'done'
               AND series_id IN (SELECT id FROM series WHERE next_airing_at <= ?2)",
            params![provider, now()],
        )?)
    }

    /// Queues every series of one provider again (after the anime list
    /// first loads, to map what was matched without it).
    pub fn requeue_series(&self, provider: &str) -> Result<usize> {
        Ok(self.db.lock().execute(
            "UPDATE series_job SET state = 'pending', attempts = 0, next_attempt = 0 WHERE provider = ?1",
            [provider],
        )?)
    }

    /// Queues TMDB again for shows still running whose details are older
    /// than `max_age_s` (S2.4: weekly). Returns how many.
    pub fn requeue_running_shows(&self, max_age_s: i64) -> Result<usize> {
        Ok(self.db.lock().execute(
            "UPDATE series_job SET state = 'pending', attempts = 0, next_attempt = 0
             WHERE provider = 'tmdb' AND state = 'done' AND series_id IN (
                 SELECT id FROM series WHERE kind = 'shows' AND matched_at < ?1
                   AND COALESCE(status, '') NOT IN ('Ended', 'Canceled'))",
            [now() - max_age_s],
        )?)
    }

    pub fn pending_series_jobs(&self, provider: &str) -> Result<u32> {
        Ok(self.db.lock().query_row(
            "SELECT COUNT(*) FROM series_job WHERE provider = ?1 AND state = 'pending'",
            [provider],
            |r| r.get(0),
        )?)
    }

    pub fn series_job_done(&self, job_id: i64) -> Result<()> {
        self.db.lock().execute(
            "UPDATE series_job SET state = 'done', last_error = NULL WHERE id = ?1",
            [job_id],
        )?;
        Ok(())
    }

    pub fn series_job_retry(&self, job_id: i64, error: &str, delay_s: i64) -> Result<()> {
        self.db.lock().execute(
            "UPDATE series_job SET attempts = attempts + 1, next_attempt = ?2, last_error = ?3 WHERE id = ?1",
            params![job_id, now() + delay_s, error],
        )?;
        Ok(())
    }

    pub fn series_job_failed(&self, job_id: i64, error: &str) -> Result<()> {
        self.db.lock().execute(
            "UPDATE series_job SET state = 'failed', attempts = attempts + 1, last_error = ?2 WHERE id = ?1",
            params![job_id, error],
        )?;
        Ok(())
    }

    pub fn missing_series_art(&self, series_id: i64) -> Result<MissingArt> {
        Ok(self.db.lock().query_row(
            "SELECT COALESCE(poster, provider_poster) IS NULL, COALESCE(fanart, provider_backdrop) IS NULL, logo IS NULL
             FROM series WHERE id = ?1",
            [series_id],
            |r| Ok(MissingArt { poster: r.get(0)?, backdrop: r.get(1)?, logo: r.get(2)? }),
        )?)
    }

    pub fn set_series_provider_art(
        &self,
        series_id: i64,
        kind: ArtKind,
        path: &Path,
    ) -> Result<()> {
        let column = match kind {
            ArtKind::Poster => "provider_poster",
            ArtKind::Backdrop => "provider_backdrop",
            ArtKind::Logo => "logo",
        };
        self.db.lock().execute(
            &format!("UPDATE series SET {column} = ?2 WHERE id = ?1"),
            params![series_id, path.to_string_lossy()],
        )?;
        Ok(())
    }

    /// An episode's still: (cached file if downloaded, remote URL if known).
    pub fn episode_still(&self, episode_id: i64) -> Result<(Option<PathBuf>, Option<String>)> {
        Ok(self
            .db
            .lock()
            .query_row(
                "SELECT still, still_url FROM episode WHERE id = ?1",
                [episode_id],
                |r| Ok((r.get::<_, Option<String>>(0)?.map(PathBuf::from), r.get(1)?)),
            )
            .optional()?
            .unwrap_or((None, None)))
    }

    /// Records a downloaded still, scaled for the episode row.
    pub fn set_episode_still(&self, episode_id: i64, path: &Path) -> Result<PathBuf> {
        let scaled = art::still(&*self.vfs, path, &self.art_cache)?;
        self.db.lock().execute(
            "UPDATE episode SET still = ?2 WHERE id = ?1",
            params![episode_id, path.to_string_lossy()],
        )?;
        Ok(scaled)
    }

    /// The still at row size, if downloaded.
    pub fn episode_still_card(&self, episode_id: i64) -> Result<Option<PathBuf>> {
        match self.episode_still(episode_id)?.0 {
            Some(path) if path.is_file() => {
                art::still(&*self.vfs, &path, &self.art_cache).map(Some)
            }
            _ => Ok(None),
        }
    }
}

/// Moves one series' episodes, files and play state into another: an
/// episode both have becomes one with both files as versions.
fn merge_series(tx: &rusqlite::Transaction<'_>, from: i64, into: i64) -> Result<()> {
    let episodes: Vec<(i64, String)> = {
        let mut stmt = tx.prepare("SELECT id, name_key FROM episode WHERE series_id = ?1")?;
        let rows = stmt.query_map([from], |r| Ok((r.get(0)?, r.get(1)?)))?;
        rows.collect::<rusqlite::Result<_>>()?
    };
    for (episode, key) in episodes {
        let twin: Option<i64> = tx
            .query_row(
                "SELECT id FROM episode WHERE series_id = ?1 AND name_key = ?2",
                params![into, key],
                |r| r.get(0),
            )
            .optional()?;
        let Some(twin) = twin else {
            tx.execute(
                "UPDATE episode SET series_id = ?2 WHERE id = ?1",
                params![episode, into],
            )?;
            continue;
        };
        tx.execute(
            "UPDATE file SET episode_id = ?2 WHERE episode_id = ?1",
            params![episode, twin],
        )?;
        tx.execute(
            "INSERT OR IGNORE INTO episode_file_link (file_id, episode_id)
             SELECT file_id, ?2 FROM episode_file_link WHERE episode_id = ?1",
            params![episode, twin],
        )?;
        tx.execute(
            "INSERT INTO episode_playstate (episode_id, position_s, duration_s, watched, play_count, last_played)
             SELECT ?2, position_s, duration_s, watched, play_count, last_played FROM episode_playstate WHERE episode_id = ?1
             ON CONFLICT(episode_id) DO UPDATE SET
                 watched = MAX(watched, excluded.watched),
                 position_s = MAX(position_s, excluded.position_s),
                 play_count = play_count + excluded.play_count,
                 last_played = MAX(COALESCE(last_played, 0), COALESCE(excluded.last_played, 0))",
            params![episode, twin],
        )?;
        tx.execute(
            "UPDATE episode_alias SET episode_id = ?2 WHERE episode_id = ?1",
            params![episode, twin],
        )?;
        tx.execute("DELETE FROM episode WHERE id = ?1", [episode])?;
    }
    tx.execute(
        "UPDATE OR REPLACE episode_alias SET series_id = ?2 WHERE series_id = ?1",
        params![from, into],
    )?;
    tx.execute(
        "INSERT INTO local_season (series_id, season, title, overview)
         SELECT ?2, season, title, overview FROM local_season WHERE series_id = ?1
         ON CONFLICT(series_id, season) DO UPDATE SET title = COALESCE(title, excluded.title), overview = COALESCE(overview, excluded.overview)",
        params![from, into],
    )?;
    tx.execute(
        "INSERT OR REPLACE INTO series_alias (source_id, group_key, series_id)
         SELECT source_id, group_key, ?2 FROM series WHERE id = ?1",
        params![from, into],
    )?;
    tx.execute(
        "UPDATE series_alias SET series_id = ?2 WHERE series_id = ?1",
        params![from, into],
    )?;
    tx.execute(
        "UPDATE series SET poster = COALESCE(poster, (SELECT poster FROM series WHERE id = ?1)),
                           fanart = COALESCE(fanart, (SELECT fanart FROM series WHERE id = ?1)),
                           added_at = MIN(added_at, (SELECT added_at FROM series WHERE id = ?1))
         WHERE id = ?2",
        params![from, into],
    )?;
    tx.execute("DELETE FROM series WHERE id = ?1", [from])?;
    Ok(())
}
