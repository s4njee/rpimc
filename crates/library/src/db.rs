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
    // 2: metadata from NFOs and providers, credits, ratings, scrape jobs
    // (plan.md 3 and 4, M2).
    r#"
    ALTER TABLE movie ADD COLUMN tmdb_id INTEGER;
    ALTER TABLE movie ADD COLUMN imdb_id TEXT;
    ALTER TABLE movie ADD COLUMN original_title TEXT;
    ALTER TABLE movie ADD COLUMN overview TEXT;
    ALTER TABLE movie ADD COLUMN tagline TEXT;
    ALTER TABLE movie ADD COLUMN runtime_min INTEGER;
    ALTER TABLE movie ADD COLUMN release_date TEXT;
    ALTER TABLE movie ADD COLUMN genres TEXT NOT NULL DEFAULT '[]';
    ALTER TABLE movie ADD COLUMN certification TEXT;
    ALTER TABLE movie ADD COLUMN collection TEXT;
    ALTER TABLE movie ADD COLUMN directors TEXT NOT NULL DEFAULT '[]';
    ALTER TABLE movie ADD COLUMN writers TEXT NOT NULL DEFAULT '[]';
    -- Downloaded artwork (originals in the data dir). Local files stay in
    -- poster/fanart and always win.
    ALTER TABLE movie ADD COLUMN provider_poster TEXT;
    ALTER TABLE movie ADD COLUMN provider_backdrop TEXT;
    ALTER TABLE movie ADD COLUMN logo TEXT;
    -- Fields the owner set (NFO or by hand): refreshes leave them alone.
    ALTER TABLE movie ADD COLUMN locked TEXT NOT NULL DEFAULT '[]';
    ALTER TABLE movie ADD COLUMN matched_at INTEGER;
    CREATE UNIQUE INDEX movie_tmdb ON movie(tmdb_id) WHERE tmdb_id IS NOT NULL;

    -- Group keys of films merged into another (same TMDB id), so a rescan
    -- finds the merged film instead of recreating the old one.
    CREATE TABLE movie_alias (
        group_key TEXT PRIMARY KEY,
        movie_id  INTEGER NOT NULL REFERENCES movie(id) ON DELETE CASCADE
    );
    CREATE TABLE credit (
        movie_id  INTEGER NOT NULL REFERENCES movie(id) ON DELETE CASCADE,
        ord       INTEGER NOT NULL,
        name      TEXT NOT NULL,
        character TEXT,
        PRIMARY KEY (movie_id, ord)
    );
    CREATE TABLE rating (
        movie_id   INTEGER NOT NULL REFERENCES movie(id) ON DELETE CASCADE,
        source     TEXT NOT NULL,
        value      REAL NOT NULL,
        max        REAL NOT NULL,
        votes      INTEGER,
        fetched_at INTEGER NOT NULL,
        PRIMARY KEY (movie_id, source)
    );
    -- 'tmdb' matches and fetches details and artwork; 'omdb' fetches ratings.
    CREATE TABLE scrape_job (
        id           INTEGER PRIMARY KEY,
        movie_id     INTEGER NOT NULL REFERENCES movie(id) ON DELETE CASCADE,
        provider     TEXT NOT NULL,
        state        TEXT NOT NULL DEFAULT 'pending' CHECK (state IN ('pending', 'done', 'failed')),
        attempts     INTEGER NOT NULL DEFAULT 0,
        next_attempt INTEGER NOT NULL DEFAULT 0,
        last_error   TEXT,
        UNIQUE (movie_id, provider)
    );
    INSERT INTO scrape_job (movie_id, provider) SELECT id, 'tmdb' FROM movie;
    "#,
    // 3: sources found by zeroconf beside configured ones (plan.md L1.2).
    r#"
    ALTER TABLE source ADD COLUMN origin TEXT NOT NULL DEFAULT 'config' CHECK (origin IN ('config', 'zeroconf'));
    ALTER TABLE source ADD COLUMN enabled INTEGER NOT NULL DEFAULT 1;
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
