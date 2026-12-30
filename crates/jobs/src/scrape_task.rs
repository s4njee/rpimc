//! Works through the scrape queues: matches films on TMDB (after reading any
//! NFO beside them), fetches details and missing artwork, then ratings from
//! OMDb; series go to AniList (anime) or TMDB TV (shows, see
//! `series_scrape`). Providers pace themselves; this decides what to do with
//! failures.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use crate::Event;
use anyhow::Result;
use rpimc_library::{ArtKind, Job, Library, MovieMetadata, Origin, RatingEntry};
use rpimc_scrape::anilist::{AniList, TitleLanguage};
use rpimc_scrape::nfo::{LocalMovie, parse_movie_nfo};
use rpimc_scrape::omdb::Omdb;
use rpimc_scrape::score::decide;
use rpimc_scrape::tmdb::{MovieDetails, Tmdb};
use rpimc_scrape::{Http, ProviderError, image};
use tokio::sync::{Notify, broadcast};
use tracing::{info, warn};

pub struct Scraper {
    pub library: Arc<Library>,
    pub http: Arc<dyn Http>,
    /// Shared with the server, which searches it for manual matches.
    pub tmdb: Option<Arc<Tmdb>>,
    pub omdb: Option<Omdb>,
    /// Needs no key, so always on outside tests.
    pub anilist: Option<Arc<AniList>>,
    /// Which of an anime's titles to show.
    pub anime_titles: TitleLanguage,
    pub events: broadcast::Sender<Event>,
    /// Woken after scans and manual matches queue work.
    pub wake: Arc<Notify>,
}

/// Ratings older than this are fetched again.
const RATINGS_MAX_AGE_S: i64 = 30 * 24 * 3600;
/// Running shows are fetched again after this long.
const SHOW_MAX_AGE_S: i64 = 7 * 24 * 3600;
/// Longest wait between retries of a network failure.
const MAX_BACKOFF_S: i64 = 6 * 3600;

/// Which queue a job came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Queue {
    Films,
    Series,
}

enum Outcome {
    Done,
    /// Stop this provider for now (its key was refused).
    Disable(String),
    /// Leave the rest of this batch for later (rate limited).
    Pause,
}

pub(crate) async fn blocking<T: Send + 'static>(
    lib: &Arc<Library>,
    f: impl FnOnce(&Library) -> Result<T> + Send + 'static,
) -> Result<T> {
    let lib = lib.clone();
    tokio::task::spawn_blocking(move || f(&lib)).await?
}

impl Scraper {
    pub async fn run(mut self) {
        if self.tmdb.is_none() {
            info!("no TMDB key in secrets.toml: films keep their file names and local artwork");
        }
        // Titles in another language: every anime is matched again.
        let lang = self.anime_titles.as_str();
        let retitle = blocking(&self.library, move |l| {
            let before = l.state("anime_titles")?;
            if before.as_deref().is_some_and(|b| b != lang) {
                l.requeue_series("anilist")?;
            }
            l.set_state("anime_titles", lang)?;
            Ok(before.is_some_and(|b| b != lang))
        })
        .await;
        if let Ok(true) = retitle {
            info!(language = lang, "anime title language changed: re-titling");
        }
        let mut last_requeue = None::<tokio::time::Instant>;
        let mut last_airing = None::<tokio::time::Instant>;
        loop {
            if last_airing.is_none_or(|t| t.elapsed() > Duration::from_secs(3600)) {
                for provider in ["anilist", "tmdb"] {
                    if let Ok(n) =
                        blocking(&self.library, move |l| l.requeue_aired_series(provider)).await
                        && n > 0
                    {
                        info!(provider, series = n, "new episodes aired: refreshing");
                    }
                }
                if let Ok(n) =
                    blocking(&self.library, |l| l.requeue_running_shows(SHOW_MAX_AGE_S)).await
                    && n > 0
                {
                    info!(shows = n, "weekly refresh of running shows");
                }
                self.refresh_anime_map().await;
                last_airing = Some(tokio::time::Instant::now());
            }
            if self.omdb.is_some()
                && last_requeue.is_none_or(|t| t.elapsed() > Duration::from_secs(24 * 3600))
            {
                if let Ok(n) = blocking(&self.library, |l| {
                    l.requeue_stale_ratings(RATINGS_MAX_AGE_S)
                })
                .await
                    && n > 0
                {
                    info!(films = n, "ratings due for a refresh");
                }
                last_requeue = Some(tokio::time::Instant::now());
            }
            let worked = self.batch(Queue::Films, "local").await
                + self.batch(Queue::Films, "tmdb").await
                + self.batch(Queue::Films, "omdb").await
                + self.batch(Queue::Series, "local").await
                + self.batch(Queue::Series, "anilist").await
                + self.batch(Queue::Series, "tmdb").await;
            if worked == 0 {
                tokio::select! {
                    _ = self.wake.notified() => {}
                    _ = tokio::time::sleep(Duration::from_secs(60)) => {}
                }
            }
        }
    }

    /// Runs due jobs for one provider; returns how many it handled.
    async fn batch(&mut self, queue: Queue, provider: &'static str) -> usize {
        let enabled = match provider {
            "tmdb" => {
                if let Some(p) = &self.tmdb {
                    !p.is_paused().await
                } else {
                    false
                }
            }
            "anilist" => {
                if let Some(p) = &self.anilist {
                    !p.is_paused().await
                } else {
                    false
                }
            }
            "local" => true,
            _ => {
                if let Some(p) = &self.omdb {
                    !p.is_paused().await
                } else {
                    false
                }
            }
        };
        if !enabled {
            return 0;
        }
        let jobs = blocking(&self.library, move |l| match queue {
            Queue::Films => l.next_jobs(provider, 16),
            Queue::Series => l.next_series_jobs(provider, 16),
        })
        .await
        .unwrap_or_default();
        let mut handled = 0;
        for job in jobs {
            let result = match (queue, provider) {
                (Queue::Films, "local") => self.read_local_movie(job.movie_id).await,
                (Queue::Films, "tmdb") => self.match_film(job.movie_id).await,
                (Queue::Films, _) => self.fetch_ratings(job.movie_id).await,
                (Queue::Series, "local") => self.read_local(job.movie_id).await,
                (Queue::Series, "anilist") => self.match_anime(job.movie_id).await,
                (Queue::Series, _) => self.match_show(job.movie_id).await,
            };
            handled += 1;
            match self.settle(queue, provider, job, result).await {
                Outcome::Done => {}
                Outcome::Pause => break,
                Outcome::Disable(message) => {
                    warn!(provider, %message, "provider disabled until rpimc restarts");
                    let _ = self.events.send(Event::ProviderProblem {
                        provider: provider.into(),
                        message,
                    });
                    match provider {
                        "tmdb" => self.tmdb = None,
                        "anilist" => self.anilist = None,
                        _ => self.omdb = None,
                    }
                    break;
                }
            }
            let _ = self.events.send(Event::Library);
        }
        if handled > 0 {
            let pending = blocking(&self.library, move |l| match queue {
                Queue::Films => l.pending_jobs(provider),
                Queue::Series => l.pending_series_jobs(provider),
            })
            .await
            .unwrap_or(0);
            // The Movies page counts films still to match by "tmdb".
            let _ = self.events.send(Event::Matching {
                provider: match queue {
                    Queue::Films => provider.into(),
                    Queue::Series => format!("series:{provider}"),
                },
                pending,
            });
        }
        handled
    }

    /// Records a job's result and says whether to go on.
    async fn settle(
        &self,
        queue: Queue,
        provider: &'static str,
        job: Job,
        result: Result<(), ProviderError>,
    ) -> Outcome {
        let lib = &self.library;
        let id = job.id;
        let series = queue == Queue::Series;
        let retry = move |l: &Library, error: &str, delay: i64| {
            if series {
                l.series_job_retry(id, error, delay)
            } else {
                l.job_retry(id, error, delay)
            }
        };
        let stored = match result {
            Ok(()) => {
                blocking(lib, move |l| {
                    if series {
                        l.series_job_done(id)
                    } else {
                        l.job_done(id)
                    }
                })
                .await
            }
            Err(e @ ProviderError::Auth { .. }) => return Outcome::Disable(e.to_string()),
            Err(ProviderError::RateLimited { retry_after, .. }) => {
                let delay = retry_after.as_secs() as i64;
                let _ = blocking(lib, move |l| retry(l, "rate limited", delay)).await;
                return Outcome::Pause;
            }
            Err(e @ ProviderError::Transport(_)) => {
                let delay = (60i64 << job.attempts.min(10)).min(MAX_BACKOFF_S);
                warn!(provider, ?queue, id = job.movie_id, error = %e, retry_in_s = delay, "provider unreachable");
                let error = e.to_string();
                blocking(lib, move |l| retry(l, &error, delay)).await
            }
            Err(e) => {
                warn!(provider, ?queue, id = job.movie_id, error = %e, "giving up on this one");
                let error = e.to_string();
                blocking(lib, move |l| {
                    if series {
                        l.series_job_failed(id, &error)
                    } else {
                        l.job_failed(id, &error)
                    }
                })
                .await
            }
        };
        if let Err(e) = stored {
            warn!(error = %e, "recording a scrape job failed");
        }
        Outcome::Done
    }

    /// NFO first, then TMDB: by id when known, else search and score.
    async fn read_local_movie(&self, movie_id: i64) -> Result<(), ProviderError> {
        blocking(&self.library, move |l| {
            let query = l.match_query(movie_id)?;
            if let Some(local) = query
                .first_file
                .as_deref()
                .and_then(|path| read_nfo(l, path))
            {
                let id = l.apply_metadata(movie_id, &local_metadata(&local), Origin::Local)?;
                if local.tmdb_id.is_some() || local.imdb_id.is_some() {
                    l.enqueue(id, "tmdb")?;
                }
                if local.imdb_id.is_some() {
                    l.enqueue(id, "omdb")?;
                }
            }
            Ok(())
        })
        .await
        .map_err(|e| ProviderError::Bad(format!("library: {e:#}")))
    }

    async fn match_film(&self, movie_id: i64) -> Result<(), ProviderError> {
        let Some(tmdb) = &self.tmdb else {
            return Ok(());
        };
        let lib = &self.library;
        let local_err = |e: anyhow::Error| ProviderError::Bad(format!("library: {e:#}"));
        let mut query = blocking(lib, move |l| l.match_query(movie_id))
            .await
            .map_err(local_err)?;
        let mut movie_id = movie_id;

        let first_file = query.first_file.clone();
        let local = match first_file {
            Some(video) => blocking(lib, move |l| Ok(read_nfo(l, &video)))
                .await
                .map_err(local_err)?,
            None => None,
        };
        if let Some(local) = local {
            let meta = local_metadata(&local);
            movie_id = blocking(lib, move |l| {
                l.apply_metadata(movie_id, &meta, Origin::Local)
            })
            .await
            .map_err(local_err)?;
            query = blocking(lib, move |l| l.match_query(movie_id))
                .await
                .map_err(local_err)?;
        }

        let mut tmdb_id = query.tmdb_id;
        if tmdb_id.is_none()
            && let Some(imdb) = &query.imdb_id
        {
            tmdb_id = tmdb.find_by_imdb(imdb).await?;
        }
        if tmdb_id.is_none() {
            let candidates = tmdb.search_movie(&query.title, query.year).await?;
            match decide(&query.title, query.year, &candidates) {
                Some(i) => tmdb_id = Some(candidates[i].id),
                None => {
                    info!(movie_id, title = %query.title, year = ?query.year, candidates = candidates.len(), "no confident match");
                    return blocking(lib, move |l| l.set_unmatched(movie_id))
                        .await
                        .map_err(local_err);
                }
            }
        }
        let details = tmdb.movie(tmdb_id.unwrap_or_default()).await?;
        let meta = provider_metadata(&details);
        let movie_id = blocking(lib, move |l| {
            l.apply_metadata(movie_id, &meta, Origin::Provider)
        })
        .await
        .map_err(local_err)?;
        if let Some(vote) = details.vote_average {
            let rating = RatingEntry {
                source: "tmdb".into(),
                value: vote,
                max: 10.0,
                votes: Some(details.vote_count),
            };
            let _ = blocking(lib, move |l| l.set_ratings(movie_id, &[rating])).await;
        }
        self.download_art(movie_id, &details).await;
        if self.omdb.is_some() && details.imdb_id.is_some() {
            let _ = blocking(lib, move |l| l.enqueue(movie_id, "omdb")).await;
        }
        info!(movie_id, tmdb_id = details.id, title = %details.title, "matched");
        Ok(())
    }

    /// Fetches only what the film lacks: artwork beside the files wins.
    async fn download_art(&self, movie_id: i64, details: &MovieDetails) {
        let missing = match blocking(&self.library, move |l| l.missing_art(movie_id)).await {
            Ok(m) => m,
            Err(_) => return,
        };
        let wanted = [
            (
                missing.poster,
                ArtKind::Poster,
                details.poster.as_deref(),
                "w780",
            ),
            (
                missing.backdrop,
                ArtKind::Backdrop,
                details.backdrop.as_deref(),
                "original",
            ),
            (
                missing.logo,
                ArtKind::Logo,
                details.logo.as_deref(),
                "original",
            ),
        ];
        let store = self.library.art_store().join("tmdb");
        for (needed, kind, path, size) in wanted {
            let Some(path) = path.filter(|_| needed) else {
                continue;
            };
            match self
                .fetch_image(&Tmdb::image_url(path, size), &store, path)
                .await
            {
                Ok(file) => {
                    let _ = blocking(&self.library, move |l| {
                        l.set_provider_art(movie_id, kind, &file)
                    })
                    .await;
                }
                Err(e) => warn!(movie_id, ?kind, error = %e, "artwork download failed"),
            }
        }
    }

    async fn fetch_image(
        &self,
        url: &str,
        store: &Path,
        tmdb_path: &str,
    ) -> Result<PathBuf, String> {
        let name = image::file_name(tmdb_path)
            .filter(|n| tmdb_path.trim_start_matches('/') == *n)
            .ok_or_else(|| format!("unexpected image path {tmdb_path:?}"))?;
        image::fetch(&*self.http, url, store, name).await
    }

    async fn fetch_ratings(&self, movie_id: i64) -> Result<(), ProviderError> {
        let Some(omdb) = &self.omdb else {
            return Ok(());
        };
        let lib = &self.library;
        let query = blocking(lib, move |l| l.match_query(movie_id))
            .await
            .map_err(|e| ProviderError::Bad(format!("library: {e:#}")))?;
        let Some(imdb) = query.imdb_id else {
            return Ok(());
        };
        let limit = omdb.daily_limit;
        if let Some(retry_after) = blocking(lib, move |l| l.reserve_omdb_request(limit))
            .await
            .map_err(|e| ProviderError::Transport(format!("library: {e:#}")))?
        {
            return Err(omdb.pause_for_quota(Duration::from_secs(retry_after)).await);
        }
        let ratings: Vec<RatingEntry> = omdb
            .ratings(&imdb)
            .await?
            .into_iter()
            .map(|r| RatingEntry {
                source: r.source,
                value: r.value,
                max: r.max,
                votes: r.votes,
            })
            .collect();
        blocking(lib, move |l| l.set_ratings(movie_id, &ratings))
            .await
            .map_err(|e| ProviderError::Bad(format!("library: {e:#}")))
    }
}

/// The NFO beside `video` (`<stem>.nfo`, then `movie.nfo`), read through
/// the library's `Vfs`, so it works on a share a phone reads itself.
fn read_nfo(lib: &Library, video: &Path) -> Option<LocalMovie> {
    let vfs = lib.vfs();
    let parsed = nfo_candidates(video).into_iter().find_map(|path| {
        let bytes = vfs.read(&path).ok()?;
        let parsed = parse_movie_nfo(&String::from_utf8_lossy(&bytes));
        if parsed.is_none() {
            warn!(nfo = %path.display(), "ignoring an NFO that does not parse");
        }
        parsed
    });
    let tags = video
        .parent()
        .and_then(Path::file_name)
        .and_then(|folder| folder.to_str())
        .map(rpimc_scrape::local_series::folder_tags)
        .unwrap_or_default();
    if parsed.is_none() && tags.tmdb_id.is_none() && tags.imdb_id.is_none() {
        return None;
    }
    let mut local = parsed.unwrap_or_default();
    local.tmdb_id = local.tmdb_id.or(tags.tmdb_id);
    local.imdb_id = local.imdb_id.or(tags.imdb_id);
    Some(local)
}

/// Where a film's NFO may be, in order (as `rpimc_scrape::nfo::find_movie_nfo`).
fn nfo_candidates(video: &Path) -> Vec<PathBuf> {
    let mut out = vec![video.with_extension("nfo")];
    if let Some(dir) = video.parent() {
        out.push(dir.join("movie.nfo"));
    }
    out
}

pub fn local_metadata(l: &LocalMovie) -> MovieMetadata {
    MovieMetadata {
        tmdb_id: l.tmdb_id,
        imdb_id: l.imdb_id.clone(),
        title: l.title.clone(),
        original_title: l.original_title.clone(),
        year: l.year,
        overview: l.plot.clone(),
        tagline: l.tagline.clone(),
        runtime_min: l.runtime_min,
        genres: (!l.genres.is_empty()).then(|| l.genres.clone()),
        certification: l.certification.clone(),
        collection: l.collection.clone(),
        ..Default::default()
    }
}

pub fn provider_metadata(d: &MovieDetails) -> MovieMetadata {
    MovieMetadata {
        tmdb_id: Some(d.id),
        imdb_id: d.imdb_id.clone(),
        title: Some(d.title.clone()),
        original_title: Some(d.original_title.clone()),
        year: d.year,
        overview: Some(d.overview.clone()),
        tagline: Some(d.tagline.clone()),
        runtime_min: d.runtime_min,
        release_date: d.release_date.clone(),
        genres: Some(d.genres.clone()),
        certification: d.certification.clone(),
        collection: d.collection.clone(),
        directors: Some(d.directors.clone()),
        writers: Some(d.writers.clone()),
        cast: Some(
            d.cast
                .iter()
                .map(|c| (c.name.clone(), c.character.clone()))
                .collect(),
        ),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use rpimc_library::{SourceConfig, SourceKind};
    use rpimc_scrape::http::{BoxFuture, Request, Response};

    use super::*;

    /// TMDB as a few canned answers; records what was asked.
    struct FakeTmdb {
        search: &'static str,
        status: u16,
        asked: Mutex<Vec<String>>,
    }

    const HEAT: &str = r#"{"id": 949, "title": "Heat", "original_title": "Heat", "imdb_id": "tt0113277",
        "overview": "Provider plot", "runtime": 170, "release_date": "1995-12-15",
        "vote_average": 7.9, "vote_count": 7000, "genres": [{"name": "Crime"}],
        "poster_path": "/heat.jpg", "credits": {"cast": [{"name": "Al Pacino", "character": "Hanna"}],
        "crew": [{"name": "Michael Mann", "job": "Director"}]}}"#;

    const SEVERANCE_S2: &str = r#"{"episodes": [
        {"season_number": 2, "episode_number": 1, "name": "Hello, Ms. Cobel", "overview": "",
         "air_date": "2025-01-17", "still_path": "/s2e1.jpg", "runtime": 50}]}"#;
    const SPY: &str = r#"{"data": {"Page": {"media": [{"id": 140960, "format": "TV", "episodes": 12,
        "status": "FINISHED", "seasonYear": 2022, "startDate": {"year": 2022, "month": 4, "day": 9},
        "title": {"romaji": "SPY×FAMILY", "english": "SPY x FAMILY", "native": "SPY×FAMILY"},
        "synonyms": [], "coverImage": {"extraLarge": "https://s4.anilist.co/file/anilistcdn/media/anime/cover/large/bx140960.jpg"},
        "description": "A spy<br>needs a family.", "genres": ["Action", "Comedy"], "averageScore": 85,
        "popularity": 500000, "nextAiringEpisode": null,
        "relations": {"edges": [{"relationType": "SEQUEL", "node": {"id": 142838, "format": "TV", "type": "ANIME"}}]}}]}}}"#;
    /// The second cour, as `media(142838)` answers.
    const SPY_PART_2: &str = r#"{"data": {"Media": {"id": 142838, "format": "TV", "episodes": 13,
        "status": "FINISHED", "seasonYear": 2022, "startDate": {"year": 2022, "month": 10, "day": 1},
        "title": {"romaji": "SPY×FAMILY Part 2", "english": "SPY x FAMILY Cour 2"}, "synonyms": [],
        "coverImage": {}, "genres": [], "popularity": 300000, "relations": {"edges": []}}}}"#;
    const SPY_TV: &str = r#"{"id": 120089, "name": "SPY x FAMILY", "original_name": "SPY×FAMILY",
        "overview": "", "first_air_date": "2022-04-09", "backdrop_path": "/spy-bd.jpg",
        "seasons": [{"season_number": 1, "episode_count": 25}, {"season_number": 2, "episode_count": 12}]}"#;
    const SPY_S1: &str = r#"{"episodes": [
        {"season_number": 1, "episode_number": 1, "name": "Operation Strix", "overview": "Twilight.",
         "air_date": "2022-04-09", "still_path": "/spy1.jpg", "runtime": 24},
        {"season_number": 1, "episode_number": 2, "name": "Secure a Wife", "overview": "",
         "air_date": "2022-04-16", "still_path": "/spy2.jpg", "runtime": 24},
        {"season_number": 1, "episode_number": 13, "name": "Project Apple", "overview": "",
         "air_date": "2022-10-01", "still_path": "/spy13.jpg", "runtime": 24}]}"#;
    const SEVERANCE_SEARCH: &str = r#"{"results": [{"id": 95396, "name": "Severance",
        "original_name": "Severance", "first_air_date": "2022-02-17", "popularity": 90}]}"#;
    const SEVERANCE: &str = r#"{"id": 95396, "name": "Severance", "original_name": "Severance",
        "overview": "Mark leads a team.", "first_air_date": "2022-02-17", "status": "Returning Series",
        "vote_average": 8.4, "vote_count": 2000, "genres": [{"name": "Drama"}], "poster_path": "/sev.jpg",
        "seasons": [{"season_number": 1, "episode_count": 9}, {"season_number": 2, "episode_count": 10}],
        "next_episode_to_air": {"season_number": 3, "episode_number": 1, "air_date": "2099-01-30"},
        "external_ids": {"imdb_id": "tt11280740"}}"#;
    const SEVERANCE_S1: &str = r#"{"episodes": [
        {"season_number": 1, "episode_number": 1, "name": "Good News About Hell", "overview": "Mark.",
         "air_date": "2022-02-17", "still_path": "/s1e1.jpg", "runtime": 57},
        {"season_number": 1, "episode_number": 2, "name": "Episode 2", "overview": ""}]}"#;

    impl Http for FakeTmdb {
        fn get(&self, req: Request) -> BoxFuture<'_, Result<Response, String>> {
            self.asked.lock().unwrap().push(req.url.clone());
            let ok = |body: Vec<u8>| {
                Ok(Response {
                    status: self.status,
                    retry_after: None,
                    body,
                })
            };
            let res = if req.url.contains("image.tmdb.org") || req.url.contains("anilist.co/file") {
                let mut jpeg = Vec::new();
                ::image::RgbImage::from_pixel(300, 450, ::image::Rgb([90, 20, 20]))
                    .write_to(
                        &mut std::io::Cursor::new(&mut jpeg),
                        ::image::ImageFormat::Jpeg,
                    )
                    .unwrap();
                ok(jpeg)
            } else if req.url.contains("/search/movie") {
                ok(self.search.as_bytes().to_vec())
            } else if req.url.contains("/movie/949") {
                ok(HEAT.as_bytes().to_vec())
            } else if req.url.contains("graphql.anilist.co") {
                let body = req.body.as_deref().unwrap_or("");
                ok(if body.contains("\"id\":142838") {
                    SPY_PART_2
                } else {
                    SPY
                }
                .as_bytes()
                .to_vec())
            } else if req.url.contains("/tv/120089/season/1") {
                ok(SPY_S1.as_bytes().to_vec())
            } else if req.url.contains("/tv/120089") {
                ok(SPY_TV.as_bytes().to_vec())
            } else if req.url.contains("/search/tv") {
                ok(SEVERANCE_SEARCH.as_bytes().to_vec())
            } else if req.url.contains("/tv/95396/season/2") {
                ok(SEVERANCE_S2.as_bytes().to_vec())
            } else if req.url.contains("/tv/95396/season/1") {
                ok(SEVERANCE_S1.as_bytes().to_vec())
            } else if req.url.contains("/tv/95396") {
                ok(SEVERANCE.as_bytes().to_vec())
            } else {
                Ok(Response {
                    status: 404,
                    retry_after: None,
                    body: b"{}".to_vec(),
                })
            };
            Box::pin(async move { res })
        }
    }

    struct Setup {
        dir: PathBuf,
        library: Arc<Library>,
        http: Arc<FakeTmdb>,
        events: broadcast::Receiver<Event>,
        scraper: Scraper,
    }

    impl Drop for Setup {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    fn setup(name: &str, search: &'static str, status: u16, nfo: Option<&str>) -> Setup {
        let dir = std::env::temp_dir().join(format!("rpimc-scrape-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let films = dir.join("films/Heat (1995)");
        std::fs::create_dir_all(&films).unwrap();
        std::fs::write(films.join("Heat (1995).mkv"), b"h").unwrap();
        if let Some(nfo) = nfo {
            std::fs::write(films.join("movie.nfo"), nfo).unwrap();
        }
        let library = Arc::new(Library::open_in_memory(dir.join("art")).unwrap());
        let sources = library
            .sync_sources(&[SourceConfig {
                name: "Films".into(),
                path: dir.join("films"),
                kind: SourceKind::Movies,
            }])
            .unwrap();
        library.scan(&sources[0], |_| {}).unwrap();
        let http = Arc::new(FakeTmdb {
            search,
            status,
            asked: Mutex::default(),
        });
        let (tx, events) = broadcast::channel(64);
        let scraper = Scraper {
            library: library.clone(),
            http: http.clone(),
            tmdb: Some(Arc::new(Tmdb::new(http.clone(), "eyJtest", "en-US", "US"))),
            omdb: None,
            anilist: Some(Arc::new(AniList::new(http.clone()))),
            anime_titles: TitleLanguage::English,
            events: tx,
            wake: Default::default(),
        };
        Setup {
            dir,
            library,
            http,
            events,
            scraper,
        }
    }

    const FOUND: &str = r#"{"results": [{"id": 949, "title": "Heat", "original_title": "Heat",
        "release_date": "1995-12-15", "popularity": 40}]}"#;

    #[tokio::test]
    async fn search_match_fills_details_and_downloads_art() {
        let mut s = setup("match", FOUND, 200, None);
        assert_eq!(s.scraper.batch(Queue::Films, "tmdb").await, 1);
        let card = s.library.movies().unwrap().remove(0);
        assert_eq!(card.match_state, "matched");
        assert!(card.has_poster, "downloaded poster");
        let d = s.library.movie_detail(card.id).unwrap().unwrap();
        assert_eq!((d.tmdb_id, d.runtime_min), (Some(949), Some(170)));
        assert_eq!(d.directors, ["Michael Mann"]);
        assert_eq!(d.ratings[0].source, "tmdb");
        assert!(s.library.card_poster(card.id).unwrap().is_some());
        assert_eq!(s.library.pending_jobs("tmdb").unwrap(), 0);
        let mut saw_matching = false;
        while let Ok(e) = s.events.try_recv() {
            saw_matching |= matches!(e, Event::Matching { pending: 0, .. });
        }
        assert!(saw_matching);
    }

    #[tokio::test]
    async fn an_nfo_with_an_id_skips_the_search_and_keeps_its_plot() {
        let nfo = "<movie><plot>My plot</plot><uniqueid type=\"tmdb\">949</uniqueid></movie>";
        let mut s = setup("nfo", FOUND, 200, Some(nfo));
        s.scraper.batch(Queue::Films, "tmdb").await;
        assert!(
            !s.http
                .asked
                .lock()
                .unwrap()
                .iter()
                .any(|u| u.contains("/search/"))
        );
        let id = s.library.movies().unwrap()[0].id;
        let d = s.library.movie_detail(id).unwrap().unwrap();
        assert_eq!(d.overview.as_deref(), Some("My plot"));
        assert_eq!(d.runtime_min, Some(170));
    }

    #[tokio::test]
    async fn weak_results_leave_the_film_unmatched() {
        let other = r#"{"results": [{"id": 5, "title": "Heathers", "release_date": "1989-03-31", "popularity": 9}]}"#;
        let mut s = setup("unmatched", other, 200, None);
        s.scraper.batch(Queue::Films, "tmdb").await;
        let card = s.library.movies().unwrap().remove(0);
        assert_eq!(card.match_state, "unmatched");
        assert!(
            !s.http
                .asked
                .lock()
                .unwrap()
                .iter()
                .any(|u| u.contains("/movie/5"))
        );
    }

    #[tokio::test]
    async fn a_refused_key_disables_tmdb_and_keeps_the_job() {
        let mut s = setup("auth", FOUND, 401, None);
        s.scraper.batch(Queue::Films, "tmdb").await;
        assert!(s.scraper.tmdb.is_none());
        assert_eq!(s.library.pending_jobs("tmdb").unwrap(), 1);
        let mut problem = None;
        while let Ok(e) = s.events.try_recv() {
            if let Event::ProviderProblem { message, .. } = e {
                problem = Some(message);
            }
        }
        assert_eq!(problem.as_deref(), Some("TMDB refused the API key"));

        // Restarting rebuilds the client with the saved key. The same queue
        // entry can then match without rescanning or adding the film again.
        let replacement = Arc::new(FakeTmdb {
            search: FOUND,
            status: 200,
            asked: Default::default(),
        });
        s.scraper.http = replacement.clone();
        s.scraper.tmdb = Some(Arc::new(Tmdb::new(
            replacement,
            "replacement",
            "en-US",
            "US",
        )));
        assert_eq!(s.scraper.batch(Queue::Films, "tmdb").await, 1);
        assert_eq!(s.library.pending_jobs("tmdb").unwrap(), 0);
        assert_eq!(s.library.movies().unwrap()[0].match_state, "matched");
    }

    /// A shows and an anime source beside the films, scanned.
    fn add_series(s: &Setup) -> (i64, i64) {
        let shows = s.dir.join("shows/Severance/Season 1");
        let anime = s.dir.join("anime/[SubsPlease] Spy x Family (01-12)");
        std::fs::create_dir_all(&shows).unwrap();
        std::fs::create_dir_all(&anime).unwrap();
        std::fs::write(shows.join("Severance.S01E01.mkv"), b"1").unwrap();
        std::fs::write(shows.join("Severance.S01E02.mkv"), b"2").unwrap();
        std::fs::write(
            anime.join("[SubsPlease] Spy x Family - 01 (1080p).mkv"),
            b"a",
        )
        .unwrap();
        let sources = s
            .library
            .sync_sources(&[
                SourceConfig {
                    name: "Films".into(),
                    path: s.dir.join("films"),
                    kind: SourceKind::Movies,
                },
                SourceConfig {
                    name: "Shows".into(),
                    path: s.dir.join("shows"),
                    kind: SourceKind::Shows,
                },
                SourceConfig {
                    name: "Anime".into(),
                    path: s.dir.join("anime"),
                    kind: SourceKind::Anime,
                },
            ])
            .unwrap();
        for source in sources.iter().filter(|s| s.kind != SourceKind::Movies) {
            s.library.scan(source, |_| {}).unwrap();
        }
        (
            s.library.series_cards(SourceKind::Shows).unwrap()[0].id,
            s.library.series_cards(SourceKind::Anime).unwrap()[0].id,
        )
    }

    #[tokio::test]
    async fn anime_matches_on_anilist_with_its_cover() {
        let mut s = setup("anilist", FOUND, 200, None);
        let (_, spy) = add_series(&s);
        assert_eq!(s.scraper.batch(Queue::Series, "anilist").await, 1);
        let d = s.library.series_detail(spy).unwrap().unwrap();
        assert_eq!(
            (
                d.card.title.as_str(),
                d.card.match_state.as_str(),
                d.anilist_id
            ),
            ("SPY x FAMILY", "matched", Some(140960))
        );
        assert_eq!(
            (d.status.as_deref(), d.score, d.card.format.as_deref()),
            (Some("Ended"), Some(8.5), Some("TV"))
        );
        assert_eq!(d.overview.as_deref(), Some("A spy needs a family."));
        assert!(d.card.has_poster, "AniList cover downloaded");
        assert!(s.library.series_poster(spy).unwrap().is_some());
        assert_eq!(s.library.pending_series_jobs("anilist").unwrap(), 0);
    }

    #[tokio::test]
    async fn shows_match_on_tmdb_and_fill_the_seasons_on_disk() {
        let mut s = setup("tmdb-tv", FOUND, 200, None);
        let (sev, _) = add_series(&s);
        assert_eq!(s.scraper.batch(Queue::Series, "tmdb").await, 1);
        let d = s.library.series_detail(sev).unwrap().unwrap();
        assert_eq!(
            (d.tmdb_id, d.score, d.card.match_state.as_str()),
            (Some(95396), Some(8.4), "matched")
        );
        let eps = &d.seasons[0].episodes;
        assert_eq!(eps[0].title.as_deref(), Some("Good News About Hell"));
        assert_eq!(eps[1].title, None, "TMDB's placeholder name is dropped");
        assert!(eps[0].has_still && !eps[1].has_still);
        let asked = s.http.asked.lock().unwrap().clone();
        assert!(asked.iter().any(|u| u.contains("/tv/95396/season/1")));
        assert!(
            !asked.iter().any(|u| u.contains("/season/2")),
            "only seasons on disk"
        );
        assert!(
            !asked.iter().any(|u| u.contains("s1e1.jpg")),
            "stills wait to be shown"
        );
        assert_eq!(
            (d.next_episode, d.next_airing_at),
            (Some(1), Some(4_073_414_400))
        );
        // Still running: due again after a week (here, at once).
        assert_eq!(s.library.requeue_running_shows(-10).unwrap(), 1);
    }

    #[tokio::test]
    async fn absolute_anime_episodes_fold_and_take_tmdb_titles_through_the_chain() {
        let mut s = setup("anime-map", FOUND, 200, None);
        let dir = s.dir.join("anime/Spy x Family");
        std::fs::create_dir_all(dir.join("Season 1")).unwrap();
        std::fs::write(dir.join("Spy x Family - 01.mkv"), b"a1").unwrap();
        std::fs::write(dir.join("Spy x Family - 13.mkv"), b"a13").unwrap();
        std::fs::write(dir.join("Season 1/Spy x Family S01E01.mkv"), b"s1e1").unwrap();
        // A spin-off's "02" in a subfolder is not S01E02.
        std::fs::create_dir_all(dir.join("Spy x Family Code White")).unwrap();
        std::fs::write(dir.join("Season 1/Spy x Family S01E02.mkv"), b"s1e2").unwrap();
        std::fs::write(
            dir.join("Spy x Family Code White/Spy x Family Code White - 02.mkv"),
            b"cw2",
        )
        .unwrap();
        let sources = s
            .library
            .sync_sources(&[
                SourceConfig {
                    name: "Films".into(),
                    path: s.dir.join("films"),
                    kind: SourceKind::Movies,
                },
                SourceConfig {
                    name: "Anime".into(),
                    path: s.dir.join("anime"),
                    kind: SourceKind::Anime,
                },
            ])
            .unwrap();
        let anime = sources
            .iter()
            .find(|x| x.kind == SourceKind::Anime)
            .unwrap();
        s.library.scan(anime, |_| {}).unwrap();
        s.library
            .replace_anime_map(&[
                (140960, Some(120089), None, Some(1), None),
                (142838, Some(120089), None, Some(1), None),
            ])
            .unwrap();
        let id = s.library.series_cards(SourceKind::Anime).unwrap()[0].id;
        assert_eq!(s.library.series_episodes(id).unwrap().len(), 5);

        // AniList: the match, then the second cour for episode 13.
        assert_eq!(s.scraper.batch(Queue::Series, "anilist").await, 1);
        let eps = s.library.series_episodes(id).unwrap();
        assert_eq!(
            eps.len(),
            4,
            "only absolute 01 folded, into S01E01: {eps:?}"
        );
        assert!(
            eps.iter().any(|e| e.1.is_none() && e.2 == Some(2)),
            "the spin-off's 02 stays apart"
        );
        let s1e1 = eps.iter().find(|e| e.1 == Some(1)).unwrap().0;
        assert_eq!(
            s.library
                .item_files(rpimc_library::Item::Episode(s1e1))
                .unwrap()
                .len(),
            2
        );
        let chain = s.library.series_chain(id).unwrap().unwrap();
        assert!(chain.contains("142838"), "{chain}");

        // TMDB: absolute 13 is S01E13 (the second cour, offset 12).
        assert_eq!(s.scraper.batch(Queue::Series, "tmdb").await, 1);
        let d = s.library.series_detail(id).unwrap().unwrap();
        let titles: Vec<_> = d
            .seasons
            .iter()
            .flat_map(|x| &x.episodes)
            .map(|e| e.title.clone())
            .collect();
        assert!(
            titles.contains(&Some("Operation Strix".into())),
            "{titles:?}"
        );
        assert!(titles.contains(&Some("Project Apple".into())), "{titles:?}");
        assert!(d.has_backdrop, "TMDB backdrop for anime");
        let ep = |season: Option<u32>, n: u32| {
            d.seasons
                .iter()
                .flat_map(|x| &x.episodes)
                .find(|e| e.season == season && e.episode == Some(n))
                .unwrap()
                .title
                .clone()
        };
        assert_eq!(ep(Some(1), 2), Some("Secure a Wife".into()));
        assert_eq!(ep(None, 2), None, "the spin-off's 02 stays undescribed");
    }

    /// A shows source holding one folder, scanned; returns the series id.
    fn one_show(s: &Setup, folder: &str, files: &[&str], series_json: &str) -> i64 {
        let dir = s.dir.join("shows").join(folder);
        std::fs::create_dir_all(&dir).unwrap();
        for f in files {
            std::fs::write(dir.join(f), f.as_bytes()).unwrap();
        }
        std::fs::write(dir.join("series.json"), series_json).unwrap();
        let sources = s
            .library
            .sync_sources(&[
                SourceConfig {
                    name: "Films".into(),
                    path: s.dir.join("films"),
                    kind: SourceKind::Movies,
                },
                SourceConfig {
                    name: "Shows".into(),
                    path: s.dir.join("shows"),
                    kind: SourceKind::Shows,
                },
            ])
            .unwrap();
        let shows = sources
            .iter()
            .find(|x| x.kind == SourceKind::Shows)
            .unwrap();
        s.library.scan(shows, |_| {}).unwrap();
        s.library.series_cards(SourceKind::Shows).unwrap()[0].id
    }

    #[tokio::test]
    async fn a_series_json_pins_the_show_and_its_title() {
        let mut s = setup("series-json", FOUND, 200, None);
        let id = one_show(
            &s,
            "Sev",
            &["Sev.S01E01.mkv"],
            r#"{"title": "Severance (mine)", "tmdb_id": 95396}"#,
        );
        assert_eq!(s.scraper.batch(Queue::Series, "tmdb").await, 1);
        let d = s.library.series_detail(id).unwrap().unwrap();
        assert_eq!(
            (d.card.title.as_str(), d.tmdb_id),
            ("Severance (mine)", Some(95396))
        );
        assert_eq!(
            d.seasons[0].episodes[0].title.as_deref(),
            Some("Good News About Hell")
        );
        let asked = s.http.asked.lock().unwrap().clone();
        assert!(
            !asked.iter().any(|u| u.contains("/search/tv")),
            "no search: {asked:?}"
        );
    }

    #[tokio::test]
    async fn absolute_numbering_counts_through_tmdb_seasons() {
        let mut s = setup("series-absolute", FOUND, 200, None);
        let id = one_show(
            &s,
            "Severance",
            &["Severance - 01.mkv", "Severance - 10.mkv"],
            r#"{"numbering": "absolute", "tmdb_id": 95396}"#,
        );
        assert_eq!(s.scraper.batch(Queue::Series, "tmdb").await, 1);
        let d = s.library.series_detail(id).unwrap().unwrap();
        let titles: Vec<_> = d.seasons[0]
            .episodes
            .iter()
            .map(|e| (e.episode, e.title.clone()))
            .collect();
        // Season 1 has nine episodes: the tenth is S02E01.
        assert_eq!(
            titles,
            [
                (Some(1), Some("Good News About Hell".into())),
                (Some(10), Some("Hello, Ms. Cobel".into()))
            ]
        );
    }

    #[tokio::test]
    async fn the_owners_files_apply_without_a_provider_and_stay() {
        let mut s = setup("local-job", FOUND, 200, None);
        let id = one_show(
            &s,
            "Sev",
            &["Sev.S01E01.mkv", "Sev.S01E02.mkv"],
            r#"{"title": "Severance (mine)", "tmdb_id": 95396}"#,
        );
        std::fs::write(
            s.dir.join("shows/Sev/Sev.S01E01.nfo"),
            "<episodedetails><title>My own title</title><plot>Mine.</plot></episodedetails>",
        )
        .unwrap();
        // No provider at all: the local job still reads the owner's files.
        let tmdb = s.scraper.tmdb.take();
        assert_eq!(s.scraper.batch(Queue::Series, "tmdb").await, 0);
        assert_eq!(s.scraper.batch(Queue::Series, "local").await, 1);
        let d = s.library.series_detail(id).unwrap().unwrap();
        assert_eq!(d.card.title, "Severance (mine)");
        assert_eq!(
            d.seasons[0].episodes[0].title.as_deref(),
            Some("My own title")
        );

        // TMDB later fills what the owner left out and nothing else.
        s.scraper.tmdb = tmdb;
        assert_eq!(s.scraper.batch(Queue::Series, "tmdb").await, 1);
        let d = s.library.series_detail(id).unwrap().unwrap();
        let eps = &d.seasons[0].episodes;
        assert_eq!(d.card.title, "Severance (mine)");
        assert_eq!(
            (eps[0].title.as_deref(), eps[0].overview.as_deref()),
            (Some("My own title"), Some("Mine."))
        );
        assert!(eps[0].has_still, "the still still comes from TMDB");
    }
}
