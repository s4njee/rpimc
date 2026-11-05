//! Anime episodes onto TMDB (S2.6): the community AniList → TMDB list, each
//! series' AniList sequel chain, and folding an episode named two ways
//! (absolute "05" and "S01E05") into one.

use anyhow::Result;
use rusqlite::{OptionalExtension, params};

use crate::Library;
use crate::scan::now;
use crate::series_meta::EpisodeMetadata;

/// (AniList id, TMDB show, TMDB film, TMDB season, episode offset), as the
/// community list gives them.
pub type AnimeMapRow = (u64, Option<u64>, Option<u64>, Option<u32>, Option<u32>);

/// An episode on disk: (id, season, episode). Season None is absolute
/// numbering, episode None a date- or name-only episode.
pub type EpisodeNumber = (i64, Option<u32>, Option<u32>);

const MAP_FETCHED: &str = "anime_map_fetched_at";

impl Library {
    /// Replaces the whole list in one transaction, so a bad download never
    /// leaves half of one.
    pub fn replace_anime_map(&self, rows: &[AnimeMapRow]) -> Result<usize> {
        let mut conn = self.db.lock();
        let tx = conn.transaction()?;
        tx.execute("DELETE FROM anime_map", [])?;
        {
            let mut insert = tx.prepare(
                "INSERT OR REPLACE INTO anime_map (anilist_id, tmdb_tv, tmdb_movie, season, offset)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
            )?;
            for &(anilist, tv, movie, season, offset) in rows {
                insert.execute(params![
                    anilist as i64,
                    tv.map(|i| i as i64),
                    movie.map(|i| i as i64),
                    season,
                    offset
                ])?;
            }
        }
        tx.execute(
            "INSERT OR REPLACE INTO kv (key, value) VALUES (?1, ?2)",
            params![MAP_FETCHED, now().to_string()],
        )?;
        tx.commit()?;
        Ok(rows.len())
    }

    /// A value the app keeps between runs (not configuration).
    pub fn state(&self, key: &str) -> Result<Option<String>> {
        Ok(self
            .db
            .lock()
            .query_row("SELECT value FROM kv WHERE key = ?1", [key], |r| r.get(0))
            .optional()?)
    }

    pub fn set_state(&self, key: &str, value: &str) -> Result<()> {
        self.db.lock().execute(
            "INSERT OR REPLACE INTO kv (key, value) VALUES (?1, ?2)",
            params![key, value],
        )?;
        Ok(())
    }

    /// When the list was last replaced (Unix seconds).
    pub fn anime_map_fetched_at(&self) -> Result<Option<i64>> {
        Ok(self
            .db
            .lock()
            .query_row("SELECT value FROM kv WHERE key = ?1", [MAP_FETCHED], |r| {
                r.get::<_, String>(0)
            })
            .optional()?
            .and_then(|v| v.parse().ok()))
    }

    pub fn anime_map(&self, anilist_id: u64) -> Result<Option<AnimeMapRow>> {
        Ok(self
            .db
            .lock()
            .query_row(
                "SELECT tmdb_tv, tmdb_movie, season, offset FROM anime_map WHERE anilist_id = ?1",
                [anilist_id as i64],
                |r| {
                    Ok((
                        anilist_id,
                        r.get::<_, Option<i64>>(0)?.map(|i| i as u64),
                        r.get::<_, Option<i64>>(1)?.map(|i| i as u64),
                        r.get(2)?,
                        r.get(3)?,
                    ))
                },
            )
            .optional()?)
    }

    /// Records an anime series' AniList chain (JSON, as the runner keeps it)
    /// and the TMDB show the list maps it to. Writing the id directly, not
    /// through `apply_series_metadata`, keeps anime from merging by TMDB id:
    /// two AniList entries of one show are two series here.
    pub fn set_series_chain(
        &self,
        series_id: i64,
        chain: &str,
        tmdb_tv: Option<u64>,
    ) -> Result<()> {
        self.db.lock().execute(
            "UPDATE series SET chain = ?2, tmdb_id = COALESCE(?3, tmdb_id) WHERE id = ?1",
            params![series_id, chain, tmdb_tv.map(|i| i as i64)],
        )?;
        Ok(())
    }

    pub fn series_chain(&self, series_id: i64) -> Result<Option<String>> {
        Ok(self
            .db
            .lock()
            .query_row("SELECT chain FROM series WHERE id = ?1", [series_id], |r| {
                r.get(0)
            })
            .optional()?
            .flatten())
    }

    /// Episodes with a file present.
    pub fn series_episodes(&self, series_id: i64) -> Result<Vec<EpisodeNumber>> {
        let conn = self.db.lock();
        let mut stmt = conn.prepare(
            "SELECT e.id, e.season, e.episode FROM episode e
             WHERE e.series_id = ?1 AND EXISTS (SELECT 1 FROM file f WHERE f.episode_id = e.id AND f.missing = 0)
             ORDER BY e.season, e.episode",
        )?;
        let rows = stmt.query_map([series_id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Makes `from` part of `into` (same series): its files become versions
    /// of `into`, play state combines, and rescans put its name there.
    pub fn fold_episode(&self, from: i64, into: i64) -> Result<()> {
        let mut conn = self.db.lock();
        let tx = conn.transaction()?;
        let (series, key): (i64, String) = tx.query_row(
            "SELECT series_id, name_key FROM episode WHERE id = ?1",
            [from],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        let same: bool = tx.query_row(
            "SELECT series_id = ?2 FROM episode WHERE id = ?1",
            params![into, series],
            |r| r.get(0),
        )?;
        anyhow::ensure!(
            same && from != into,
            "episodes {from} and {into} can't fold"
        );
        tx.execute(
            "UPDATE file SET episode_id = ?2 WHERE episode_id = ?1",
            params![from, into],
        )?;
        tx.execute(
            "INSERT INTO episode_playstate (episode_id, position_s, duration_s, watched, play_count, last_played)
             SELECT ?2, position_s, duration_s, watched, play_count, last_played FROM episode_playstate WHERE episode_id = ?1
             ON CONFLICT(episode_id) DO UPDATE SET
                 watched = MAX(watched, excluded.watched),
                 position_s = MAX(position_s, excluded.position_s),
                 play_count = play_count + excluded.play_count,
                 last_played = MAX(COALESCE(last_played, 0), COALESCE(excluded.last_played, 0))",
            params![from, into],
        )?;
        tx.execute(
            "UPDATE episode_alias SET episode_id = ?2 WHERE episode_id = ?1",
            params![from, into],
        )?;
        tx.execute(
            "INSERT OR REPLACE INTO episode_alias (series_id, name_key, episode_id) VALUES (?1, ?2, ?3)",
            params![series, key, into],
        )?;
        tx.execute("DELETE FROM episode WHERE id = ?1", [from])?;
        tx.commit()?;
        Ok(())
    }

    /// Episode details by episode id (anime, whose files and TMDB number
    /// differently). Returns how many episodes were described.
    pub fn apply_episode_metadata_by_id(&self, rows: &[(i64, EpisodeMetadata)]) -> Result<usize> {
        let mut conn = self.db.lock();
        let tx = conn.transaction()?;
        let mut described = 0;
        for (id, e) in rows {
            described += tx.execute(
                "UPDATE episode SET title = IIF(local, title, COALESCE(?2, title)),
                     overview = IIF(local, overview, COALESCE(?3, overview)),
                     air_date = COALESCE(air_date, ?4), still_url = COALESCE(?5, still_url),
                     runtime_min = COALESCE(?6, runtime_min)
                 WHERE id = ?1",
                params![
                    id,
                    e.title,
                    e.overview,
                    e.air_date,
                    e.still_url,
                    e.runtime_min
                ],
            )?;
        }
        tx.commit()?;
        Ok(described)
    }
}
