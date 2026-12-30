//! Walks a TV or anime source into series and episodes (plan.md L1.4).
//!
//! Release folders are often per season ("Show.S03.1080p…", "Show.S06…"),
//! so a series is the cleaned title of a file's top-level folder, not the
//! folder itself: both of those land on "Show". A file at the source root
//! takes its series from its own name. Incremental like the film scanner.

use std::collections::{HashMap, HashSet};
use std::path::{Component, Path};

use anyhow::Result;
use rusqlite::{OptionalExtension, Transaction, params};

use crate::SourceKind;
use crate::episodes::{
    EpisodeName, clean_title, parse_episode, season_after_title, season_folder, season_in_name,
};
use crate::names::{ParsedName, group_key, sort_title};
use crate::scan::{ScanStats, mark_missing, now, videos};
use crate::vfs::Listing;

/// Where a file belongs, from its path and name.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Placement {
    pub series: String,
    pub year: Option<u16>,
    /// Top-level folder (relative), for local artwork.
    pub folder: Option<String>,
    pub season: Option<u32>,
    pub episode: EpisodeName,
    pub name_key: String,
}

/// Places one file. `rel` is its path below the source root.
pub(crate) fn place(rel: &Path, kind: SourceKind) -> Option<Placement> {
    let folders: Vec<&str> = rel
        .parent()
        .map(|p| {
            p.components()
                .filter_map(|c| {
                    if let Component::Normal(n) = c {
                        n.to_str()
                    } else {
                        None
                    }
                })
                .collect()
        })
        .unwrap_or_default();
    let stem = rel.file_stem()?.to_str()?;
    let episode = parse_episode(stem);

    let top = folders.first().copied();
    let (series, year) = match top.map(clean_title).filter(|(t, _)| !t.is_empty()) {
        Some(from_folder) => from_folder,
        None if !episode.series.is_empty() => (episode.series.clone(), None),
        None => clean_title(stem),
    };
    if series.is_empty() {
        return None;
    }

    let season = episode
        .season
        .or_else(|| folders.iter().rev().find_map(|f| season_folder(f)))
        .or_else(|| folders.iter().rev().find_map(|f| season_in_name(f)))
        .or_else(|| {
            folders
                .iter()
                .skip(1)
                .rev()
                .find_map(|f| season_after_title(f, &series))
        })
        // TV names an episode within a season; anime counts absolutely.
        .or_else(|| (kind == SourceKind::Shows && episode.episode.is_some()).then_some(1));

    let name_key = match (season, episode.episode, &episode.air_date) {
        (Some(s), Some(e), _) => format!("s{s}e{e}"),
        (None, Some(e), _) => format!("a{e}"),
        (_, None, Some(date)) => format!("d{date}"),
        _ => format!(
            "f:{}",
            group_key(&ParsedName {
                title: stem.to_owned(),
                year: 0
            })
        ),
    };
    Some(Placement {
        series,
        year,
        folder: top.map(str::to_owned),
        season,
        episode,
        name_key,
    })
}

/// `reparse` as for films: re-place unchanged files, keep their probes.
pub(crate) fn scan_series(
    tx: &Transaction<'_>,
    source_id: i64,
    kind: SourceKind,
    root: &Path,
    listing: &Listing,
    stable_ids: &HashMap<String, String>,
    reparse: bool,
) -> Result<ScanStats> {
    let files = videos(root, listing);
    let mut stats = ScanStats {
        files: files.len() as u32,
        ..Default::default()
    };
    let added_at = now();
    let provider = if kind == SourceKind::Anime {
        "anilist"
    } else {
        "tmdb"
    };
    let mut seen = HashSet::new();
    let mut touched = HashSet::new();
    let mut dirty = HashSet::new();

    for f in &files {
        let path = f.path.to_string_lossy().into_owned();
        seen.insert(path.clone());
        let existing: Option<(i64, i64, bool, Option<i64>)> = tx
            .query_row(
                "SELECT size, mtime, missing, episode_id FROM file WHERE path = ?1",
                [&path],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()?;
        let unchanged =
            existing.is_some_and(|(size, mtime, _, _)| size == f.size && mtime == f.mtime);
        if let Some((_, _, missing, Some(episode_id))) = existing
            && unchanged
            && !reparse
        {
            if missing {
                tx.execute("UPDATE file SET missing = 0 WHERE path = ?1", [&path])?;
            }
            if let Ok(series_id) = tx.query_row(
                "SELECT series_id FROM episode WHERE id = ?1",
                [episode_id],
                |r| r.get(0),
            ) {
                touched.insert(series_id);
            }
            continue;
        }

        let Some(p) = place(f.path.strip_prefix(root).unwrap_or(&f.path), kind) else {
            continue;
        };
        let key = p
            .folder
            .as_ref()
            .and_then(|folder| stable_ids.get(folder))
            .map(|id| format!("id:{id}"))
            .unwrap_or_else(|| {
                group_key(&ParsedName {
                    title: p.series.clone(),
                    year: 0,
                })
            });
        let series_id: i64 = match tx
            .query_row(
                "SELECT id FROM series WHERE source_id = ?1 AND group_key = ?2
                 UNION ALL SELECT series_id FROM series_alias WHERE source_id = ?1 AND group_key = ?2 LIMIT 1",
                params![source_id, key],
                |r| r.get(0),
            )
            .optional()?
        {
            Some(id) => {
                // A later folder may know the year the first did not.
                if let Some(y) = p.year {
                    tx.execute(
                        "UPDATE series SET year = COALESCE(year, ?2) WHERE id = ?1",
                        params![id, y],
                    )?;
                }
                id
            }
            None => {
                tx.execute(
                    "INSERT INTO series (source_id, kind, group_key, title, sort_title, year, added_at, folder)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                    params![source_id, kind.as_str(), key, p.series, sort_title(&p.series), p.year, added_at, p.folder],
                )?;
                let id = tx.last_insert_rowid();
                tx.execute(
                    "INSERT INTO series_job (series_id, provider) VALUES (?1, ?2)",
                    params![id, provider],
                )?;
                id
            }
        };
        touched.insert(series_id);
        // New or changed files: read the owner's overrides again.
        dirty.insert(series_id);

        // An episode folded into another (absolute "05" is S01E05) keeps
        // its files there.
        let folded: Option<i64> = tx
            .query_row(
                "SELECT episode_id FROM episode_alias WHERE series_id = ?1 AND name_key = ?2",
                params![series_id, p.name_key],
                |r| r.get(0),
            )
            .optional()?;
        let episode_id: i64 = match folded {
            Some(id) => id,
            None => {
                let e = &p.episode;
                tx.execute(
                "INSERT INTO episode (series_id, season, episode, episode_end, air_date, title, name_key)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
                 ON CONFLICT(series_id, name_key) DO UPDATE SET
                     episode_end = COALESCE(excluded.episode_end, episode_end),
                     air_date = COALESCE(air_date, excluded.air_date),
                     title = COALESCE(title, excluded.title)",
                params![
                    series_id,
                    p.season,
                    e.episode,
                    e.episode_end,
                    e.air_date,
                    (!e.title.is_empty()).then_some(&e.title),
                    p.name_key
                ],
            )?;
                tx.query_row(
                    "SELECT id FROM episode WHERE series_id = ?1 AND name_key = ?2",
                    params![series_id, p.name_key],
                    |r| r.get(0),
                )?
            }
        };

        if let Some((_, _, _, Some(previous))) = existing
            && previous != episode_id
        {
            // A newly supplied stable ID can move this file between series.
            tx.execute(
                "INSERT INTO episode_playstate (episode_id, position_s, duration_s, watched, play_count, last_played)
                 SELECT ?2, position_s, duration_s, watched, play_count, last_played FROM episode_playstate WHERE episode_id = ?1
                 ON CONFLICT(episode_id) DO UPDATE SET watched = MAX(watched, excluded.watched),
                   position_s = CASE WHEN MAX(watched, excluded.watched) THEN 0 ELSE MAX(position_s, excluded.position_s) END,
                   last_played = MAX(COALESCE(last_played, 0), COALESCE(excluded.last_played, 0)),
                   play_count = MAX(play_count, excluded.play_count)",
                params![previous, episode_id],
            )?;
        }

        if existing.is_some() && unchanged {
            // Same file, better rules: only where it belongs changes.
            tx.execute(
                "UPDATE file SET missing = 0, episode_id = ?2, movie_id = NULL WHERE path = ?1",
                params![path, episode_id],
            )?;
        } else if existing.is_some() {
            stats.changed += 1;
            tx.execute(
                "UPDATE file SET size = ?2, mtime = ?3, missing = 0, episode_id = ?4, movie_id = NULL,
                     probe = NULL, width = NULL, height = NULL, fps = NULL, hdr = NULL, duration_s = NULL
                 WHERE path = ?1",
                params![path, f.size, f.mtime, episode_id],
            )?;
        } else {
            stats.new += 1;
            tx.execute(
                "INSERT INTO file (source_id, path, size, mtime, episode_id) VALUES (?1, ?2, ?3, ?4, ?5)",
                params![source_id, path, f.size, f.mtime, episode_id],
            )?;
        }
        let file_id: i64 =
            tx.query_row("SELECT id FROM file WHERE path = ?1", [&path], |r| r.get(0))?;
        tx.execute(
            "DELETE FROM episode_file_link WHERE file_id = ?1",
            [file_id],
        )?;
        if let (Some(first), Some(last)) = (p.episode.episode, p.episode.episode_end)
            && first < last
            && last - first < 1000
        {
            for number in first + 1..=last {
                let key = p.season.map_or_else(
                    || format!("a{number}"),
                    |season| format!("s{season}e{number}"),
                );
                tx.execute(
                    "INSERT OR IGNORE INTO episode (series_id, season, episode, name_key) VALUES (?1, ?2, ?3, ?4)",
                    params![series_id, p.season, number, key],
                )?;
                tx.execute(
                    "INSERT INTO episode_file_link (file_id, episode_id)
                     SELECT ?1, id FROM episode WHERE series_id = ?2 AND name_key = ?3",
                    params![file_id, series_id, key],
                )?;
            }
        }
    }

    stats.missing = mark_missing(tx, source_id, &seen)?;
    for series_id in &dirty {
        tx.execute(
            "INSERT INTO series_job (series_id, provider) VALUES (?1, 'local')
             ON CONFLICT(series_id, provider) DO UPDATE SET state = 'pending', attempts = 0, next_attempt = 0",
            [series_id],
        )?;
    }
    for series_id in &touched {
        local_series_art(tx, *series_id, root, listing)?;
    }
    stats.titles = touched.len() as u32;
    Ok(stats)
}

/// poster.jpg / folder.jpg / fanart.jpg in any of the series' own folders
/// (a show split over season folders may keep them in just one) win.
fn local_series_art(
    tx: &Transaction<'_>,
    series_id: i64,
    root: &Path,
    listing: &Listing,
) -> Result<()> {
    let mut stmt = tx.prepare(
        "SELECT DISTINCT f.path FROM file f JOIN episode e ON e.id = f.episode_id
         WHERE e.series_id = ?1 AND f.missing = 0",
    )?;
    let mut dirs: Vec<std::path::PathBuf> = stmt
        .query_map([series_id], |r| r.get::<_, String>(0))?
        .filter_map(Result::ok)
        .filter_map(|p| {
            let rel = Path::new(&p).strip_prefix(root).ok()?.to_path_buf();
            let top = rel.components().next()?;
            // A file at the source root has no folder of its own.
            (rel.components().count() > 1).then(|| root.join(top))
        })
        .collect();
    drop(stmt);
    dirs.sort();
    dirs.dedup();
    let pick = |names: &[&str]| {
        dirs.iter()
            .flat_map(|dir| {
                names.iter().flat_map(move |n| {
                    ["jpg", "jpeg", "png", "webp"].map(|ext| dir.join(format!("{n}.{ext}")))
                })
            })
            .find(|p| listing.is_file(p))
            .map(|p| p.to_string_lossy().into_owned())
    };
    tx.execute(
        "UPDATE series SET poster = ?2, fanart = ?3, local_logo = ?4 WHERE id = ?1",
        params![
            series_id,
            pick(&["poster", "folder", "cover", "show"]),
            pick(&["fanart", "backdrop", "background"]),
            pick(&["logo"])
        ],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn placed(rel: &str, kind: SourceKind) -> (String, Option<u32>, Option<u32>, String) {
        let p = place(Path::new(rel), kind).unwrap();
        (p.series, p.season, p.episode.episode, p.name_key)
    }

    #[test]
    fn season_release_folders_join_one_series() {
        let a = placed(
            "Aqua.Teen.Hunger.Force.S03.1080p.HMAX.WEBRip.DD.2.0.x265-EDGE2020/Aqua.Teen.Hunger.Force.S03E06.Little.Brittle.1080p.mkv",
            SourceKind::Shows,
        );
        let b = placed(
            "Aqua.Teen.Hunger.Force.S06.1080p.HMAX.WEBRip.DD.5.1.x265-EDGE2020/Aqua.Teen.Hunger.Force.S06E01.Totem.Pole.mkv",
            SourceKind::Shows,
        );
        assert_eq!(
            a,
            (
                "Aqua Teen Hunger Force".into(),
                Some(3),
                Some(6),
                "s3e6".into()
            )
        );
        assert_eq!(b.0, a.0);
    }

    #[test]
    fn seasons_from_folders() {
        assert_eq!(
            placed(
                "Workaholics (2008) Complete S01-S07 (1080p Bluray)/Season 3/Workaholics (2008) S03E13 Alice Quits.mkv",
                SourceKind::Shows
            ),
            ("Workaholics".into(), Some(3), Some(13), "s3e13".into())
        );
        // No season in the file name: the folder says.
        assert_eq!(
            placed("Mushishi/Season 2/Mushishi - 05.mkv", SourceKind::Anime).1,
            Some(2)
        );
        assert_eq!(
            placed("Show/Specials/Show - 01.mkv", SourceKind::Shows).1,
            Some(0)
        );
        assert_eq!(
            placed(
                "Dexter Complete BR 10bit hevc-d3g/Dexter S05/Dexter.E03.Practically.Perfect.mkv",
                SourceKind::Shows
            )
            .1,
            Some(5)
        );
        // A subfolder named for the series plus a numeral is that season.
        assert_eq!(
            placed(
                "Mob Psycho 100/Mob Psycho 100 III/[DB]Mob Psycho 100 III_-_01_(Dual Audio_10bit_BD1080p_x265).mkv",
                SourceKind::Anime
            ),
            ("Mob Psycho 100".into(), Some(3), Some(1), "s3e1".into())
        );
    }

    #[test]
    fn anime_counts_absolutely_tv_defaults_to_season_one() {
        assert_eq!(
            placed(
                "[SubsPlease] Spy x Family (01-25) (1080p) [Batch]/[SubsPlease] Spy x Family - 13v2 (1080p) [34A0CEA8].mkv",
                SourceKind::Anime
            ),
            ("Spy x Family".into(), None, Some(13), "a13".into())
        );
        assert_eq!(placed("Show/Show - 04.mkv", SourceKind::Shows).3, "s1e4");
    }

    #[test]
    fn root_files_name_their_series() {
        assert_eq!(
            placed(
                "Andor.S02E10.HDR.2160p.WEB.h265-ETHEL.mkv",
                SourceKind::Shows
            )
            .0,
            "Andor"
        );
    }

    #[test]
    fn dated_and_unnumbered_episodes() {
        let d = place(
            Path::new("News/News - 2024.03.01 - Spring.mkv"),
            SourceKind::Shows,
        )
        .unwrap();
        assert_eq!(d.name_key, "d2024-03-01");
        let n = place(
            Path::new("Some Show/Behind the Scenes.mkv"),
            SourceKind::Shows,
        )
        .unwrap();
        assert!(n.name_key.starts_with("f:"));
    }
}
