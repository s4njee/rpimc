//! Series matching: anime on AniList, TV shows on TMDB (series, then the
//! seasons on disk for episode titles, plots and stills).

use rpimc_library::{ArtKind, EpisodeMetadata, Origin, SeriesMetadata, SourceKind};
use rpimc_scrape::anilist::Media;
use rpimc_scrape::score::decide;
use rpimc_scrape::tmdb::{TvDetails, TvEpisode};
use rpimc_scrape::{ProviderError, image};
use tracing::{info, warn};

use crate::scrape_task::{Scraper, blocking};

/// Daily shows name episodes by date; looking those up reads every season,
/// newest first, up to this many.
const MAX_DATED_SEASONS: usize = 40;
/// More episodes than this and a series is not an anime film (some films
/// come in parts).
const FILM_MAX_FILES: u32 = 3;

fn local_err(e: anyhow::Error) -> ProviderError {
    ProviderError::Bad(format!("library: {e:#}"))
}

impl Scraper {
    pub(crate) async fn match_anime(&self, series_id: i64) -> Result<(), ProviderError> {
        let Some(anilist) = &self.anilist else {
            return Ok(());
        };
        let lib = &self.library;
        let query = blocking(lib, move |l| l.series_query(series_id))
            .await
            .map_err(local_err)?;
        let media = match query.anilist_id {
            Some(id) => anilist.media(id).await?,
            None => {
                let mut found = anilist.search(&query.title).await?;
                // AniList finds nothing for "Erased - Boku dake ga Inai
                // Machi"; its first half finds the entry `decide` checks
                // both halves against.
                if found.is_empty()
                    && let Some((first, _)) = query.title.split_once(" - ")
                {
                    found = anilist.search(first).await?;
                }
                // A folder of episodes is not the film of the same name
                // ("Little Witch Academia" S01 is not the 2013 short).
                if query.episodes > FILM_MAX_FILES {
                    found.retain(|m| !m.is_film());
                }
                match rpimc_scrape::anilist::decide(&query.title, query.year, &found) {
                    Some(i) => found.swap_remove(i),
                    None => {
                        info!(series_id, title = %query.title, year = ?query.year, candidates = found.len(), "no confident AniList match");
                        return blocking(lib, move |l| l.set_series_unmatched(series_id))
                            .await
                            .map_err(local_err);
                    }
                }
            }
        };
        let meta = anime_metadata(&media, self.prefer_english);
        // Another folder of the same show may have taken this one in.
        let series_id = blocking(lib, move |l| {
            l.apply_series_metadata(series_id, &meta, Origin::Provider)
        })
        .await
        .map_err(local_err)?;
        // AniList banners are wide strips (about 1900×400): cropped to fill
        // the 16:9 backdrop they blur, so only the cover is used.
        if let Some(cover) = &media.cover {
            self.series_art(series_id, ArtKind::Poster, "anilist", cover, cover)
                .await;
        }
        info!(series_id, anilist_id = media.id, title = %media.title(self.prefer_english), format = ?media.format, "matched on AniList");
        self.map_anime(series_id, &media).await
    }

    pub(crate) async fn match_show(&self, series_id: i64) -> Result<(), ProviderError> {
        let Some(tmdb) = &self.tmdb else {
            return Ok(());
        };
        let lib = &self.library;
        let query = blocking(lib, move |l| l.series_query(series_id))
            .await
            .map_err(local_err)?;
        // Anime is matched on AniList; TMDB only describes its episodes.
        if query.kind == SourceKind::Anime {
            return self.anime_episodes(series_id).await;
        }
        let tmdb_id = match query.tmdb_id {
            Some(id) => id,
            None => {
                let candidates = tmdb.search_tv(&query.title, query.year).await?;
                match decide(&query.title, query.year, &candidates) {
                    Some(i) => candidates[i].id,
                    None => {
                        info!(series_id, title = %query.title, year = ?query.year, candidates = candidates.len(), "no confident TMDB match");
                        return blocking(lib, move |l| l.set_series_unmatched(series_id))
                            .await
                            .map_err(local_err);
                    }
                }
            }
        };
        let details = tmdb.tv(tmdb_id).await?;
        let meta = show_metadata(&details);
        // Another folder of the same show may have taken this one in.
        let series_id = blocking(lib, move |l| {
            l.apply_series_metadata(series_id, &meta, Origin::Provider)
        })
        .await
        .map_err(local_err)?;
        // A merge brings the other folder's seasons.
        let query = blocking(lib, move |l| l.series_query(series_id))
            .await
            .map_err(local_err)?;

        let listed: Vec<u32> = details.seasons.iter().map(|s| s.0).collect();
        let wanted: Vec<u32> = if query.dated {
            listed
                .iter()
                .rev()
                .take(MAX_DATED_SEASONS)
                .copied()
                .collect()
        } else {
            query
                .seasons
                .iter()
                .filter(|s| listed.contains(s))
                .copied()
                .collect()
        };
        let mut described = 0;
        for season in wanted {
            let episodes = match tmdb.season(tmdb_id, season).await {
                Ok(e) => e,
                Err(ProviderError::NotFound) => continue,
                Err(e) => return Err(e),
            };
            let meta: Vec<EpisodeMetadata> = episodes.iter().map(episode_metadata).collect();
            described += blocking(lib, move |l| l.apply_episode_metadata(series_id, &meta))
                .await
                .map_err(local_err)?;
        }

        for (kind, path, size) in [
            (ArtKind::Poster, &details.poster, "w780"),
            (ArtKind::Backdrop, &details.backdrop, "original"),
            (ArtKind::Logo, &details.logo, "original"),
        ] {
            if let Some(path) = path.as_deref() {
                let url = rpimc_scrape::tmdb::Tmdb::image_url(path, size);
                self.series_art(series_id, kind, "tmdb", &url, path).await;
            }
        }
        info!(series_id, tmdb_id, title = %details.name, episodes = described, "matched on TMDB");
        Ok(())
    }

    /// Downloads one piece of series artwork unless the series has its own.
    pub(crate) async fn series_art(
        &self,
        series_id: i64,
        kind: ArtKind,
        store: &str,
        url: &str,
        name_from: &str,
    ) {
        let lib = &self.library;
        let missing = match blocking(lib, move |l| l.missing_series_art(series_id)).await {
            Ok(m) => m,
            Err(_) => return,
        };
        let needed = match kind {
            ArtKind::Poster => missing.poster,
            ArtKind::Backdrop => missing.backdrop,
            ArtKind::Logo => missing.logo,
        };
        let Some(name) = image::file_name(name_from).filter(|_| needed) else {
            return;
        };
        let store = lib.art_store().join(store);
        match image::fetch(&*self.http, url, &store, name).await {
            Ok(file) => {
                let _ = blocking(lib, move |l| {
                    l.set_series_provider_art(series_id, kind, &file)
                })
                .await;
            }
            Err(e) => warn!(series_id, ?kind, error = %e, "series artwork download failed"),
        }
    }
}

/// AniList's status words, as the UI shows them.
fn anime_status(status: &str) -> &str {
    match status {
        "FINISHED" => "Ended",
        "RELEASING" => "Airing",
        "NOT_YET_RELEASED" => "Upcoming",
        "CANCELLED" => "Canceled",
        "HIATUS" => "On hiatus",
        other => other,
    }
}

pub fn anime_metadata(m: &Media, prefer_english: bool) -> SeriesMetadata {
    SeriesMetadata {
        anilist_id: Some(m.id),
        // "Little Witch Academia (TV)": AniList's way to tell it from the
        // film, which the series page doesn't need.
        title: Some(m.title(prefer_english).trim_end_matches(" (TV)").to_owned()),
        original_title: m.native.clone(),
        year: m.year,
        overview: m.description.clone(),
        genres: Some(m.genres.clone()).filter(|g| !g.is_empty()),
        status: m.status.as_deref().map(|s| anime_status(s).to_owned()),
        first_air_date: m.start_date.clone(),
        format: m.format.clone(),
        score: m.average_score.map(|s| f64::from(s) / 10.0),
        next_episode: m.next_episode,
        next_airing_at: m.next_airing_at,
        ..Default::default()
    }
}

pub fn show_metadata(d: &TvDetails) -> SeriesMetadata {
    SeriesMetadata {
        tmdb_id: Some(d.id),
        imdb_id: d.imdb_id.clone(),
        title: Some(d.name.clone()),
        original_title: Some(d.original_name.clone()).filter(|o| *o != d.name),
        year: d.year,
        overview: Some(d.overview.clone()),
        genres: Some(d.genres.clone()).filter(|g| !g.is_empty()),
        status: d.status.clone(),
        first_air_date: d.first_air_date.clone(),
        certification: d.certification.clone(),
        score: d.vote_average,
        ..Default::default()
    }
}

pub fn episode_metadata(e: &TvEpisode) -> EpisodeMetadata {
    // TMDB fills unnamed episodes with "Episode 5": the row shows its code
    // anyway.
    let placeholder = e.name == format!("Episode {}", e.episode);
    EpisodeMetadata {
        season: e.season,
        episode: e.episode,
        title: Some(e.name.clone()).filter(|n| !n.is_empty() && !placeholder),
        overview: Some(e.overview.clone()).filter(|o| !o.is_empty()),
        air_date: e.air_date.clone(),
        still_url: e.still.clone(),
        runtime_min: e.runtime_min,
    }
}
