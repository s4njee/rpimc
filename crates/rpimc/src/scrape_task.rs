//! Works through the scrape queue: matches films on TMDB (after reading any
//! NFO beside them), fetches details and missing artwork, then ratings from
//! OMDb. Providers pace themselves; this decides what to do with failures.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use rpimc_library::{ArtKind, Job, Library, MovieMetadata, Origin, RatingEntry};
use rpimc_scrape::nfo::{LocalMovie, find_movie_nfo, parse_movie_nfo};
use rpimc_scrape::omdb::Omdb;
use rpimc_scrape::score::decide;
use rpimc_scrape::tmdb::{MovieDetails, Tmdb};
use rpimc_scrape::{Http, ProviderError};
use rpimc_server::Event;
use tokio::sync::{Notify, broadcast};
use tracing::{info, warn};

pub struct Scraper {
    pub library: Arc<Library>,
    pub http: Arc<dyn Http>,
    /// Shared with the server, which searches it for manual matches.
    pub tmdb: Option<Arc<Tmdb>>,
    pub omdb: Option<Omdb>,
    pub events: broadcast::Sender<Event>,
    /// Woken after scans and manual matches queue work.
    pub wake: Arc<Notify>,
}

/// Ratings older than this are fetched again.
const RATINGS_MAX_AGE_S: i64 = 30 * 24 * 3600;
/// Longest wait between retries of a network failure.
const MAX_BACKOFF_S: i64 = 6 * 3600;

enum Outcome {
    Done,
    /// Stop this provider for now (its key was refused).
    Disable(String),
    /// Leave the rest of this batch for later (rate limited).
    Pause,
}

async fn blocking<T: Send + 'static>(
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
        let mut last_requeue = None::<tokio::time::Instant>;
        loop {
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
            let worked = self.batch("tmdb").await + self.batch("omdb").await;
            if worked == 0 {
                tokio::select! {
                    _ = self.wake.notified() => {}
                    _ = tokio::time::sleep(Duration::from_secs(60)) => {}
                }
            }
        }
    }

    /// Runs due jobs for one provider; returns how many it handled.
    async fn batch(&mut self, provider: &'static str) -> usize {
        let enabled = match provider {
            "tmdb" => self.tmdb.is_some(),
            _ => self.omdb.is_some(),
        };
        if !enabled {
            return 0;
        }
        let jobs = blocking(&self.library, move |l| l.next_jobs(provider, 16))
            .await
            .unwrap_or_default();
        let mut handled = 0;
        for job in jobs {
            let result = match provider {
                "tmdb" => self.match_film(job.movie_id).await,
                _ => self.fetch_ratings(job.movie_id).await,
            };
            handled += 1;
            match self.settle(provider, job, result).await {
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
                        _ => self.omdb = None,
                    }
                    break;
                }
            }
            let _ = self.events.send(Event::Library);
        }
        if handled > 0 {
            let pending = blocking(&self.library, move |l| l.pending_jobs(provider))
                .await
                .unwrap_or(0);
            let _ = self.events.send(Event::Matching {
                provider: provider.into(),
                pending,
            });
        }
        handled
    }

    /// Records a job's result and says whether to go on.
    async fn settle(
        &self,
        provider: &'static str,
        job: Job,
        result: Result<(), ProviderError>,
    ) -> Outcome {
        let lib = &self.library;
        let id = job.id;
        let stored = match result {
            Ok(()) => blocking(lib, move |l| l.job_done(id)).await,
            Err(e @ ProviderError::Auth { .. }) => return Outcome::Disable(e.to_string()),
            Err(ProviderError::RateLimited { retry_after, .. }) => {
                let delay = retry_after.as_secs() as i64;
                let _ = blocking(lib, move |l| l.job_retry(id, "rate limited", delay)).await;
                return Outcome::Pause;
            }
            Err(e @ ProviderError::Transport(_)) => {
                let delay = (60i64 << job.attempts.min(10)).min(MAX_BACKOFF_S);
                warn!(provider, movie_id = job.movie_id, error = %e, retry_in_s = delay, "provider unreachable");
                let error = e.to_string();
                blocking(lib, move |l| l.job_retry(id, &error, delay)).await
            }
            Err(e) => {
                warn!(provider, movie_id = job.movie_id, error = %e, "giving up on this film");
                let error = e.to_string();
                blocking(lib, move |l| l.job_failed(id, &error)).await
            }
        };
        if let Err(e) = stored {
            warn!(error = %e, "recording a scrape job failed");
        }
        Outcome::Done
    }

    /// NFO first, then TMDB: by id when known, else search and score.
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

        if let Some(local) = query.first_file.as_deref().and_then(read_nfo) {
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
        let name = tmdb_path.trim_start_matches('/');
        if name.is_empty() || name.contains('/') || name.starts_with('.') {
            return Err(format!("unexpected image path {tmdb_path:?}"));
        }
        let file = store.join(name);
        if file.is_file() {
            return Ok(file);
        }
        let res = self
            .http
            .get(rpimc_scrape::http::Request {
                url: url.to_owned(),
                headers: vec![],
            })
            .await?;
        if res.status != 200 || res.body.is_empty() {
            return Err(format!("{url} answered {}", res.status));
        }
        tokio::fs::create_dir_all(store)
            .await
            .map_err(|e| e.to_string())?;
        let tmp = file.with_extension("part");
        tokio::fs::write(&tmp, &res.body)
            .await
            .map_err(|e| e.to_string())?;
        tokio::fs::rename(&tmp, &file)
            .await
            .map_err(|e| e.to_string())?;
        Ok(file)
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

fn read_nfo(video: &Path) -> Option<LocalMovie> {
    let path = find_movie_nfo(video)?;
    let text = std::fs::read_to_string(&path).ok()?;
    let parsed = parse_movie_nfo(&text);
    if parsed.is_none() {
        warn!(nfo = %path.display(), "ignoring an NFO that does not parse");
    }
    parsed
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
            let res = if req.url.contains("image.tmdb.org") {
                let mut jpeg = Vec::new();
                image::RgbImage::from_pixel(300, 450, image::Rgb([90, 20, 20]))
                    .write_to(
                        &mut std::io::Cursor::new(&mut jpeg),
                        image::ImageFormat::Jpeg,
                    )
                    .unwrap();
                ok(jpeg)
            } else if req.url.contains("/search/movie") {
                ok(self.search.as_bytes().to_vec())
            } else if req.url.contains("/movie/949") {
                ok(HEAT.as_bytes().to_vec())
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
        assert_eq!(s.scraper.batch("tmdb").await, 1);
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
        s.scraper.batch("tmdb").await;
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
        s.scraper.batch("tmdb").await;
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
        s.scraper.batch("tmdb").await;
        assert!(s.scraper.tmdb.is_none());
        assert_eq!(s.library.pending_jobs("tmdb").unwrap(), 1);
        let mut problem = None;
        while let Ok(e) = s.events.try_recv() {
            if let Event::ProviderProblem { message, .. } = e {
                problem = Some(message);
            }
        }
        assert_eq!(problem.as_deref(), Some("TMDB refused the API key"));
    }
}
