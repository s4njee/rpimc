//! Files opened from a share's folders (the Files screen). One the library
//! holds plays as its film or episode, sharing resume and watched; any other
//! is a loose file with its own play state.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use rusqlite::{OptionalExtension, params};

use crate::{Item, Library, MovieFile, PlayState, scan};

impl Library {
    /// The item a file plays as, and its file id for a film or episode.
    /// `paths` are the names the file goes by. None: never played, unknown.
    pub fn item_at(&self, paths: &[PathBuf]) -> Result<Option<(Item, Option<i64>)>> {
        let conn = self.db.lock();
        // Parts of a stack stay loose: opening CD2 must not start at CD1.
        let mut held = conn.prepare_cached(
            "SELECT id, movie_id, episode_id FROM file
             WHERE path = ?1 AND missing = 0 AND part = 0",
        )?;
        for path in paths {
            let row = held
                .query_row([path.to_string_lossy()], |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, Option<i64>>(1)?,
                        r.get::<_, Option<i64>>(2)?,
                    ))
                })
                .optional()?;
            match row {
                Some((file, Some(movie), _)) => return Ok(Some((Item::Movie(movie), Some(file)))),
                Some((file, _, Some(ep))) => return Ok(Some((Item::Episode(ep), Some(file)))),
                _ => {}
            }
        }
        let mut loose = conn.prepare_cached("SELECT id FROM loose_file WHERE path = ?1")?;
        for path in paths {
            let id = loose
                .query_row([path.to_string_lossy()], |r| r.get(0))
                .optional()?;
            if let Some(id) = id {
                return Ok(Some((Item::File(id), None)));
            }
        }
        Ok(None)
    }

    /// [`Library::item_at`] for a file about to be played or marked: a loose
    /// one is recorded at `path`, where it can be read now (the share it was
    /// last opened through may not be mounted).
    pub fn open_item_at(&self, path: &Path, paths: &[PathBuf]) -> Result<(Item, Option<i64>)> {
        let known = self.item_at(paths)?;
        let conn = self.db.lock();
        match known {
            Some((Item::File(id), _)) => {
                conn.execute(
                    "UPDATE OR REPLACE loose_file SET path = ?2 WHERE id = ?1",
                    params![id, path.to_string_lossy()],
                )?;
                Ok((Item::File(id), None))
            }
            Some(held) => Ok(held),
            None => {
                conn.execute(
                    "INSERT INTO loose_file (path) VALUES (?1)",
                    [path.to_string_lossy()],
                )?;
                Ok((Item::File(conn.last_insert_rowid()), None))
            }
        }
    }

    fn loose_path(&self, id: i64) -> Result<String> {
        self.db
            .lock()
            .query_row("SELECT path FROM loose_file WHERE id = ?1", [id], |r| {
                r.get(0)
            })
            .context("no such file")
    }

    pub(crate) fn loose_title(&self, id: i64) -> Result<String> {
        let path = self.loose_path(id)?;
        let stem = Path::new(&path).file_stem();
        Ok(stem.map_or(path.clone(), |s| s.to_string_lossy().into_owned()))
    }

    pub(crate) fn loose_files(&self, id: i64) -> Result<Vec<MovieFile>> {
        Ok(vec![MovieFile {
            id,
            path: self.loose_path(id)?,
            edition: None,
            part: 0,
            probe: None,
        }])
    }

    pub(crate) fn loose_playstate(&self, id: i64) -> Result<PlayState> {
        Ok(self
            .db
            .lock()
            .query_row(
                "SELECT position_s, duration_s, watched, play_count FROM loose_file WHERE id = ?1",
                [id],
                |r| {
                    Ok(PlayState {
                        position_s: r.get(0)?,
                        duration_s: r.get(1)?,
                        watched: r.get(2)?,
                        play_count: r.get(3)?,
                    })
                },
            )
            .optional()?
            .unwrap_or_default())
    }

    pub(crate) fn save_loose_progress(
        &self,
        id: i64,
        position_s: f64,
        duration_s: Option<f64>,
    ) -> Result<()> {
        self.db.lock().execute(
            "UPDATE loose_file SET position_s = ?2, duration_s = COALESCE(?3, duration_s),
                 last_played = ?4 WHERE id = ?1",
            params![id, position_s, duration_s, scan::now()],
        )?;
        Ok(())
    }

    pub(crate) fn set_loose_watched(&self, id: i64, watched: bool) -> Result<()> {
        let conn = self.db.lock();
        if watched {
            conn.execute(
                "UPDATE loose_file SET position_s = 0, watched = 1, play_count = play_count + 1,
                     last_played = ?2 WHERE id = ?1",
                params![id, scan::now()],
            )?;
        } else {
            conn.execute("UPDATE loose_file SET watched = 0 WHERE id = ?1", [id])?;
        }
        Ok(())
    }
}
