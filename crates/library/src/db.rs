//! SQLite storage. One connection behind a mutex: callers on the async side
//! go through `spawn_blocking`.

use std::path::Path;
use std::sync::{Mutex, MutexGuard};

use anyhow::{Context, Result};
use rusqlite::Connection;

/// Schema versions in order; `PRAGMA user_version` records how many ran.
const MIGRATIONS: &[&str] = &[
    // 1: sources, movies, files, play state (plan.md section 3, movies only).
    r#"
    CREATE TABLE source (
        id    INTEGER PRIMARY KEY,
        path  TEXT NOT NULL UNIQUE,
        kind  TEXT NOT NULL CHECK (kind IN ('movies', 'shows', 'anime')),
        name  TEXT NOT NULL
    );
    CREATE TABLE movie (
        id          INTEGER PRIMARY KEY,
        -- Normalised title|year from the file name: versions of a film share it.
        group_key   TEXT NOT NULL UNIQUE,
        title       TEXT NOT NULL,
        sort_title  TEXT NOT NULL,
        year        INTEGER,
        added_at    INTEGER NOT NULL,
        match_state TEXT NOT NULL DEFAULT 'pending',
        poster      TEXT,
        fanart      TEXT
    );
    CREATE TABLE file (
        id            INTEGER PRIMARY KEY,
        source_id     INTEGER NOT NULL REFERENCES source(id) ON DELETE CASCADE,
        path          TEXT NOT NULL UNIQUE,
        size          INTEGER NOT NULL,
        mtime         INTEGER NOT NULL,
        missing       INTEGER NOT NULL DEFAULT 0,
        movie_id      INTEGER REFERENCES movie(id) ON DELETE SET NULL,
        edition       TEXT,
        -- Stack part (cd1 = 1); 0 for a single file.
        part          INTEGER NOT NULL DEFAULT 0,
        probe         TEXT,
        width         INTEGER,
        height        INTEGER,
        fps           REAL,
        hdr           TEXT,
        duration_s    REAL
    );
    CREATE INDEX file_movie ON file(movie_id);
    CREATE INDEX file_unprobed ON file(id) WHERE probe IS NULL AND missing = 0;
    CREATE TABLE playstate (
        movie_id    INTEGER PRIMARY KEY REFERENCES movie(id) ON DELETE CASCADE,
        position_s  REAL NOT NULL DEFAULT 0,
        duration_s  REAL,
        watched     INTEGER NOT NULL DEFAULT 0,
        play_count  INTEGER NOT NULL DEFAULT 0,
        last_played INTEGER
    );
    "#,
];

pub(crate) struct Db(Mutex<Connection>);

impl Db {
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
        }
        let conn = Connection::open(path).with_context(|| format!("opening {}", path.display()))?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        Self::init(conn)
    }

    pub fn open_in_memory() -> Result<Self> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(mut conn: Connection) -> Result<Self> {
        conn.pragma_update(None, "foreign_keys", true)?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        let done: i64 = conn.pragma_query_value(None, "user_version", |r| r.get(0))?;
        for (i, sql) in MIGRATIONS.iter().enumerate().skip(done as usize) {
            let tx = conn.transaction()?;
            tx.execute_batch(sql)
                .with_context(|| format!("migration {}", i + 1))?;
            tx.pragma_update(None, "user_version", i as i64 + 1)?;
            tx.commit()?;
        }
        Ok(Self(Mutex::new(conn)))
    }

    pub fn lock(&self) -> MutexGuard<'_, Connection> {
        // A panic while holding the lock leaves SQLite consistent (statements
        // are atomic), so a poisoned mutex is still safe to use.
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
}
