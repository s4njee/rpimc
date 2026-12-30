//! Walks a movies source and records what is there.
//!
//! Incremental: a file whose size and mtime are unchanged is only marked
//! seen. Files gone from a successful walk are flagged missing, never
//! deleted, so play state and (later) matches survive a share going away.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::Result;
use rusqlite::{OptionalExtension, Transaction, params};
use serde::Serialize;
use ts_rs::TS;

use crate::names::{
    VIDEO_EXTENSIONS, group_key, inside_disc_tree, parse_movie_name, should_ignore, sort_title,
    stack_part, version_stem,
};
use crate::vfs::Listing;

#[derive(Clone, Debug, Default, Serialize, TS)]
#[ts(export)]
pub struct ScanStats {
    pub source: String,
    pub files: u32,
    pub new: u32,
    pub changed: u32,
    pub missing: u32,
    /// Films or series the scan touched.
    pub titles: u32,
}

/// One video file found on disk, with what its name says.
struct Found {
    path: PathBuf,
    size: i64,
    mtime: i64,
    key: String,
    title: String,
    year: u16,
    edition: Option<String>,
    part: u32,
}

pub(crate) fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// A video file on disk.
pub(crate) struct VideoFile {
    pub path: PathBuf,
    pub size: i64,
    pub mtime: i64,
}

/// Every playable video in a walk: no junk (samples, trailers, extras), no
/// disc trees, nothing empty.
pub(crate) fn videos(root: &Path, listing: &Listing) -> Vec<VideoFile> {
    listing
        .files
        .iter()
        .filter(|f| {
            let path = f.path.as_path();
            let video = path
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| VIDEO_EXTENSIONS.contains(&e.to_ascii_lowercase().as_str()));
            // Zero-length files (placeholders, interrupted copies) cannot
            // play. One emptied later counts as gone.
            video
                && f.size > 0
                && !should_ignore(path.strip_prefix(root).unwrap_or(path))
                && !inside_disc_tree(path)
        })
        .map(|f| VideoFile {
            path: f.path.clone(),
            size: f.size as i64,
            mtime: f.mtime,
        })
        .collect()
}

/// Films' files under `root`, with what their names say.
fn walk(root: &Path, listing: &Listing) -> Vec<Found> {
    videos(root, listing)
        .into_iter()
        .map(|v| {
            let stem = v
                .path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or_default();
            let (base, part) = match stack_part(stem) {
                Some((base, n)) => (base, n),
                None => (stem, 0),
            };
            let (name_stem, edition) = version_stem(base);
            let mut parsed = parse_movie_name(&name_stem);
            // A generic file name ("movie.mkv") inside "Title (Year)/" takes the folder's.
            if parsed.year == 0
                && let Some(folder) = v
                    .path
                    .parent()
                    .filter(|p| *p != root)
                    .and_then(|p| p.file_name())
                    .and_then(|f| f.to_str())
            {
                let from_folder = parse_movie_name(folder);
                if from_folder.year > 0 {
                    parsed = from_folder;
                }
            }
            Found {
                key: group_key(&parsed),
                title: parsed.title,
                year: parsed.year,
                edition,
                part,
                path: v.path,
                size: v.size,
                mtime: v.mtime,
            }
        })
        .collect()
}

/// Marks every file of `source_id` the walk did not see as missing; returns
/// how many.
pub(crate) fn mark_missing(
    tx: &Transaction<'_>,
    source_id: i64,
    seen: &HashSet<String>,
) -> Result<u32> {
    let mut stmt = tx.prepare("SELECT id, path FROM file WHERE source_id = ?1 AND missing = 0")?;
    let gone: Vec<i64> = stmt
        .query_map([source_id], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
        })?
        .filter_map(Result::ok)
        .filter(|(_, path)| !seen.contains(path))
        .map(|(id, _)| id)
        .collect();
    drop(stmt);
    for id in &gone {
        tx.execute("UPDATE file SET missing = 1 WHERE id = ?1", [id])?;
    }
    Ok(gone.len() as u32)
}

/// `reparse` re-places files whose content is unchanged (after the name
/// rules improved); their probes are kept.
pub(crate) fn scan_movies(
    tx: &Transaction<'_>,
    source_id: i64,
    root: &Path,
    listing: &Listing,
    reparse: bool,
) -> Result<ScanStats> {
    let found = walk(root, listing);
    let mut stats = ScanStats {
        files: found.len() as u32,
        ..Default::default()
    };
    let added_at = now();
    let mut seen = HashSet::new();
    let mut touched_movies = HashSet::new();

    for f in &found {
        let path = f.path.to_string_lossy();
        seen.insert(path.to_string());
        let existing: Option<(i64, i64, i64, bool, Option<i64>)> = tx
            .query_row(
                "SELECT id, size, mtime, missing, movie_id FROM file WHERE path = ?1",
                [&*path],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )
            .optional()?;
        let unchanged =
            existing.is_some_and(|(_, size, mtime, _, _)| size == f.size && mtime == f.mtime);
        if let Some((_, _, _, missing, Some(movie_id))) = existing
            && unchanged
            && !reparse
        {
            if missing {
                tx.execute("UPDATE file SET missing = 0 WHERE path = ?1", [&*path])?;
            }
            touched_movies.insert(movie_id);
            continue;
        }

        let movie_id: i64 = match tx
            // A key merged into another film (same TMDB id) leads there.
            .query_row(
                "SELECT id FROM movie WHERE group_key = ?1
                 UNION ALL SELECT movie_id FROM movie_alias WHERE group_key = ?1 LIMIT 1",
                [&f.key],
                |r| r.get(0),
            )
            .optional()?
        {
            Some(id) => id,
            None => {
                tx.execute(
                    "INSERT INTO movie (group_key, title, sort_title, year, added_at) VALUES (?1, ?2, ?3, ?4, ?5)",
                    params![f.key, f.title, sort_title(&f.title), (f.year > 0).then_some(f.year), added_at],
                )?;
                let id = tx.last_insert_rowid();
                // New films wait for a match.
                tx.execute(
                    "INSERT INTO scrape_job (movie_id, provider) VALUES (?1, 'tmdb')",
                    [id],
                )?;
                id
            }
        };
        touched_movies.insert(movie_id);
        tx.execute(
            "INSERT INTO scrape_job (movie_id, provider) VALUES (?1, 'local')
             ON CONFLICT(movie_id, provider) DO UPDATE SET state = 'pending', attempts = 0, next_attempt = 0, last_error = NULL",
            [movie_id],
        )?;

        if existing.is_some() && unchanged {
            // Same file, better rules: only where it belongs changes.
            tx.execute(
                "UPDATE file SET missing = 0, movie_id = ?2, edition = ?3, part = ?4 WHERE path = ?1",
                params![&*path, movie_id, f.edition, f.part],
            )?;
        } else if existing.is_some() {
            stats.changed += 1;
            // Content changed: the old probe no longer describes it.
            tx.execute(
                "UPDATE file SET size = ?2, mtime = ?3, missing = 0, movie_id = ?4, edition = ?5, part = ?6,
                     probe = NULL, width = NULL, height = NULL, fps = NULL, hdr = NULL, duration_s = NULL
                 WHERE path = ?1",
                params![&*path, f.size, f.mtime, movie_id, f.edition, f.part],
            )?;
        } else {
            stats.new += 1;
            tx.execute(
                "INSERT INTO file (source_id, path, size, mtime, movie_id, edition, part)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![
                    source_id, &*path, f.size, f.mtime, movie_id, f.edition, f.part
                ],
            )?;
        }
    }

    // Everything of this source the walk did not see is missing.
    stats.missing = mark_missing(tx, source_id, &seen)?;

    for movie_id in &touched_movies {
        refresh_local_art(tx, *movie_id, root, listing)?;
    }
    stats.titles = touched_movies.len() as u32;
    Ok(stats)
}

/// Artwork beside the files always wins (plan.md 4.6): `<file>-poster.jpg`,
/// `<file>.jpg`, then `poster.jpg`/`folder.jpg` when the film has a folder of
/// its own (never the source root, which holds everyone's files).
fn refresh_local_art(
    tx: &Transaction<'_>,
    movie_id: i64,
    root: &Path,
    listing: &Listing,
) -> Result<()> {
    let mut stmt =
        tx.prepare("SELECT path FROM file WHERE movie_id = ?1 AND missing = 0 ORDER BY part")?;
    let files: Vec<PathBuf> = stmt
        .query_map([movie_id], |r| r.get::<_, String>(0))?
        .filter_map(Result::ok)
        .map(PathBuf::from)
        .collect();
    drop(stmt);
    let Some(first) = files.first() else {
        return Ok(());
    };
    let dir = first.parent().unwrap_or(Path::new("/"));
    let stem = first
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or_default();
    let alone = dir != root && folder_holds_one_film(listing, dir, &files);

    let pick = |names: &[String]| {
        names
            .iter()
            .flat_map(|n| ["jpg", "jpeg", "png", "webp"].map(|ext| dir.join(format!("{n}.{ext}"))))
            .find(|p| listing.is_file(p))
            .map(|p| p.to_string_lossy().into_owned())
    };
    let mut poster_names = vec![format!("{stem}-poster"), stem.to_owned()];
    let mut fanart_names = vec![format!("{stem}-fanart")];
    if alone {
        poster_names.extend(["poster".into(), "folder".into(), "cover".into()]);
        fanart_names.extend(["fanart".into(), "backdrop".into()]);
    }
    tx.execute(
        "UPDATE movie SET poster = ?2, fanart = ?3, local_logo = ?4 WHERE id = ?1",
        params![
            movie_id,
            pick(&poster_names),
            pick(&fanart_names),
            if alone { pick(&["logo".into()]) } else { None }
        ],
    )?;
    Ok(())
}

fn folder_holds_one_film(listing: &Listing, dir: &Path, film_files: &[PathBuf]) -> bool {
    listing.files_in(dir).all(|p| {
        let video = p
            .extension()
            .and_then(|x| x.to_str())
            .is_some_and(|x| VIDEO_EXTENSIONS.contains(&x.to_ascii_lowercase().as_str()));
        !video || film_files.iter().any(|f| f == p) || should_ignore(p)
    })
}
