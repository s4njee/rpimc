//! Film metadata from NFOs and providers, the scrape job queue, ratings and
//! manual matches (plan.md sections 3 and 4).

use std::collections::BTreeSet;
use std::path::PathBuf;

use anyhow::{Context, Result};
use rusqlite::types::ToSql;
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::names::sort_title;
use crate::scan::now;
use crate::{Library, MovieCard, MovieFile, PlayState};

/// Metadata for a film from one source; `None` leaves a field alone.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MovieMetadata {
    pub tmdb_id: Option<u64>,
    pub imdb_id: Option<String>,
    pub title: Option<String>,
    pub original_title: Option<String>,
    pub year: Option<u16>,
    pub overview: Option<String>,
    pub tagline: Option<String>,
    pub runtime_min: Option<u32>,
    pub release_date: Option<String>,
    pub genres: Option<Vec<String>>,
    pub certification: Option<String>,
    pub collection: Option<String>,
    pub directors: Option<Vec<String>>,
    pub writers: Option<Vec<String>>,
    /// (name, character), billing order.
    pub cast: Option<Vec<(String, String)>>,
}

/// Where metadata came from decides who wins.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Origin {
    /// The owner's NFO or a manual edit: sets fields and locks them.
    Local,
    /// A provider: fills fields that are not locked.
    Provider,
}

/// What the matcher needs to know about a film.
#[derive(Clone, Debug)]
pub struct MatchQuery {
    pub title: String,
    pub year: Option<u16>,
    pub tmdb_id: Option<u64>,
    pub imdb_id: Option<String>,
    pub match_state: String,
    /// A present file, for finding NFOs and local artwork beside it.
    pub first_file: Option<PathBuf>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ArtKind {
    Poster,
    Backdrop,
    Logo,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize, TS)]
#[ts(export)]
pub struct CastEntry {
    pub name: String,
    pub character: Option<String>,
}

#[derive(Clone, Debug, Serialize, TS)]
#[ts(export)]
pub struct RatingEntry {
    pub source: String,
    pub value: f64,
    pub max: f64,
    pub votes: Option<u32>,
}

/// Everything the movie page shows.
#[derive(Clone, Debug, Serialize, TS)]
#[ts(export)]
pub struct MovieDetail {
    pub card: MovieCard,
    pub original_title: Option<String>,
    pub overview: Option<String>,
    pub tagline: Option<String>,
    pub runtime_min: Option<u32>,
    pub release_date: Option<String>,
    pub genres: Vec<String>,
    pub certification: Option<String>,
    pub collection: Option<String>,
    pub directors: Vec<String>,
    pub writers: Vec<String>,
    pub cast: Vec<CastEntry>,
    pub ratings: Vec<RatingEntry>,
    pub has_backdrop: bool,
    pub has_logo: bool,
    #[ts(type = "number | null")]
    pub tmdb_id: Option<i64>,
    pub imdb_id: Option<String>,
    pub locked: Vec<String>,
    pub files: Vec<MovieFile>,
    pub playstate: PlayState,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MissingArt {
    pub poster: bool,
    pub backdrop: bool,
    pub logo: bool,
}

/// A queued provider call for a film.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Job {
    pub id: i64,
    pub movie_id: i64,
    pub attempts: u32,
}

const TEXT_FIELDS: &[&str] = &[
    "title",
    "original_title",
    "overview",
    "tagline",
    "release_date",
    "certification",
    "collection",
    "imdb_id",
];

fn json_list(v: &[String]) -> String {
    serde_json::to_string(v).unwrap_or_else(|_| "[]".into())
}

pub(crate) fn list_of(text: Option<String>) -> Vec<String> {
    text.and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

fn reserve_omdb_request(conn: &Connection, limit: u32, now: i64) -> Result<Option<u64>> {
    const DAY_S: i64 = 24 * 3600;
    let day = now.div_euclid(DAY_S);
    let used: Option<String> = conn
        .query_row(
            "SELECT value FROM kv WHERE key = 'omdb_daily_usage'",
            [],
            |r| r.get(0),
        )
        .optional()?;
    let used = used
        .as_deref()
        .and_then(|s| s.split_once(':'))
        .filter(|(date, _)| date.parse::<i64>() == Ok(day))
        .and_then(|(_, count)| count.parse::<u32>().ok())
        .unwrap_or(0);
    if used >= limit {
        return Ok(Some((DAY_S - now.rem_euclid(DAY_S)) as u64));
    }
    conn.execute(
        "INSERT OR REPLACE INTO kv (key, value) VALUES ('omdb_daily_usage', ?1)",
        [format!("{day}:{}", used + 1)],
    )?;
    Ok(None)
}

fn locked_of(tx: &Connection, movie_id: i64) -> Result<BTreeSet<String>> {
    let text: String = tx.query_row("SELECT locked FROM movie WHERE id = ?1", [movie_id], |r| {
        r.get(0)
    })?;
    Ok(serde_json::from_str(&text).unwrap_or_default())
}

/// Moves everything of `from` onto `into` and deletes `from`: files, the
/// furthest play state, local artwork, and its group key as an alias.
fn merge(tx: &Transaction<'_>, from: i64, into: i64) -> Result<()> {
    tx.execute(
        "UPDATE file SET movie_id = ?2 WHERE movie_id = ?1",
        params![from, into],
    )?;
    tx.execute(
        "INSERT OR REPLACE INTO movie_alias (group_key, movie_id) SELECT group_key, ?2 FROM movie WHERE id = ?1",
        params![from, into],
    )?;
    tx.execute(
        "UPDATE movie_alias SET movie_id = ?2 WHERE movie_id = ?1",
        params![from, into],
    )?;
    tx.execute(
        "INSERT INTO playstate (movie_id, position_s, duration_s, watched, play_count, last_played)
         SELECT ?2, position_s, duration_s, watched, play_count, last_played FROM playstate WHERE movie_id = ?1
         ON CONFLICT(movie_id) DO UPDATE SET
             watched = MAX(watched, excluded.watched),
             position_s = MAX(position_s, excluded.position_s),
             play_count = play_count + excluded.play_count,
             last_played = MAX(COALESCE(last_played, 0), COALESCE(excluded.last_played, 0))",
        params![from, into],
    )?;
    tx.execute(
        "UPDATE movie SET poster = COALESCE(poster, (SELECT poster FROM movie WHERE id = ?1)),
                          fanart = COALESCE(fanart, (SELECT fanart FROM movie WHERE id = ?1))
         WHERE id = ?2",
        params![from, into],
    )?;
    tx.execute("DELETE FROM movie WHERE id = ?1", [from])?;
    Ok(())
}

impl Library {
    /// Reserves an OMDb request before sending it. Count attempts so quota
    /// survives a crash or a request whose reply is lost.
    pub fn reserve_omdb_request(&self, limit: u32) -> Result<Option<u64>> {
        reserve_omdb_request(&self.db.lock(), limit, now())
    }
    /// Writes metadata for a film and returns the id it now lives under: a
    /// TMDB id another film already has merges this one into that film.
    pub fn apply_metadata(
        &self,
        movie_id: i64,
        meta: &MovieMetadata,
        origin: Origin,
    ) -> Result<i64> {
        let mut conn = self.db.lock();
        let tx = conn.transaction()?;
        let mut locked = locked_of(&tx, movie_id)?;

        if let Some(tmdb) = meta.tmdb_id {
            let other: Option<i64> = tx
                .query_row(
                    "SELECT id FROM movie WHERE tmdb_id = ?1 AND id != ?2",
                    params![tmdb as i64, movie_id],
                    |r| r.get(0),
                )
                .optional()?;
            if let Some(into) = other {
                merge(&tx, movie_id, into)?;
                tx.commit()?;
                return Ok(into);
            }
        }

        let mut set = |field: &str, value: &dyn ToSql| -> Result<()> {
            if origin == Origin::Provider && locked.contains(field) {
                return Ok(());
            }
            tx.execute(
                &format!("UPDATE movie SET {field} = ?2 WHERE id = ?1"),
                params![movie_id, value],
            )?;
            if origin == Origin::Local {
                locked.insert(field.to_owned());
            }
            Ok(())
        };
        let text = [
            ("title", &meta.title),
            ("original_title", &meta.original_title),
            ("overview", &meta.overview),
            ("tagline", &meta.tagline),
            ("release_date", &meta.release_date),
            ("certification", &meta.certification),
            ("collection", &meta.collection),
            ("imdb_id", &meta.imdb_id),
        ];
        debug_assert_eq!(text.len(), TEXT_FIELDS.len());
        for (field, value) in text {
            if let Some(v) = value.as_ref().filter(|v| !v.is_empty()) {
                set(field, v)?;
            }
        }
        if let Some(id) = meta.tmdb_id {
            set("tmdb_id", &(id as i64))?;
        }
        if let Some(y) = meta.year {
            set("year", &y)?;
        }
        if let Some(r) = meta.runtime_min {
            set("runtime_min", &r)?;
        }
        for (field, list) in [
            ("genres", &meta.genres),
            ("directors", &meta.directors),
            ("writers", &meta.writers),
        ] {
            if let Some(list) = list {
                set(field, &json_list(list))?;
            }
        }
        let cast_free = !(origin == Origin::Provider && locked.contains("cast"));
        if let (Some(cast), true) = (&meta.cast, cast_free) {
            tx.execute("DELETE FROM credit WHERE movie_id = ?1", [movie_id])?;
            for (ord, (name, character)) in cast.iter().enumerate() {
                tx.execute(
                    "INSERT INTO credit (movie_id, ord, name, character) VALUES (?1, ?2, ?3, ?4)",
                    params![
                        movie_id,
                        ord as i64,
                        name,
                        (!character.is_empty()).then_some(character)
                    ],
                )?;
            }
            if origin == Origin::Local {
                locked.insert("cast".into());
            }
        }
        // The title may have changed: keep the sort key in step.
        tx.execute(
            "UPDATE movie SET sort_title = ?2 WHERE id = ?1",
            params![movie_id, {
                let title: String =
                    tx.query_row("SELECT title FROM movie WHERE id = ?1", [movie_id], |r| {
                        r.get(0)
                    })?;
                sort_title(&title)
            }],
        )?;
        tx.execute(
            "UPDATE movie SET locked = ?2 WHERE id = ?1",
            params![movie_id, serde_json::to_string(&locked)?],
        )?;
        if origin == Origin::Provider {
            tx.execute(
                "UPDATE movie SET match_state = CASE match_state WHEN 'manual' THEN 'manual' ELSE 'matched' END,
                     matched_at = ?2 WHERE id = ?1",
                params![movie_id, now()],
            )?;
        }
        tx.commit()?;
        Ok(movie_id)
    }

    pub fn match_query(&self, movie_id: i64) -> Result<MatchQuery> {
        let conn = self.db.lock();
        let (title, year, tmdb_id, imdb_id, match_state) = conn
            .query_row(
                "SELECT title, year, tmdb_id, imdb_id, match_state FROM movie WHERE id = ?1",
                [movie_id],
                |r| {
                    Ok((
                        r.get(0)?,
                        r.get(1)?,
                        r.get::<_, Option<i64>>(2)?,
                        r.get(3)?,
                        r.get(4)?,
                    ))
                },
            )
            .context("no such movie")?;
        let first_file = conn
            .query_row(
                "SELECT path FROM file WHERE movie_id = ?1 AND missing = 0 ORDER BY part LIMIT 1",
                [movie_id],
                |r| r.get::<_, String>(0),
            )
            .optional()?
            .map(PathBuf::from);
        Ok(MatchQuery {
            title,
            year,
            tmdb_id: tmdb_id.map(|i| i as u64),
            imdb_id,
            match_state,
            first_file,
        })
    }

    pub fn set_unmatched(&self, movie_id: i64) -> Result<()> {
        self.db.lock().execute(
            "UPDATE movie SET match_state = 'unmatched' WHERE id = ?1 AND match_state != 'manual'",
            [movie_id],
        )?;
        Ok(())
    }

    /// The owner picked a TMDB film: lock the id and refetch everything.
    /// Returns the id the film now lives under (a merge, if another film
    /// already has that TMDB id).
    pub fn set_manual_match(&self, movie_id: i64, tmdb_id: u64) -> Result<i64> {
        let meta = MovieMetadata {
            tmdb_id: Some(tmdb_id),
            ..Default::default()
        };
        let id = self.apply_metadata(movie_id, &meta, Origin::Local)?;
        self.db.lock().execute(
            "UPDATE movie SET match_state = 'manual' WHERE id = ?1",
            [id],
        )?;
        self.enqueue(id, "tmdb")?;
        Ok(id)
    }

    /// Queues (or requeues) a provider call for a film.
    pub fn enqueue(&self, movie_id: i64, provider: &str) -> Result<()> {
        self.db.lock().execute(
            "INSERT INTO scrape_job (movie_id, provider) VALUES (?1, ?2)
             ON CONFLICT(movie_id, provider) DO UPDATE SET state = 'pending', attempts = 0, next_attempt = 0, last_error = NULL",
            params![movie_id, provider],
        )?;
        Ok(())
    }

    /// Jobs whose time has come, oldest first.
    pub fn next_jobs(&self, provider: &str, limit: u32) -> Result<Vec<Job>> {
        let conn = self.db.lock();
        let mut stmt = conn.prepare(
            "SELECT id, movie_id, attempts FROM scrape_job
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

    /// Jobs waiting for a provider, due or not.
    pub fn pending_jobs(&self, provider: &str) -> Result<u32> {
        Ok(self.db.lock().query_row(
            "SELECT COUNT(*) FROM scrape_job WHERE provider = ?1 AND state = 'pending'",
            [provider],
            |r| r.get(0),
        )?)
    }

    pub fn job_done(&self, job_id: i64) -> Result<()> {
        self.db.lock().execute(
            "UPDATE scrape_job SET state = 'done', last_error = NULL WHERE id = ?1",
            [job_id],
        )?;
        Ok(())
    }

    /// Tries again after `delay_s`.
    pub fn job_retry(&self, job_id: i64, error: &str, delay_s: i64) -> Result<()> {
        self.db.lock().execute(
            "UPDATE scrape_job SET attempts = attempts + 1, next_attempt = ?2, last_error = ?3 WHERE id = ?1",
            params![job_id, now() + delay_s, error],
        )?;
        Ok(())
    }

    pub fn job_failed(&self, job_id: i64, error: &str) -> Result<()> {
        self.db.lock().execute(
            "UPDATE scrape_job SET state = 'failed', attempts = attempts + 1, last_error = ?2 WHERE id = ?1",
            params![job_id, error],
        )?;
        Ok(())
    }

    /// Requeues ratings fetched longer ago than `max_age_s`.
    pub fn requeue_stale_ratings(&self, max_age_s: i64) -> Result<usize> {
        Ok(self.db.lock().execute(
            "UPDATE scrape_job SET state = 'pending', attempts = 0, next_attempt = 0
             WHERE provider = 'omdb' AND state = 'done' AND movie_id IN
                 (SELECT movie_id FROM rating WHERE source != 'tmdb' GROUP BY movie_id HAVING MAX(fetched_at) < ?1)",
            [now() - max_age_s],
        )?)
    }

    /// Replaces a film's ratings from one or more sources.
    pub fn set_ratings(&self, movie_id: i64, ratings: &[RatingEntry]) -> Result<()> {
        let mut conn = self.db.lock();
        let tx = conn.transaction()?;
        for r in ratings {
            tx.execute(
                "INSERT OR REPLACE INTO rating (movie_id, source, value, max, votes, fetched_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![movie_id, r.source, r.value, r.max, r.votes, now()],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Where downloaded originals are kept (the data dir, not the cache).
    pub fn art_store(&self) -> PathBuf {
        self.art_store.clone()
    }

    /// Records downloaded artwork; local files still win when shown.
    pub fn set_provider_art(
        &self,
        movie_id: i64,
        kind: ArtKind,
        path: &std::path::Path,
    ) -> Result<()> {
        let column = match kind {
            ArtKind::Poster => "provider_poster",
            ArtKind::Backdrop => "provider_backdrop",
            ArtKind::Logo => "logo",
        };
        self.db.lock().execute(
            &format!("UPDATE movie SET {column} = ?2 WHERE id = ?1"),
            params![movie_id, path.to_string_lossy()],
        )?;
        Ok(())
    }

    /// Which images a film still lacks: local files beside it count, so a
    /// curated folder never triggers a download.
    pub fn missing_art(&self, movie_id: i64) -> Result<MissingArt> {
        Ok(self.db.lock().query_row(
            "SELECT COALESCE(poster, provider_poster) IS NULL, COALESCE(fanart, provider_backdrop) IS NULL, COALESCE(local_logo, logo) IS NULL
             FROM movie WHERE id = ?1",
            [movie_id],
            |r| Ok(MissingArt { poster: r.get(0)?, backdrop: r.get(1)?, logo: r.get(2)? }),
        )?)
    }

    pub fn movie_detail(&self, movie_id: i64) -> Result<Option<MovieDetail>> {
        let Some(card) = self.movie_card(movie_id)? else {
            return Ok(None);
        };
        let files = self.movie_files(movie_id)?;
        let playstate = self.playstate(movie_id)?;
        let conn = self.db.lock();
        let row = conn.query_row(
            "SELECT original_title, overview, tagline, runtime_min, release_date, genres, certification, collection,
                    directors, writers, COALESCE(fanart, provider_backdrop) IS NOT NULL, COALESCE(local_logo, logo) IS NOT NULL,
                    tmdb_id, imdb_id, locked
             FROM movie WHERE id = ?1",
            [movie_id],
            |r| {
                Ok((
                    (r.get::<_, Option<String>>(0)?, r.get::<_, Option<String>>(1)?, r.get::<_, Option<String>>(2)?),
                    (r.get::<_, Option<u32>>(3)?, r.get::<_, Option<String>>(4)?, r.get::<_, Option<String>>(5)?),
                    (r.get::<_, Option<String>>(6)?, r.get::<_, Option<String>>(7)?, r.get::<_, Option<String>>(8)?),
                    (r.get::<_, Option<String>>(9)?, r.get::<_, bool>(10)?, r.get::<_, bool>(11)?),
                    (r.get::<_, Option<i64>>(12)?, r.get::<_, Option<String>>(13)?, r.get::<_, Option<String>>(14)?),
                ))
            },
        )?;
        let (
            (original_title, overview, tagline),
            (runtime_min, release_date, genres),
            (certification, collection, directors),
        ) = (row.0, row.1, row.2);
        let ((writers, has_backdrop, has_logo), (tmdb_id, imdb_id, locked)) = (row.3, row.4);
        let mut stmt =
            conn.prepare("SELECT name, character FROM credit WHERE movie_id = ?1 ORDER BY ord")?;
        let cast = stmt
            .query_map([movie_id], |r| {
                Ok(CastEntry {
                    name: r.get(0)?,
                    character: r.get(1)?,
                })
            })?
            .collect::<rusqlite::Result<_>>()?;
        let mut stmt = conn.prepare(
            "SELECT source, value, max, votes FROM rating WHERE movie_id = ?1
             ORDER BY CASE source WHEN 'imdb' THEN 0 WHEN 'rotten_tomatoes' THEN 1 WHEN 'metacritic' THEN 2 ELSE 3 END",
        )?;
        let ratings = stmt
            .query_map([movie_id], |r| {
                Ok(RatingEntry {
                    source: r.get(0)?,
                    value: r.get(1)?,
                    max: r.get(2)?,
                    votes: r.get(3)?,
                })
            })?
            .collect::<rusqlite::Result<_>>()?;
        Ok(Some(MovieDetail {
            card,
            original_title,
            overview,
            tagline,
            runtime_min,
            release_date,
            genres: list_of(genres),
            certification,
            collection,
            directors: list_of(directors),
            writers: list_of(writers),
            cast,
            ratings,
            has_backdrop,
            has_logo,
            tmdb_id,
            imdb_id,
            locked: list_of(locked),
            files,
            playstate,
        }))
    }
}
