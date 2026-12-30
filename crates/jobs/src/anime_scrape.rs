//! Anime episodes onto TMDB (S2.6): the community AniList → TMDB list,
//! refreshed weekly; each anime series' AniList sequel chain, walked as far
//! as its files need; absolute fansub numbers folded into season episodes
//! named the other way; and, with a TMDB key, episode titles, plots and
//! stills placed through the chain.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use rpimc_library::episodes::{clean_title, season_folder, season_in_name};
use rpimc_library::{AnimeMapRow, ArtKind, EpisodeMetadata, Item, Library};
use rpimc_scrape::ProviderError;
use rpimc_scrape::anilist::Media;
use rpimc_scrape::anime_map::{
    self, ChainEntry, FRIBB_URL, Layout, MapEntry, Part, Placed, dated_start, dates_agree,
    place_cumulative,
};
use rpimc_scrape::http::Request;
use rpimc_scrape::score::normalize;
use rpimc_scrape::tmdb::{Tmdb, TvEpisode};
use tracing::{info, warn};

use crate::scrape_task::{Scraper, blocking};
use crate::series_scrape::episode_metadata;

/// The list is fetched again after this long.
pub const MAP_MAX_AGE_S: i64 = 7 * 24 * 3600;
/// Sequels walked at most (Gintama has a dozen entries).
const MAX_CHAIN: usize = 16;

fn local_err(e: anyhow::Error) -> ProviderError {
    ProviderError::Bad(format!("library: {e:#}"))
}

fn row_to_entry(r: AnimeMapRow) -> MapEntry {
    MapEntry {
        anilist_id: r.0,
        tmdb_tv: r.1,
        tmdb_movie: r.2,
        season: r.3,
        offset: r.4,
    }
}

/// Whether a file sits in a folder named for the entry (`names` normalized):
/// the nearest folder that isn't a season folder. A fansub's "01" in "Mob
/// Psycho 100 III" or "DanMachi Sword Oratoria" restarts the count for
/// another entry, so only files in the entry's own folder fold.
fn in_folder_named(path: &str, names: &[String]) -> bool {
    let path = std::path::Path::new(path);
    let Some(folder) = path
        .ancestors()
        .skip(1)
        .filter_map(|a| a.file_name()?.to_str())
        .find(|f| season_folder(f).is_none())
    else {
        return false;
    };
    // The title test drops parentheses, where "(OVA)" and "(Season 5)"
    // usually are: a folder or file marked as another entry never folds.
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("");
    let marked = |text: &str| {
        normalize(text).split(' ').any(|w| {
            matches!(
                w,
                "ova" | "oad" | "ona" | "special" | "specials" | "movie" | "film"
            )
        })
    };
    if marked(folder) || marked(stem) || season_in_name(folder).is_some_and(|s| s != 1) {
        return false;
    }
    let title = clean_title(folder).0;
    let matches = |t: &str| names.contains(&normalize(t));
    // "Erased - Boku dake ga Inai Machi" names it twice.
    matches(&title) || title.split(" - ").any(matches)
}

/// What `series.chain` holds: the chain, and the matched entry's names
/// (normalized) for `in_folder_named`.
#[derive(Default, serde::Serialize, serde::Deserialize)]
struct StoredChain {
    entries: Vec<ChainEntry>,
    names: Vec<String>,
    #[serde(default)]
    seasons: BTreeMap<u32, ChainEntry>,
}

fn chain_entry(m: &Media) -> ChainEntry {
    ChainEntry {
        anilist_id: m.id,
        episodes: m.episodes,
        start_date: m.start_date.clone(),
    }
}

/// The layout of a chain, reading the list from the library.
fn layout_of(lib: &Library, chain: &[ChainEntry]) -> anyhow::Result<Option<Layout>> {
    let mut rows = HashMap::new();
    for e in chain {
        if let Some(r) = lib.anime_map(e.anilist_id)? {
            rows.insert(e.anilist_id, row_to_entry(r));
        }
    }
    Ok(anime_map::layout(chain, |id| rows.get(&id).cloned()))
}

impl Scraper {
    /// Fetches the list when it is missing or a week old. The first load
    /// queues every anime series again, to walk its chain.
    pub(crate) async fn refresh_anime_map(&self) {
        let lib = &self.library;
        let fetched = blocking(lib, |l| l.anime_map_fetched_at())
            .await
            .ok()
            .flatten();
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs() as i64);
        if fetched.is_some_and(|t| now - t < MAP_MAX_AGE_S) {
            return;
        }
        let res = match self.http.get(Request::get(FRIBB_URL.to_owned())).await {
            Ok(r) if r.status == 200 => r,
            Ok(r) => {
                return warn!(
                    status = r.status,
                    "anime list download failed; keeping the last copy"
                );
            }
            Err(e) => return warn!(error = %e, "anime list download failed; keeping the last copy"),
        };
        let first = fetched.is_none();
        let stored = blocking(lib, move |l| {
            let rows: Vec<AnimeMapRow> = anime_map::parse_fribb(&res.body)
                .map_err(anyhow::Error::msg)?
                .into_iter()
                .map(|e| (e.anilist_id, e.tmdb_tv, e.tmdb_movie, e.season, e.offset))
                .collect();
            // A list this short is a broken download, not a smaller world.
            anyhow::ensure!(rows.len() > 1000, "only {} entries", rows.len());
            let n = l.replace_anime_map(&rows)?;
            if first {
                l.requeue_series("anilist")?;
            }
            Ok(n)
        })
        .await;
        match stored {
            Ok(n) => info!(entries = n, requeued_anime = first, "anime list loaded"),
            Err(e) => warn!(error = %e, "anime list unusable; keeping the last copy"),
        }
    }

    /// After an AniList match: walks sequels as far as the absolute numbers
    /// on disk reach, records the chain, folds absolute episodes into the
    /// season episodes they are, and queues TMDB for episode details.
    pub(crate) async fn map_anime(
        &self,
        series_id: i64,
        media: &Media,
    ) -> Result<(), ProviderError> {
        let Some(anilist) = &self.anilist else {
            return Ok(());
        };
        let lib = &self.library;
        let (episodes, overrides) = blocking(lib, move |l| {
            let episodes = l.series_episodes(series_id)?;
            let seasons: HashMap<_, _> = episodes
                .iter()
                .filter_map(|&(id, season, _)| Some((id, season?)))
                .collect();
            let folders: HashSet<_> = l.series_folders(series_id)?.into_iter().collect();
            let mut seen = HashSet::new();
            let mut overrides = BTreeMap::new();
            for (episode, file) in l.series_files(series_id)? {
                if let Some(&season) = seasons.get(&episode)
                    && let Some(folder) = file.parent()
                    && !folders.contains(folder)
                    && seen.insert(folder.to_path_buf())
                    && let Ok(bytes) = l.vfs().read(&folder.join("series.json"))
                    && let Ok(text) = std::str::from_utf8(&bytes)
                    && let Some(override_id) = rpimc_scrape::local_series::parse_series_json(text)
                        .and_then(|o| o.anilist_id)
                {
                    overrides.entry(season).or_insert(override_id);
                }
            }
            Ok((episodes, overrides))
        })
        .await
        .map_err(local_err)?;
        let last_absolute = episodes
            .iter()
            .filter(|e| e.1.is_none())
            .filter_map(|e| e.2)
            .max()
            .unwrap_or(0);
        let numbered: BTreeSet<_> = episodes
            .iter()
            .filter_map(|e| e.1.filter(|&s| s > 0))
            .collect();
        let seasons_needed = if numbered.len() > 1 {
            numbered.last().copied().unwrap_or(1) as usize
        } else {
            1
        };

        let mut chain = vec![chain_entry(media)];
        let mut covered = media.episodes;
        let mut current = media.clone();
        while chain.len() < MAX_CHAIN
            && (chain.len() < seasons_needed || covered.is_some_and(|n| n < last_absolute))
            && let Some(&next) = current
                .sequels
                .iter()
                .find(|&&id| !chain.iter().any(|entry| entry.anilist_id == id))
        {
            current = anilist.media(next).await?;
            chain.push(chain_entry(&current));
            covered = current
                .episodes
                .zip(covered)
                .and_then(|(c, n)| n.checked_add(c));
        }
        let mut seasons: BTreeMap<_, _> = if numbered.len() > 1 {
            numbered
                .into_iter()
                .filter_map(|season| Some((season, chain.get((season - 1) as usize)?.clone())))
                .collect()
        } else {
            BTreeMap::new()
        };
        for (season, id) in overrides {
            let entry = if let Some(entry) = chain.iter().find(|entry| entry.anilist_id == id) {
                entry.clone()
            } else {
                chain_entry(&anilist.media(id).await?)
            };
            seasons.insert(season, entry);
        }

        let names: Vec<String> = media.titles().map(normalize).collect();
        let json = serde_json::to_string(&StoredChain {
            entries: chain.clone(),
            names: names.clone(),
            seasons,
        })
        .unwrap_or_default();
        let (layout, folded) = blocking(lib, move |l| {
            let layout = layout_of(l, &chain)?;
            l.set_series_chain(series_id, &json, layout.as_ref().map(|x| x.tmdb_tv))?;
            // "Erased - 05" beside "Erased S01E05": one episode, two files.
            let mut folded = 0;
            if let Some(layout) = &layout {
                for &(id, season, episode) in &episodes {
                    let (None, Some(n)) = (season, episode) else {
                        continue;
                    };
                    let Some(p) = layout.place_absolute(n) else {
                        continue;
                    };
                    let Some(&(twin, ..)) = episodes
                        .iter()
                        .find(|e| e.1 == Some(p.season) && e.2 == Some(p.episode))
                    else {
                        continue;
                    };
                    let files = l.item_files(Item::Episode(id))?;
                    if files.iter().all(|f| in_folder_named(&f.path, &names)) {
                        l.fold_episode(id, twin)?;
                        folded += 1;
                    }
                }
            }
            Ok((layout, folded))
        })
        .await
        .map_err(local_err)?;

        if folded > 0 {
            info!(series_id, folded, "absolute episodes folded into seasons");
        }
        if let Some(layout) = layout
            && self.tmdb.is_some()
        {
            let _ = blocking(lib, move |l| l.enqueue_series(series_id, "tmdb")).await;
            info!(
                series_id,
                tmdb_tv = layout.tmdb_tv,
                parts = layout.parts.len(),
                "anime mapped to TMDB"
            );
        }
        Ok(())
    }

    /// Episode titles, plots and stills for an anime series from TMDB,
    /// through its chain's layout. Parts whose dates disagree with TMDB's
    /// are skipped: no details rather than wrong ones.
    pub(crate) async fn anime_episodes(&self, series_id: i64) -> Result<(), ProviderError> {
        let Some(tmdb) = &self.tmdb else {
            return Ok(());
        };
        let lib = &self.library;
        let (layout, episodes, own, numbered) = blocking(lib, move |l| {
            let stored: StoredChain = l
                .series_chain(series_id)?
                .and_then(|c| serde_json::from_str(&c).ok())
                .unwrap_or_default();
            let episodes = l.series_episodes(series_id)?;
            // Absolute numbers only count in the entry's own folders, as
            // for folding: another season's "13" is not this one's.
            let mut own = HashSet::new();
            for &(id, season, _) in &episodes {
                if season.is_none()
                    && l.item_files(Item::Episode(id))?
                        .iter()
                        .all(|f| in_folder_named(&f.path, &stored.names))
                {
                    own.insert(id);
                }
            }
            let layout = layout_of(l, &stored.entries)?;
            let mut numbered = BTreeMap::new();
            if let Some(layout) = &layout {
                for (season, entry) in stored.seasons {
                    let part = layout
                        .parts
                        .iter()
                        .find(|part| part.anilist_id == entry.anilist_id)
                        .cloned();
                    let part = match part {
                        Some(part) => Some(part),
                        None => layout_of(l, &[entry])?
                            .filter(|mapped| mapped.tmdb_tv == layout.tmdb_tv)
                            .and_then(|mapped| mapped.parts.into_iter().next()),
                    };
                    numbered.insert(season, part);
                }
            }
            Ok((layout, episodes, own, numbered))
        })
        .await
        .map_err(local_err)?;
        let Some(layout) = layout else {
            return Ok(());
        };
        let details = tmdb.tv(layout.tmdb_tv).await?;

        // Where each episode on disk is on TMDB, and from which part.
        let placed: Vec<(i64, Placed, Option<&Part>)> = episodes
            .iter()
            .filter_map(|&(id, season, episode)| match (season, episode) {
                (Some(s), Some(e)) => match numbered.get(&s) {
                    Some(Some(part)) if e > 0 && part.count.is_none_or(|count| e <= count) => {
                        Some((
                            id,
                            Placed {
                                season: part.season,
                                episode: part.offset + e,
                            },
                            Some(part),
                        ))
                    }
                    Some(_) => None,
                    None => Some((
                        id,
                        Placed {
                            season: s,
                            episode: e,
                        },
                        None,
                    )),
                },
                (None, _) if !own.contains(&id) => None,
                (None, Some(n)) if layout.cumulative => {
                    place_cumulative(&details.seasons, n).map(|p| (id, p, None))
                }
                (None, Some(n)) => layout.place_absolute(n).map(|p| (id, p, layout.part_of(n))),
                _ => None,
            })
            .collect();
        let listed: BTreeSet<u32> = details.seasons.iter().map(|s| s.0).collect();
        let mut wanted: BTreeSet<u32> = placed
            .iter()
            .flat_map(|p| std::iter::once(p.1.season).chain(p.2.map(|part| part.season)))
            .filter(|s| listed.contains(s))
            .collect();
        for part in placed.iter().filter_map(|p| p.2) {
            if let Some(start) = part.start_date.as_deref() {
                wanted.extend(
                    details
                        .season_dates
                        .iter()
                        .filter(|(season, date)| {
                            *season > 0 && dates_agree(Some(start), Some(date))
                        })
                        .map(|(season, _)| *season),
                );
            }
        }
        let mut by_number: HashMap<Placed, TvEpisode> = HashMap::new();
        for season in wanted {
            match tmdb.season(layout.tmdb_tv, season).await {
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

        let align = |part: &Part| {
            let mapped = dated_start(
                part,
                by_number
                    .iter()
                    .map(|(&place, episode)| (place, episode.air_date.as_deref())),
            );
            if mapped.is_none() {
                warn!(
                    series_id,
                    anilist_id = part.anilist_id,
                    season = part.season,
                    offset = part.offset,
                    "TMDB dates disagree: leaving this part's episodes undescribed"
                );
            }
            mapped
        };
        let mut starts: HashMap<u64, Option<Placed>> = HashMap::new();
        let rows: Vec<(i64, EpisodeMetadata)> = placed
            .iter()
            .filter_map(|(id, original, part)| {
                let target = match part {
                    Some(part) => {
                        let first =
                            (*starts.entry(part.anilist_id).or_insert_with(|| align(part)))?;
                        Placed {
                            season: first.season,
                            episode: first
                                .episode
                                .checked_add(original.episode.checked_sub(part.offset + 1)?)?,
                        }
                    }
                    None => *original,
                };
                by_number.get(&target).map(|e| (*id, episode_metadata(e)))
            })
            .collect();
        let described_ids: HashSet<_> = rows.iter().map(|&(id, _)| id).collect();
        let unavailable: Vec<_> = episodes
            .iter()
            .map(|&(id, _, _)| id)
            .filter(|id| !described_ids.contains(id))
            .collect();
        let described = blocking(lib, move |l| {
            l.replace_anime_episode_metadata(&rows, &unavailable)
        })
        .await
        .map_err(local_err)?;

        // AniList has no usable backdrop; TMDB's fills the series page.
        for (kind, path, size) in [
            (ArtKind::Backdrop, &details.backdrop, "original"),
            (ArtKind::Logo, &details.logo, "original"),
        ] {
            if let Some(path) = path.as_deref() {
                let url = Tmdb::image_url(path, size);
                self.series_art(series_id, kind, "tmdb", &url, path).await;
            }
        }
        info!(
            series_id,
            tmdb_tv = layout.tmdb_tv,
            episodes = described,
            "anime episodes described from TMDB"
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_files_in_the_entrys_own_folder_fold() {
        let names: Vec<String> = ["Mob Psycho 100", "Boku dake ga Inai Machi", "ERASED"]
            .into_iter()
            .map(normalize)
            .collect();
        assert!(in_folder_named(
            "/a/[Judas] Mob Psycho 100 [BD 1080p]/Mob Psycho 100 - 01.mkv",
            &names
        ));
        assert!(
            in_folder_named("/a/Mob Psycho 100/Season 1/Mob Psycho 100 - 01.mkv", &names),
            "season folders are skipped"
        );
        assert!(!in_folder_named(
            "/a/Mob Psycho 100/Mob Psycho 100 III/[DB]Mob Psycho 100 III_-_01.mkv",
            &names
        ));
        assert!(in_folder_named(
            "/a/Erased - Boku dake ga Inai Machi/Erased - 01.mkv",
            &names
        ));
        assert!(
            !in_folder_named("/anime/Erased - 01.mkv", &names),
            "a file at the share's root"
        );
        let aot: Vec<String> = ["Attack on Titan", "Shingeki no Kyojin"]
            .into_iter()
            .map(normalize)
            .collect();
        assert!(in_folder_named(
            "/a/[Anime Time] Attack On Titan (Season 1)/Attack On Titan - 01.mkv",
            &aot
        ));
        assert!(!in_folder_named(
            "/a/[Anime Time] Attack On Titan (OVA)/Attack On Titan OAD - 01.mkv",
            &aot
        ));
        assert!(!in_folder_named(
            "/a/Shingeki no Kyojin (Season 3)/Shingeki no Kyojin - 01.mkv",
            &aot
        ));
    }
}
