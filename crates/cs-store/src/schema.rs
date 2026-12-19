//! Schema definition and migrations.
//!
//! The schema version lives in the meta table and is checked on every open. A
//! database written by a newer build is refused rather than silently corrupted.

use rusqlite::Connection;

use crate::error::StoreError;

/// Ordered list of schema migrations; index plus one is the schema version.
pub const MIGRATIONS: &[&str] = &[
    MIGRATION_V1,
    MIGRATION_V2,
    MIGRATION_V3,
    MIGRATION_V4,
    MIGRATION_V5,
    MIGRATION_V6,
    MIGRATION_V7,
    MIGRATION_V8,
];

/// Version this build writes.
pub const CURRENT_VERSION: u32 = 8;

/// Dense perceptual-hash sequence sampled on the same keyframe grid as AI.
const MIGRATION_V8: &str = "
CREATE TABLE IF NOT EXISTS dense_visual (
    file_id   INTEGER NOT NULL REFERENCES files(id) ON DELETE CASCADE,
    frame_idx INTEGER NOT NULL,
    ts_ms     INTEGER NOT NULL,
    phash     BLOB    NOT NULL,
    phash_rot90 BLOB,
    phash_rot270 BLOB,
    quality   INTEGER NOT NULL,
    PRIMARY KEY (file_id, frame_idx)
) WITHOUT ROWID;
";

/// Real presentation timestamps for dense embedding frames.
///
/// Old rows leave this NULL and are backfilled from the container's keyframe
/// packet list without re-running inference.
const MIGRATION_V7: &str = "
ALTER TABLE dense_frames ADD COLUMN ts_ms INTEGER;
";

/// Additional geometric views of every sampled frame.
///
/// The original columns keep their meaning; old rows read the new columns as
/// NULL and are filled by the visual backfill path on the next scan.
const MIGRATION_V6: &str = "
ALTER TABLE visual_samples ADD COLUMN phash_rot90 BLOB;
ALTER TABLE visual_samples ADD COLUMN phash_rot270 BLOB;
ALTER TABLE visual_samples ADD COLUMN phash_square BLOB;
";

/// Records shared intervals on the clip timeline alongside the source intervals.
///
/// A pair can align through multiple offsets when one of the files contains an
/// insertion, so the clip position of every shared stretch cannot be recovered
/// from the single offset_ms value.
const MIGRATION_V5: &str = "
ALTER TABLE pairs ADD COLUMN clip_segments BLOB;
";

/// Records the embedding sampling interval per file.
const MIGRATION_V4: &str = "
CREATE TABLE IF NOT EXISTS dense_grids (
    file_id     INTEGER PRIMARY KEY REFERENCES files(id) ON DELETE CASCADE,
    interval_ms INTEGER NOT NULL
);
";

/// Adds the insertion-order column to the groups table.
///
/// Group members must read back in the order the clusterer produced them, source
/// first. Ordering by role instead sorted them alphabetically, which placed every
/// clip ahead of the source it came from.
const MIGRATION_V3: &str = "
ALTER TABLE groups ADD COLUMN seq INTEGER NOT NULL DEFAULT 0;
";

/// Adds the relation kind to the groups table.
///
/// Version one stored only the members; the kind was re-derived on read, and that
/// reconstruction could not tell a containment group from a mere similarity group,
/// so every group displayed as "similar" even when all of its pairs were sub-clips.
const MIGRATION_V2: &str = "
ALTER TABLE groups ADD COLUMN kind TEXT NOT NULL DEFAULT 'similar';
";

/// True when the table already carries the column, so a migration can be skipped.
fn column_exists(conn: &Connection, table: &str, column: &str) -> Result<bool, StoreError> {
    let mut stmt = conn.prepare(&format!("PRAGMA table_info({table})"))?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        let name: String = row.get(1)?;
        if name == column {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Initial schema.
const MIGRATION_V1: &str = "
CREATE TABLE meta (
    key   TEXT PRIMARY KEY,
    value TEXT NOT NULL
);

CREATE TABLE files (
    id              INTEGER PRIMARY KEY,
    path            TEXT    NOT NULL UNIQUE,
    size            INTEGER NOT NULL,
    mtime_ns        INTEGER NOT NULL,
    duration_ms     INTEGER,
    width           INTEGER,
    height          INTEGER,
    fps             REAL,
    codec           TEXT,
    bitrate         INTEGER,
    status          TEXT    NOT NULL,
    audio_state     TEXT,
    fingerprint_key TEXT,
    indexed_at      INTEGER
);
CREATE INDEX idx_files_duration ON files(duration_ms);

CREATE TABLE visual_samples (
    file_id     INTEGER NOT NULL REFERENCES files(id) ON DELETE CASCADE,
    sample_idx  INTEGER NOT NULL,
    ts_ms       INTEGER NOT NULL,
    phash       BLOB    NOT NULL,
    phash_flip  BLOB    NOT NULL,
    phash_crop  BLOB,
    border_ltrb BLOB,
    quality     INTEGER NOT NULL,
    PRIMARY KEY (file_id, sample_idx)
) WITHOUT ROWID;

CREATE TABLE audio_words (
    file_id       INTEGER PRIMARY KEY REFERENCES files(id) ON DELETE CASCADE,
    words         BLOB    NOT NULL,
    words_per_sec REAL    NOT NULL,
    state         TEXT    NOT NULL
);

CREATE TABLE dense_frames (
    file_id   INTEGER NOT NULL REFERENCES files(id) ON DELETE CASCADE,
    frame_idx INTEGER NOT NULL,
    embedding BLOB,
    PRIMARY KEY (file_id, frame_idx)
) WITHOUT ROWID;

-- The sampling interval is a property of the file, not something a reader may
-- recompute: the scan derives it from the duration, and a reader that re-derives
-- it from a different rounding lands on a different grid and silently misaligns
-- every offset.
CREATE TABLE dense_grids (
    file_id     INTEGER PRIMARY KEY REFERENCES files(id) ON DELETE CASCADE,
    interval_ms INTEGER NOT NULL
);

CREATE TABLE pairs (
    a_id         INTEGER NOT NULL REFERENCES files(id) ON DELETE CASCADE,
    b_id         INTEGER NOT NULL REFERENCES files(id) ON DELETE CASCADE,
    kind         TEXT    NOT NULL,
    clip_is      TEXT    NOT NULL,
    offset_ms    INTEGER NOT NULL,
    segments     BLOB    NOT NULL,
    visual_score REAL,
    audio_score  REAL,
    ai_score     REAL,
    algorithms   INTEGER NOT NULL,
    settings_key TEXT    NOT NULL,
    PRIMARY KEY (a_id, b_id)
) WITHOUT ROWID;
CREATE INDEX idx_pairs_kind ON pairs(kind);

CREATE TABLE groups (
    group_id  INTEGER NOT NULL,
    seq       INTEGER NOT NULL DEFAULT 0,   -- insertion order, preserved on read
    file_id   INTEGER NOT NULL REFERENCES files(id) ON DELETE CASCADE,
    role      TEXT    NOT NULL,
    offset_ms INTEGER,
    kind      TEXT    NOT NULL DEFAULT 'similar',
    PRIMARY KEY (group_id, file_id)
) WITHOUT ROWID;
";

/// Applies pragmas and every pending migration.
pub fn open(path: &std::path::Path, wal: bool) -> Result<Connection, StoreError> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let conn = Connection::open(path)?;
    configure(&conn, wal)?;
    migrate(&conn)?;
    Ok(conn)
}

/// Opens an in-memory database, used by tests.
pub fn open_memory() -> Result<Connection, StoreError> {
    let conn = Connection::open_in_memory()?;
    configure(&conn, false)?;
    migrate(&conn)?;
    Ok(conn)
}

fn configure(conn: &Connection, wal: bool) -> Result<(), StoreError> {
    conn.execute_batch("PRAGMA foreign_keys = ON;")?;
    if wal {
        conn.execute_batch("PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL;")?;
    }
    Ok(())
}

/// Creates or upgrades the schema.
///
/// A database from a newer build is rejected explicitly; the alternative would be
/// to write rows that the newer build cannot read back.
pub fn migrate(conn: &Connection) -> Result<u32, StoreError> {
    conn.execute(
        "CREATE TABLE IF NOT EXISTS meta (key TEXT PRIMARY KEY, value TEXT NOT NULL)",
        [],
    )?;
    // A missing row means a fresh database; any other error is a real failure and must
    // not be mistaken for version zero, which would replay every migration.
    let current: Option<String> = match conn.query_row(
        "SELECT value FROM meta WHERE key = 'schema_version'",
        [],
        |row| row.get(0),
    ) {
        Ok(v) => Some(v),
        Err(rusqlite::Error::QueryReturnedNoRows) => None,
        Err(e) => return Err(StoreError::Sqlite(e)),
    };
    let version: u32 = current.and_then(|v| v.parse().ok()).unwrap_or(0);

    if version > CURRENT_VERSION {
        return Err(StoreError::FutureSchema {
            found: version,
            supported: CURRENT_VERSION,
        });
    }

    // The whole upgrade runs in one transaction. A migration that failed halfway used to
    // leave the database with some of its statements applied and the version unchanged,
    // so the next start replayed a migration whose `ALTER TABLE ADD COLUMN` then failed
    // for good. With a transaction the failure rolls back and the retry is clean.
    let tx = conn.unchecked_transaction()?;
    for (idx, sql) in MIGRATIONS.iter().enumerate() {
        let target = u32::try_from(idx + 1).unwrap_or(u32::MAX);
        if version >= target {
            continue;
        }
        if idx == 0 && version == 0 {
            // The meta table already exists; the migration creates it again with
            // IF NOT EXISTS semantics being unavailable in raw SQL, so the meta
            // table creation is done separately above.
            let body = sql.replacen("CREATE TABLE meta", "CREATE TABLE IF NOT EXISTS meta", 1);
            tx.execute_batch(&body)?;
        } else if idx == 1 && column_exists(&tx, "groups", "kind")? {
            // The column is already present: either a fresh database built from the
            // current version one script, which includes it, or a database that was
            // upgraded before. ADD COLUMN is not idempotent in SQLite, so the
            // migration is skipped rather than retried.
        } else if idx == 2 && column_exists(&tx, "groups", "seq")? {
            // Same reasoning as above for the insertion-order column.
        } else if idx == 4 && column_exists(&tx, "pairs", "clip_segments")? {
            // The clip-side interval column is already present.
        } else if idx == 5 && column_exists(&tx, "visual_samples", "phash_rot90")? {
            // The geometric-view columns are already present.
        } else if idx == 6 && column_exists(&tx, "dense_frames", "ts_ms")? {
            // Real dense timestamps are already present.
        } else if idx == 7 && column_exists(&tx, "dense_visual", "phash")? {
            // Dense visual table already exists.
        } else {
            tx.execute_batch(sql)?;
        }
        tx.execute(
            "INSERT INTO meta (key, value) VALUES ('schema_version', ?1)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            [target.to_string()],
        )?;
    }
    tx.commit()?;
    Ok(CURRENT_VERSION)
}

/// Reads one meta value.
pub fn meta_get(conn: &Connection, key: &str) -> Result<Option<String>, StoreError> {
    let mut stmt = conn.prepare("SELECT value FROM meta WHERE key = ?1")?;
    let mut rows = stmt.query([key])?;
    match rows.next()? {
        Some(row) => Ok(Some(row.get(0)?)),
        None => Ok(None),
    }
}

/// Writes one meta value.
pub fn meta_set(conn: &Connection, key: &str, value: &str) -> Result<(), StoreError> {
    conn.execute(
        "INSERT INTO meta (key, value) VALUES (?1, ?2)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        [key, value],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_fresh_database_reaches_the_current_version() {
        let conn = open_memory().unwrap();
        let v = meta_get(&conn, "schema_version").unwrap();
        assert_eq!(v, Some(CURRENT_VERSION.to_string()));
    }

    #[test]
    fn all_tables_exist() {
        let conn = open_memory().unwrap();
        for table in [
            "meta",
            "files",
            "visual_samples",
            "audio_words",
            "dense_frames",
            "pairs",
            "groups",
        ] {
            let count: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name=?1",
                    [table],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(count, 1, "table {table} is missing");
        }
    }

    #[test]
    fn migration_is_idempotent() {
        let conn = open_memory().unwrap();
        let again = migrate(&conn).unwrap();
        assert_eq!(again, CURRENT_VERSION);
    }

    #[test]
    fn a_future_schema_is_refused() {
        let conn = open_memory().unwrap();
        meta_set(&conn, "schema_version", "99").unwrap();
        let err = migrate(&conn);
        assert!(matches!(
            err,
            Err(StoreError::FutureSchema { found: 99, .. })
        ));
    }

    #[test]
    fn foreign_keys_cascade() {
        let conn = open_memory().unwrap();
        conn.execute(
            "INSERT INTO files (id, path, size, mtime_ns, status) VALUES (1, 'a.mp4', 10, 0, 'ok')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO visual_samples (file_id, sample_idx, ts_ms, phash, phash_flip, quality)
             VALUES (1, 0, 0, x'00', x'00', 80)",
            [],
        )
        .unwrap();
        conn.execute("DELETE FROM files WHERE id = 1", []).unwrap();
        let left: i64 = conn
            .query_row("SELECT COUNT(*) FROM visual_samples", [], |row| row.get(0))
            .unwrap();
        assert_eq!(left, 0);
    }
}
