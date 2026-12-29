//! TV and anime series: grid cards, the series page, and episodes as
//! playable items alongside films.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::scan::now;
use crate::{Library, MovieFile, PlayState, SourceKind, art};

/// Something that plays: a film, an episode, or a file opened from a share's
/// folders that the library does not hold.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(tag = "kind", content = "id", rename_all = "lowercase")]
#[ts(export)]
pub enum Item {
    Movie(#[ts(type = "number")] i64),
    Episode(#[ts(type = "number")] i64),
    File(#[ts(type = "number")] i64),
}

/// One series in the Shows or Anime grid.
#[derive(Clone, Debug, Serialize, TS)]
#[ts(export)]
pub struct SeriesCard {
    #[ts(type = "number")]
    pub id: i64,
    pub title: String,
    pub sort_title: String,
    pub year: Option<u16>,
    #[ts(type = "number")]
    pub added_at: i64,
    pub has_poster: bool,
    pub match_state: String,
    /// AniList's format (TV, MOVIE, OVA…), for the anime Films filter.
    pub format: Option<String>,
    /// Episodes with a file present.
    pub episodes: u32,
    pub unwatched: u32,
    /// When an episode was last played, for "Next up" ordering.
    #[ts(type = "number | null")]
    pub last_played: Option<i64>,
}

#[derive(Clone, Debug, Serialize, TS)]
#[ts(export)]
pub struct EpisodeEntry {
    #[ts(type = "number")]
    pub id: i64,
    pub season: Option<u32>,
    pub episode: Option<u32>,
    pub episode_end: Option<u32>,
    pub title: Option<String>,
    pub overview: Option<String>,
    pub air_date: Option<String>,
    /// A still is downloaded or can be (fetched when first shown).
    pub has_still: bool,
    pub runtime_min: Option<u32>,
    pub duration_s: Option<f64>,
    pub position_s: f64,
    pub watched: bool,
    pub height: Option<u32>,
    pub hdr: Option<String>,
}

/// A season's episodes. `season` is None for absolute numbering, 0 for specials.
#[derive(Clone, Debug, Serialize, TS)]
#[ts(export)]
pub struct SeasonEntry {
    pub season: Option<u32>,
    pub episodes: Vec<EpisodeEntry>,
}

#[derive(Clone, Debug, Serialize, TS)]
#[ts(export)]
pub struct SeriesDetail {
    pub card: SeriesCard,
    pub kind: SourceKind,
    pub original_title: Option<String>,
    pub overview: Option<String>,
    pub genres: Vec<String>,
    pub status: Option<String>,
    pub first_air_date: Option<String>,
    pub certification: Option<String>,
    /// 0–10.
    pub score: Option<f64>,
    /// The next episode to air and when (Unix seconds), for airing shows.
    pub next_episode: Option<u32>,
    #[ts(type = "number | null")]
    pub next_airing_at: Option<i64>,
    #[ts(type = "number | null")]
    pub tmdb_id: Option<i64>,
    #[ts(type = "number | null")]
    pub anilist_id: Option<i64>,
    pub has_backdrop: bool,
    pub has_logo: bool,
    pub seasons: Vec<SeasonEntry>,
    /// The episode to play next: the first unwatched one after the last
    /// watched, else the first.
    #[ts(type = "number | null")]
    pub next_up: Option<i64>,
}

const CARD_COLUMNS: &str = "s.id, s.title, s.sort_title, s.year, s.added_at,
    COALESCE(s.poster, s.provider_poster) IS NOT NULL, s.match_state, s.format,
    (SELECT COUNT(DISTINCT e.id) FROM episode e JOIN file f ON f.episode_id = e.id
       WHERE e.series_id = s.id AND f.missing = 0),
    (SELECT COUNT(DISTINCT e.id) FROM episode e JOIN file f ON f.episode_id = e.id
       LEFT JOIN episode_playstate p ON p.episode_id = e.id
       WHERE e.series_id = s.id AND f.missing = 0 AND COALESCE(p.watched, 0) = 0),
    (SELECT MAX(p.last_played) FROM episode e JOIN episode_playstate p ON p.episode_id = e.id
       WHERE e.series_id = s.id)";

fn card_of(r: &rusqlite::Row<'_>) -> rusqlite::Result<SeriesCard> {
    Ok(SeriesCard {
        id: r.get(0)?,
        title: r.get(1)?,
        sort_title: r.get(2)?,
        year: r.get(3)?,
        added_at: r.get(4)?,
        has_poster: r.get(5)?,
        match_state: r.get(6)?,
        format: r.get(7)?,
        episodes: r.get(8)?,
        unwatched: r.get(9)?,
        last_played: r.get(10)?,
    })
}

/// Episode order: seasons ascending with specials last, absolute numbers,
/// then dates, then names.
const EPISODE_ORDER: &str = "CASE WHEN e.season = 0 THEN 1 ELSE 0 END, e.season, e.episode, e.air_date, e.title, e.name_key";

impl Library {
    /// Series of one kind with at least one episode present.
    pub fn series_cards(&self, kind: SourceKind) -> Result<Vec<SeriesCard>> {
        let conn = self.db.lock();
        let mut stmt = conn.prepare(&format!(
            "SELECT {CARD_COLUMNS} FROM series s
             WHERE s.kind = ?1 AND EXISTS (SELECT 1 FROM episode e JOIN file f ON f.episode_id = e.id
                                           WHERE e.series_id = s.id AND f.missing = 0)
             ORDER BY s.sort_title"
        ))?;
        let rows = stmt.query_map([kind.as_str()], card_of)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn series_detail(&self, series_id: i64) -> Result<Option<SeriesDetail>> {
        let conn = self.db.lock();
        let Some(card) = conn
            .query_row(
                &format!("SELECT {CARD_COLUMNS} FROM series s WHERE s.id = ?1"),
                [series_id],
                card_of,
            )
            .optional()?
        else {
            return Ok(None);
        };
        let mut detail = conn.query_row(
            "SELECT kind, original_title, overview, genres, status, first_air_date, certification, score,
                    next_episode, next_airing_at, tmdb_id, anilist_id,
                    COALESCE(fanart, provider_backdrop) IS NOT NULL, logo IS NOT NULL
             FROM series WHERE id = ?1",
            [series_id],
            |r| {
                Ok(SeriesDetail {
                    card: card.clone(),
                    kind: if r.get::<_, String>(0)? == "anime" {
                        SourceKind::Anime
                    } else {
                        SourceKind::Shows
                    },
                    original_title: r.get(1)?,
                    overview: r.get(2)?,
                    genres: serde_json::from_str(&r.get::<_, String>(3)?).unwrap_or_default(),
                    status: r.get(4)?,
                    first_air_date: r.get(5)?,
                    certification: r.get(6)?,
                    score: r.get(7)?,
                    next_episode: r.get(8)?,
                    next_airing_at: r.get(9)?,
                    tmdb_id: r.get(10)?,
                    anilist_id: r.get(11)?,
                    has_backdrop: r.get(12)?,
                    has_logo: r.get(13)?,
                    seasons: Vec::new(),
                    next_up: None,
                })
            },
        )?;
        let mut stmt = conn.prepare(&format!(
            "SELECT e.id, e.season, e.episode, e.episode_end, e.title, e.overview, e.air_date,
                    e.still IS NOT NULL OR e.still_url IS NOT NULL, e.runtime_min,
                    (SELECT MAX(f.duration_s) FROM file f WHERE f.episode_id = e.id AND f.missing = 0),
                    COALESCE(p.position_s, 0), COALESCE(p.watched, 0),
                    (SELECT f.height FROM file f WHERE f.episode_id = e.id AND f.missing = 0 ORDER BY f.height DESC NULLS LAST LIMIT 1),
                    (SELECT f.hdr FROM file f WHERE f.episode_id = e.id AND f.missing = 0 ORDER BY f.height DESC NULLS LAST LIMIT 1)
             FROM episode e LEFT JOIN episode_playstate p ON p.episode_id = e.id
             WHERE e.series_id = ?1 AND EXISTS (SELECT 1 FROM file f WHERE f.episode_id = e.id AND f.missing = 0)
             ORDER BY {EPISODE_ORDER}"
        ))?;
        let episodes: Vec<EpisodeEntry> = stmt
            .query_map([series_id], |r| {
                Ok(EpisodeEntry {
                    id: r.get(0)?,
                    season: r.get(1)?,
                    episode: r.get(2)?,
                    episode_end: r.get(3)?,
                    title: r.get(4)?,
                    overview: r.get(5)?,
                    air_date: r.get(6)?,
                    has_still: r.get(7)?,
                    runtime_min: r.get(8)?,
                    duration_s: r.get(9)?,
                    position_s: r.get(10)?,
                    watched: r.get(11)?,
                    height: r.get(12)?,
                    hdr: r.get(13)?,
                })
            })?
            .collect::<rusqlite::Result<_>>()?;
        detail.next_up = next_up(&episodes);
        for e in episodes {
            match detail.seasons.last_mut() {
                Some(s) if s.season == e.season => s.episodes.push(e),
                _ => detail.seasons.push(SeasonEntry {
                    season: e.season,
                    episodes: vec![e],
                }),
            }
        }
        Ok(Some(detail))
    }

    pub fn series_poster(&self, series_id: i64) -> Result<Option<PathBuf>> {
        self.series_art(series_id, "COALESCE(poster, provider_poster)", art::card)
    }

    pub fn series_hero(&self, series_id: i64) -> Result<Option<PathBuf>> {
        self.series_art(series_id, "COALESCE(fanart, provider_backdrop)", art::hero)
    }

    fn series_art(
        &self,
        id: i64,
        column: &str,
        make: fn(&dyn crate::vfs::Vfs, &Path, &Path) -> Result<PathBuf>,
    ) -> Result<Option<PathBuf>> {
        let src: Option<String> = self
            .db
            .lock()
            .query_row(
                &format!("SELECT {column} FROM series WHERE id = ?1"),
                [id],
                |r| r.get(0),
            )
            .optional()?
            .flatten();
        match src {
            Some(src) => make(&*self.vfs, Path::new(&src), &self.art_cache).map(Some),
            None => Ok(None),
        }
    }

    /// "Show — S01E05 · Title" for an episode, the film's title for a film.
    pub fn item_title(&self, item: Item) -> Result<String> {
        match item {
            Item::Movie(id) => self.movie_title(id),
            Item::File(id) => self.loose_title(id),
            Item::Episode(id) => {
                let conn = self.db.lock();
                let (series, season, episode, title): (String, Option<u32>, Option<u32>, Option<String>) = conn
                    .query_row(
                        "SELECT s.title, e.season, e.episode, e.title FROM episode e JOIN series s ON s.id = e.series_id
                         WHERE e.id = ?1",
                        [id],
                        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
                    )
                    .context("no such episode")?;
                let number = match (season, episode) {
                    (Some(s), Some(e)) => format!("S{s:02}E{e:02}"),
                    (None, Some(e)) => format!("{e}"),
                    _ => String::new(),
                };
                let mut out = series;
                for part in [Some(number).filter(|n| !n.is_empty()), title]
                    .into_iter()
                    .flatten()
                {
                    out.push_str(" · ");
                    out.push_str(&part);
                }
                Ok(out)
            }
        }
    }

    /// Present files, best first.
    pub fn item_files(&self, item: Item) -> Result<Vec<MovieFile>> {
        match item {
            Item::Movie(id) => self.movie_files(id),
            Item::File(id) => self.loose_files(id),
            Item::Episode(id) => {
                let conn = self.db.lock();
                let mut stmt = conn.prepare(
                    "SELECT id, path, edition, part, probe FROM file WHERE episode_id = ?1 AND missing = 0
                     ORDER BY height DESC NULLS LAST, hdr IS NULL, part",
                )?;
                let rows = stmt.query_map([id], |r| {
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
        }
    }

    pub fn item_playstate(&self, item: Item) -> Result<PlayState> {
        match item {
            Item::Movie(id) => self.playstate(id),
            Item::File(id) => self.loose_playstate(id),
            Item::Episode(id) => Ok(self
                .db
                .lock()
                .query_row(
                    "SELECT position_s, duration_s, watched, play_count FROM episode_playstate WHERE episode_id = ?1",
                    [id],
                    |r| Ok(PlayState { position_s: r.get(0)?, duration_s: r.get(1)?, watched: r.get(2)?, play_count: r.get(3)? }),
                )
                .optional()?
                .unwrap_or_default()),
        }
    }

    pub fn save_item_progress(
        &self,
        item: Item,
        position_s: f64,
        duration_s: Option<f64>,
    ) -> Result<()> {
        match item {
            Item::Movie(id) => self.save_progress(id, position_s, duration_s),
            Item::File(id) => self.save_loose_progress(id, position_s, duration_s),
            Item::Episode(id) => {
                self.db.lock().execute(
                    "INSERT INTO episode_playstate (episode_id, position_s, duration_s, last_played) VALUES (?1, ?2, ?3, ?4)
                     ON CONFLICT(episode_id) DO UPDATE SET position_s = excluded.position_s,
                         duration_s = COALESCE(excluded.duration_s, duration_s), last_played = excluded.last_played",
                    params![id, position_s, duration_s, now()],
                )?;
                Ok(())
            }
        }
    }

    pub fn set_item_watched(&self, item: Item, watched: bool) -> Result<()> {
        match item {
            Item::Movie(id) => self.set_watched(id, watched),
            Item::File(id) => self.set_loose_watched(id, watched),
            Item::Episode(id) => {
                let conn = self.db.lock();
                if watched {
                    conn.execute(
                        "INSERT INTO episode_playstate (episode_id, position_s, watched, play_count, last_played) VALUES (?1, 0, 1, 1, ?2)
                         ON CONFLICT(episode_id) DO UPDATE SET position_s = 0, watched = 1,
                             play_count = play_count + 1, last_played = excluded.last_played",
                        params![id, now()],
                    )?;
                } else {
                    conn.execute(
                        "UPDATE episode_playstate SET watched = 0 WHERE episode_id = ?1",
                        [id],
                    )?;
                }
                Ok(())
            }
        }
    }
}

/// What to play next: an episode in progress (resume it), else the first
/// unwatched one after the last watched (so rewatching an old episode does
/// not send you back), else the first unwatched, else the first. Specials
/// (season 0) only count when nothing else is left.
fn next_up(episodes: &[EpisodeEntry]) -> Option<i64> {
    const IN_PROGRESS_S: f64 = 30.0;
    let regular: Vec<&EpisodeEntry> = episodes.iter().filter(|e| e.season != Some(0)).collect();
    let pool = if regular.is_empty() {
        episodes.iter().collect()
    } else {
        regular
    };
    let last_watched = pool.iter().rposition(|e| e.watched);
    let after = last_watched.map_or(0, |i| i + 1);
    pool.iter()
        .find(|e| !e.watched && e.position_s >= IN_PROGRESS_S)
        .or_else(|| pool[after..].iter().find(|e| !e.watched))
        .or_else(|| pool.iter().find(|e| !e.watched))
        .or(pool.first())
        .map(|e| e.id)
}
