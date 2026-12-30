//! Series matching: anime on AniList, TV shows on TMDB (series, then the
//! seasons on disk for episode titles, plots and stills).

use std::collections::{BTreeSet, HashMap, HashSet};

use rpimc_library::{ArtKind, EpisodeMetadata, Origin, SeriesMetadata, SourceKind};
use rpimc_scrape::anilist::{Media, TitleLanguage};
use rpimc_scrape::anime_map::{Placed, place_cumulative, unix_day};
use rpimc_scrape::local_series::{self, LocalSeries};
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

/// The owner's files and folder tags for a series, applied as locked fields
/// before any provider is asked (as a film's NFO is). Returns the series' id
/// (pinning an id another folder has merges them) and what was read.
async fn apply_local(
    scraper: &Scraper,
    series_id: i64,
) -> Result<(i64, LocalSeries), ProviderError> {
    let lib = &scraper.library;
    let (local, kind) = blocking(lib, move |l| {
        let folders = l.series_folders(series_id)?;
        Ok((
            local_series::read_with(&folders, |path| {
                String::from_utf8(l.vfs().read(path).ok()?).ok()
            }),
            l.series_query(series_id)?.kind,
        ))
    })
    .await
    .map_err(local_err)?;
    if local.is_empty() {
        return Ok((series_id, local));
    }
    // Anime is identified on AniList; its TMDB show comes from the
    // community list, so a local TMDB id is not pinned there.
    let anime = kind == SourceKind::Anime;
    let meta = SeriesMetadata {
        title: local.title.clone(),
        overview: local.plot.clone(),
        year: local.year,
        tmdb_id: local.tmdb_id.filter(|_| !anime),
        anilist_id: local.anilist_id.filter(|_| anime),
        imdb_id: local.imdb_id.clone(),
        ..Default::default()
    };
    let id = blocking(lib, move |l| {
        l.apply_series_metadata(series_id, &meta, Origin::Local)
    })
    .await
    .map_err(local_err)?;
    Ok((id, local))
}

impl Scraper {
    /// The 'local' job, run whenever a series' files change and without any
    /// provider: its overrides and episode NFOs. A pinned id queues the
    /// provider to fetch by it.
    pub(crate) async fn read_local(&self, series_id: i64) -> Result<(), ProviderError> {
        let lib = &self.library;
        let (series_id, local) = apply_local(self, series_id).await?;
        let (episodes, kind) = blocking(lib, move |l| {
            let mut described = HashSet::new();
            let mut nfo_paths = HashSet::new();
            let mut season_folders = HashSet::new();
            let seasons: HashMap<_, _> = l
                .series_episodes(series_id)?
                .into_iter()
                .map(|(id, season, episode)| (id, (season, episode)))
                .collect();
            for (episode, path) in l.series_files(series_id)? {
                let (season, number) = seasons.get(&episode).copied().unwrap_or_default();
                let primary = nfo_paths.insert(path.clone());
                if let Some(parent) = path.parent()
                    && season_folders.insert(parent.to_path_buf())
                    && let Ok(raw) = l.vfs().read(&parent.join("season.nfo"))
                    && let Ok(text) = std::str::from_utf8(&raw)
                    && let Some((number, title, plot)) = local_series::parse_season_nfo(text)
                    && let Some(number) = number.or(season)
                {
                    l.apply_local_season(series_id, number, title.as_deref(), plot.as_deref())?;
                }
                if !described.contains(&episode)
                    && let Ok(bytes) = l.vfs().read(&path.with_extension("nfo"))
                    && let Ok(text) = std::str::from_utf8(&bytes)
                    && let Some(e) =
                        local_series::parse_episode_nfo_for(text, season, number, primary)
                {
                    l.apply_local_episode(
                        episode,
                        e.title.as_deref(),
                        e.plot.as_deref(),
                        e.aired.as_deref(),
                    )?;
                    described.insert(episode);
                }
            }
            Ok((described.len(), l.series_query(series_id)?.kind))
        })
        .await
        .map_err(local_err)?;
        let pinned = match kind {
            SourceKind::Anime => local.anilist_id.map(|_| "anilist"),
            _ => local.tmdb_id.map(|_| "tmdb"),
        };
        if let Some(provider) = pinned {
            let _ = blocking(lib, move |l| l.enqueue_series(series_id, provider)).await;
        }
        if !local.is_empty() || episodes > 0 {
            info!(
                series_id,
                series = !local.is_empty(),
                episodes,
                "owner's metadata read"
            );
        }
        Ok(())
    }

    pub(crate) async fn match_anime(&self, series_id: i64) -> Result<(), ProviderError> {
        let Some(anilist) = &self.anilist else {
            return Ok(());
        };
        let lib = &self.library;
        let (series_id, _) = apply_local(self, series_id).await?;
        let query = blocking(lib, move |l| l.series_query(series_id))
            .await
            .map_err(local_err)?;
        let release_season = if query.seasons.len() == 1 && query.seasons[0] > 1 {
            let season = query.seasons[0];
            blocking(lib, move |l| {
                Ok(l.series_folders(series_id)?
                    .iter()
                    .any(|folder| {
                        folder
                            .file_name()
                            .and_then(|name| name.to_str())
                            .and_then(rpimc_library::episodes::season_in_name)
                            == Some(season)
                    })
                    .then_some(season))
            })
            .await
            .map_err(local_err)?
        } else {
            None
        };
        let media = match query.anilist_id {
            Some(id) => anilist.media(id).await?,
            None => {
                if let Some(season) = release_season {
                    let title = format!("{} Season {season}", query.title);
                    let mut candidates = anilist.search(&title).await?;
                    candidates.retain(|m| !m.is_film());
                    if let Some(index) =
                        rpimc_scrape::anilist::decide(&title, query.year, &candidates)
                    {
                        return self
                            .store_anime_match(series_id, candidates.swap_remove(index))
                            .await;
                    }
                }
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
        self.store_anime_match(series_id, media).await
    }

    async fn store_anime_match(&self, series_id: i64, media: Media) -> Result<(), ProviderError> {
        let lib = &self.library;
        let meta = anime_metadata(&media, self.anime_titles);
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
        info!(series_id, anilist_id = media.id, title = %media.title(self.anime_titles), format = ?media.format, "matched on AniList");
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
        let (series_id, local) = apply_local(self, series_id).await?;
        let query = blocking(lib, move |l| l.series_query(series_id))
            .await
            .map_err(local_err)?;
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
        let described = if let Some(group) = local.episode_group.as_deref() {
            let group = tmdb.episode_group(group, tmdb_id).await?;
            if local.absolute {
                let ordered: Vec<_> = group
                    .into_iter()
                    .flatten()
                    .filter(|e| e.season > 0)
                    .map(|e| episode_metadata(&e))
                    .collect();
                blocking(lib, move |l| {
                    let rows: Vec<_> = l
                        .series_episodes(series_id)?
                        .into_iter()
                        .filter_map(|(id, season, episode)| {
                            if !matches!(season, None | Some(1)) {
                                return None;
                            }
                            let index = episode?.checked_sub(1)? as usize;
                            Some((id, ordered.get(index)?.clone()))
                        })
                        .collect();
                    l.apply_episode_metadata_by_id(&rows)
                })
                .await
                .map_err(local_err)?
            } else {
                let mut episodes: Vec<_> = group
                    .into_iter()
                    .flatten()
                    .map(|e| episode_metadata(&e))
                    .collect();
                if query.seasons.contains(&0)
                    && listed.contains(&0)
                    && !episodes.iter().any(|e| e.season == 0)
                {
                    episodes.extend(tmdb.season(tmdb_id, 0).await?.iter().map(episode_metadata));
                }
                blocking(lib, move |l| l.apply_episode_metadata(series_id, &episodes))
                    .await
                    .map_err(local_err)?
            }
        } else if local.absolute {
            self.describe_absolute(series_id, tmdb_id, &details.seasons)
                .await?
        } else {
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
            described
        };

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

    /// `"numbering": "absolute"`: a show whose files count straight through
    /// ("Show - 57", read as S01E57) placed on TMDB's seasons by their
    /// lengths.
    async fn describe_absolute(
        &self,
        series_id: i64,
        tmdb_id: u64,
        seasons: &[(u32, u32)],
    ) -> Result<usize, ProviderError> {
        let Some(tmdb) = &self.tmdb else {
            return Ok(0);
        };
        let lib = &self.library;
        let episodes = blocking(lib, move |l| l.series_episodes(series_id))
            .await
            .map_err(local_err)?;
        // Shows put a bare number in season 1; absolute or season 1 are
        // both the running count here.
        let placed: Vec<(i64, Placed)> = episodes
            .iter()
            .filter_map(|&(id, season, episode)| match (season, episode) {
                (None | Some(1), Some(n)) => place_cumulative(seasons, n).map(|p| (id, p)),
                _ => None,
            })
            .collect();
        let wanted: BTreeSet<u32> = placed.iter().map(|p| p.1.season).collect();
        let mut by_number: HashMap<Placed, TvEpisode> = HashMap::new();
        for season in wanted {
            match tmdb.season(tmdb_id, season).await {
                Ok(eps) => by_number.extend(eps.into_iter().map(|e| {
                    (
                        Placed {
                            season: e.season,
                            episode: e.episode,
                        },
                        e,
                    )
                })),
                Err(ProviderError::NotFound) => {}
                Err(e) => return Err(e),
            }
        }
        let rows: Vec<(i64, EpisodeMetadata)> = placed
            .iter()
            .filter_map(|(id, p)| by_number.get(p).map(|e| (*id, episode_metadata(e))))
            .collect();
        blocking(lib, move |l| l.apply_episode_metadata_by_id(&rows))
            .await
            .map_err(local_err)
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

pub fn anime_metadata(m: &Media, lang: TitleLanguage) -> SeriesMetadata {
    SeriesMetadata {
        anilist_id: Some(m.id),
        alternate_titles: Some(
            std::iter::once(&m.romaji)
                .chain(m.english.iter())
                .chain(m.native.iter())
                .chain(m.synonyms.iter())
                .filter(|title| !title.is_empty())
                .cloned()
                .collect(),
        ),
        // "Little Witch Academia (TV)": AniList's way to tell it from the
        // film, which the series page doesn't need.
        title: Some(m.title(lang).trim_end_matches(" (TV)").to_owned()),
        // The other script beside the one shown.
        original_title: match lang {
            TitleLanguage::Native => Some(m.romaji.clone()),
            _ => m.native.clone(),
        },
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
        cast: Some(
            d.cast
                .iter()
                .map(|member| rpimc_library::CastEntry {
                    name: member.name.clone(),
                    character: (!member.character.is_empty()).then(|| member.character.clone()),
                })
                .collect(),
        )
        .filter(|cast: &Vec<_>| !cast.is_empty()),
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
        next_episode: d.next_episode,
        next_airing_at: d.next_air_date.as_deref().and_then(unix_day),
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
