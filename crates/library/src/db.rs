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
    // 4: TV shows and anime (plan.md M3): series, episodes, their play state
    // and scrape jobs.
    r#"
    CREATE TABLE series (
        id                INTEGER PRIMARY KEY,
        source_id         INTEGER NOT NULL REFERENCES source(id) ON DELETE CASCADE,
        kind              TEXT NOT NULL CHECK (kind IN ('shows', 'anime')),
        -- Normalised title: season folders of one show share it.
        group_key         TEXT NOT NULL,
        title             TEXT NOT NULL,
        sort_title        TEXT NOT NULL,
        year              INTEGER,
        added_at          INTEGER NOT NULL,
        match_state       TEXT NOT NULL DEFAULT 'pending',
        -- A top-level folder of the series, for its local artwork.
        folder            TEXT,
        poster            TEXT,
        fanart            TEXT,
        provider_poster   TEXT,
        provider_backdrop TEXT,
        logo              TEXT,
        tmdb_id           INTEGER,
        anilist_id        INTEGER,
        imdb_id           TEXT,
        original_title    TEXT,
        overview          TEXT,
        genres            TEXT NOT NULL DEFAULT '[]',
        status            TEXT,
        first_air_date    TEXT,
        locked            TEXT NOT NULL DEFAULT '[]',
        matched_at        INTEGER,
        UNIQUE (source_id, group_key)
    );
    CREATE TABLE episode (
        id          INTEGER PRIMARY KEY,
        series_id   INTEGER NOT NULL REFERENCES series(id) ON DELETE CASCADE,
        -- NULL season: absolute numbering (anime); 0: specials.
        season      INTEGER,
        episode     INTEGER,
        episode_end INTEGER,
        air_date    TEXT,
        title       TEXT,
        overview    TEXT,
        still       TEXT,
        -- Identity within the series: s1e5, a13 (absolute), d2005-07-27, f:<name>.
        name_key    TEXT NOT NULL,
        UNIQUE (series_id, name_key)
    );
    ALTER TABLE file ADD COLUMN episode_id INTEGER REFERENCES episode(id) ON DELETE SET NULL;
    CREATE INDEX file_episode ON file(episode_id);
    CREATE TABLE episode_playstate (
        episode_id  INTEGER PRIMARY KEY REFERENCES episode(id) ON DELETE CASCADE,
        position_s  REAL NOT NULL DEFAULT 0,
        duration_s  REAL,
        watched     INTEGER NOT NULL DEFAULT 0,
        play_count  INTEGER NOT NULL DEFAULT 0,
        last_played INTEGER
    );
    -- 'tmdb' for shows, 'anilist' for anime.
    CREATE TABLE series_job (
        id           INTEGER PRIMARY KEY,
        series_id    INTEGER NOT NULL REFERENCES series(id) ON DELETE CASCADE,
        provider     TEXT NOT NULL,
        state        TEXT NOT NULL DEFAULT 'pending' CHECK (state IN ('pending', 'done', 'failed')),
        attempts     INTEGER NOT NULL DEFAULT 0,
        next_attempt INTEGER NOT NULL DEFAULT 0,
        last_error   TEXT,
        UNIQUE (series_id, provider)
    );
    "#,
    // 5: which name rules a source was last placed with (names::NAME_RULES).
    r#"
    ALTER TABLE source ADD COLUMN name_rules INTEGER NOT NULL DEFAULT 0;
    "#,
    // 6: series metadata from AniList and TMDB TV; episode stills fetched
    // when first shown (thousands of them, most never looked at).
    r#"
    ALTER TABLE series ADD COLUMN format TEXT;
    ALTER TABLE series ADD COLUMN score REAL;
    ALTER TABLE series ADD COLUMN certification TEXT;
    ALTER TABLE series ADD COLUMN next_episode INTEGER;
    ALTER TABLE series ADD COLUMN next_airing_at INTEGER;
    ALTER TABLE episode ADD COLUMN still_url TEXT;
    ALTER TABLE episode ADD COLUMN runtime_min INTEGER;
    "#,
    // 7: folders merged into another series with the same provider id, so a
    // rescan finds the merged series instead of recreating the old one.
    r#"
    CREATE TABLE series_alias (
        source_id INTEGER NOT NULL REFERENCES source(id) ON DELETE CASCADE,
        group_key TEXT NOT NULL,
        series_id INTEGER NOT NULL REFERENCES series(id) ON DELETE CASCADE,
        PRIMARY KEY (source_id, group_key)
    );
    "#,
    // 8: anime episodes onto TMDB (S2.6). The community AniList → TMDB list,
    // each anime series' AniList sequel chain, and episode name keys folded
    // into another episode of the series (absolute "05" is S01E05).
    r#"
    CREATE TABLE anime_map (
        anilist_id  INTEGER PRIMARY KEY,
        tmdb_tv     INTEGER,
        tmdb_movie  INTEGER,
        season      INTEGER,
        offset      INTEGER
    );
    CREATE TABLE kv (
        key   TEXT PRIMARY KEY,
        value TEXT NOT NULL
    );
    ALTER TABLE series ADD COLUMN chain TEXT;
    CREATE TABLE episode_alias (
        series_id  INTEGER NOT NULL REFERENCES series(id) ON DELETE CASCADE,
        name_key   TEXT NOT NULL,
        episode_id INTEGER NOT NULL REFERENCES episode(id) ON DELETE CASCADE,
        PRIMARY KEY (series_id, name_key)
    );
    "#,
    // 9: the first folding put other seasons' and spin-offs' "01" on
    // S01E01. Unfold everything; name rules v3 re-place the files on the
    // next scan, which queues the series to fold again under stricter rules.
    r#"
    DELETE FROM episode_alias;
    "#,
    // 10: episode fields from the owner's NFO, which providers leave alone;
    // and a 'local' job per series that reads its overrides without any
    // provider (shows never reached them without a TMDB key).
    r#"
    ALTER TABLE episode ADD COLUMN local INTEGER NOT NULL DEFAULT 0;
    INSERT OR IGNORE INTO series_job (series_id, provider) SELECT id, 'local' FROM series;
    "#,
    // 11: retain AniList titles in all scripts for local library search.
    r#"
    ALTER TABLE series ADD COLUMN alternate_titles TEXT NOT NULL DEFAULT '[]';
    UPDATE series_job SET state = 'pending', attempts = 0, next_attempt = 0
     WHERE provider = 'anilist' AND series_id IN (SELECT id FROM series WHERE anilist_id IS NOT NULL);
    "#,
    // 12: folders added in Settings and each source's last scan status.
    r#"
    ALTER TABLE source ADD COLUMN managed INTEGER NOT NULL DEFAULT 0;
    ALTER TABLE source ADD COLUMN health TEXT NOT NULL DEFAULT 'checking';
    "#,
    // 13: owner-provided season descriptions and artwork.
    r#"
    CREATE TABLE local_season (
        series_id INTEGER NOT NULL REFERENCES series(id) ON DELETE CASCADE,
        season INTEGER NOT NULL,
        title TEXT,
        overview TEXT,
        PRIMARY KEY (series_id, season)
    );
    ALTER TABLE movie ADD COLUMN local_logo TEXT;
    ALTER TABLE series ADD COLUMN local_logo TEXT;
    ALTER TABLE source ADD COLUMN sidecar_stamp TEXT;
    INSERT OR IGNORE INTO scrape_job (movie_id, provider) SELECT id, 'local' FROM movie;
    UPDATE series_job SET state = 'pending', attempts = 0, next_attempt = 0 WHERE provider = 'local';
    "#,
    // 14: one physical file can supply several episodes in a named range.
    r#"
    CREATE TABLE episode_file_link (
        file_id INTEGER NOT NULL REFERENCES file(id) ON DELETE CASCADE,
        episode_id INTEGER NOT NULL REFERENCES episode(id) ON DELETE CASCADE,
        PRIMARY KEY (file_id, episode_id)
    );
    CREATE INDEX episode_file_link_episode ON episode_file_link(episode_id);
    CREATE VIEW episode_media AS
        SELECT id, path, missing, height, hdr, duration_s, edition, part, probe, episode_id FROM file WHERE episode_id IS NOT NULL
        UNION ALL
        SELECT f.id, f.path, f.missing, f.height, f.hdr, f.duration_s, f.edition, f.part, f.probe, e.episode_id
        FROM episode_file_link e JOIN file f ON f.id = e.file_id WHERE f.episode_id != e.episode_id;
    "#,
    // 15: Kodi episode locks are per field; TMDB can fill the other fields.
    r#"
    UPDATE episode SET local = 7 WHERE local = 1;
    ALTER TABLE series ADD COLUMN cast_json TEXT NOT NULL DEFAULT '[]';
    "#,
    // 16: only identity sidecars need to re-place unchanged videos.
    r#"
    ALTER TABLE source ADD COLUMN stable_id_stamp TEXT;
    "#,
    // 17: distinguish the SDR, HDR10 and HLG base layers of profile 8.
    r#"
    UPDATE file SET probe = NULL WHERE hdr = 'dv8';
    "#,
    // 18: an unmounted share must never be scanned as a local directory.
    "ALTER TABLE source ADD COLUMN network_mount TEXT;",
    // 19: play state of files played from a share's folders that no source
    // holds (the Files screen).
    r#"
    CREATE TABLE loose_file (
        id          INTEGER PRIMARY KEY,
        path        TEXT NOT NULL UNIQUE,
        position_s  REAL NOT NULL DEFAULT 0,
        duration_s  REAL,
        watched     INTEGER NOT NULL DEFAULT 0,
        play_count  INTEGER NOT NULL DEFAULT 0,
        last_played INTEGER
    );
    "#,
    // 20: games. The source table is rebuilt because its CHECK listed the
    // kinds; SourceKind is what limits them now.
    r#"
    CREATE TABLE source_new (
        id              INTEGER PRIMARY KEY,
        path            TEXT NOT NULL UNIQUE,
        kind            TEXT NOT NULL,
        name            TEXT NOT NULL,
        origin          TEXT NOT NULL DEFAULT 'config' CHECK (origin IN ('config', 'zeroconf')),
        enabled         INTEGER NOT NULL DEFAULT 1,
        name_rules      INTEGER NOT NULL DEFAULT 0,
        managed         INTEGER NOT NULL DEFAULT 0,
        health          TEXT NOT NULL DEFAULT 'checking',
        sidecar_stamp   TEXT,
        stable_id_stamp TEXT,
        network_mount   TEXT
    );
    INSERT INTO source_new (id, path, kind, name, origin, enabled, name_rules, managed, health,
                            sidecar_stamp, stable_id_stamp, network_mount)
        SELECT id, path, kind, name, origin, enabled, name_rules, managed, health,
               sidecar_stamp, stable_id_stamp, network_mount FROM source;
    DROP TABLE source;
    ALTER TABLE source_new RENAME TO source;
    CREATE TABLE game (
        id          INTEGER PRIMARY KEY,
        source_id   INTEGER NOT NULL REFERENCES source(id) ON DELETE CASCADE,
        path        TEXT NOT NULL UNIQUE,
        size        INTEGER NOT NULL,
        mtime       INTEGER NOT NULL,
        missing     INTEGER NOT NULL DEFAULT 0,
        -- A console's key in games.rs, or 'other'.
        console     TEXT NOT NULL,
        title       TEXT NOT NULL,
        sort_title  TEXT NOT NULL,
        detail      TEXT,
        added_at    INTEGER NOT NULL,
        play_count  INTEGER NOT NULL DEFAULT 0,
        last_played INTEGER
    );
    CREATE INDEX game_source ON game(source_id);
    "#,
];

pub(crate) struct Db(Mutex<Connection>);

pub(crate) fn schema_version() -> usize {
    MIGRATIONS.len()
}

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
        // Off while migrating: dropping a table to rebuild it would otherwise
        // delete every row that refers to it.
        conn.pragma_update(None, "foreign_keys", false)?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        let done: i64 = conn.pragma_query_value(None, "user_version", |r| r.get(0))?;
        for (i, sql) in MIGRATIONS.iter().enumerate().skip(done as usize) {
            let tx = conn.transaction()?;
            tx.execute_batch(sql)
                .with_context(|| format!("migration {}", i + 1))?;
            tx.pragma_update(None, "user_version", i as i64 + 1)?;
            tx.commit()?;
        }
        conn.pragma_update(None, "foreign_keys", true)?;
        Ok(Self(Mutex::new(conn)))
    }

    pub fn lock(&self) -> MutexGuard<'_, Connection> {
        // A panic while holding the lock leaves SQLite consistent (statements
        // are atomic), so a poisoned mutex is still safe to use.
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adding_games_keeps_the_library() {
        let conn = Connection::open_in_memory().unwrap();
        for sql in &MIGRATIONS[..19] {
            conn.execute_batch(sql).unwrap();
        }
        conn.pragma_update(None, "user_version", 19).unwrap();
        conn.execute_batch(
            "INSERT INTO source (id, path, kind, name, managed, network_mount)
                 VALUES (7, '/films', 'movies', 'Films', 1, '/films');
             INSERT INTO movie (id, group_key, title, sort_title, added_at) VALUES (3, 'k', 'T', 't', 0);
             INSERT INTO file (source_id, path, size, mtime, movie_id) VALUES (7, '/films/a.mkv', 1, 1, 3);",
        )
        .unwrap();
        let db = Db::init(conn).unwrap();
        let conn = db.lock();
        let row: (i64, String, i64) = conn
            .query_row(
                "SELECT s.managed, s.network_mount, f.movie_id FROM file f JOIN source s ON s.id = f.source_id",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        assert_eq!(row, (1, "/films".into(), 3));
        // Deleting a source still takes its files along.
        conn.execute("DELETE FROM source", []).unwrap();
        let files: i64 = conn
            .query_row("SELECT COUNT(*) FROM file", [], |r| r.get(0))
            .unwrap();
        assert_eq!(files, 0);
    }
}
