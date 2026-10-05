use rusqlite::Connection;

use crate::engine::catalog::CatalogError;

pub const CURRENT_SCHEMA_VERSION: i32 = 2;

const DDL_SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS events (
    seq            INTEGER PRIMARY KEY AUTOINCREMENT,
    stream_id      TEXT    NOT NULL,
    version        INTEGER NOT NULL,
    event_type     TEXT    NOT NULL,
    schema_ver     INTEGER NOT NULL,
    payload        TEXT    NOT NULL CHECK (json_valid(payload)),
    causation_id   TEXT,
    correlation_id TEXT,
    recorded_at    TEXT    NOT NULL,
    UNIQUE (stream_id, version)
);
CREATE INDEX IF NOT EXISTS idx_events_stream ON events (stream_id, version);
CREATE INDEX IF NOT EXISTS idx_events_recorded_at ON events (recorded_at);
CREATE INDEX IF NOT EXISTS idx_events_causation ON events (causation_id);

CREATE TABLE IF NOT EXISTS consumer_checkpoints (
    consumer   TEXT PRIMARY KEY,
    seq        INTEGER NOT NULL,
    updated_at TEXT NOT NULL
);
"#;

const MIGRATION_V1_TO_V2: &str = r#"
CREATE TABLE IF NOT EXISTS consumer_checkpoints (
    consumer   TEXT PRIMARY KEY,
    seq        INTEGER NOT NULL,
    updated_at TEXT NOT NULL
);
PRAGMA user_version = 2;
"#;

/// Configures SQLite connection pragmas and applies schema migrations.
pub fn initialize_database(conn: &Connection) -> Result<(), CatalogError> {
    conn.execute_batch(
        "PRAGMA journal_mode = WAL;
         PRAGMA synchronous = FULL;
         PRAGMA busy_timeout = 5000;
         PRAGMA foreign_keys = ON;",
    )
    .map_err(|e| CatalogError::Storage(format!("Failed to set PRAGMAs: {}", e)))?;

    let user_version: i32 = conn
        .query_row("PRAGMA user_version;", [], |row| row.get(0))
        .map_err(|e| CatalogError::Storage(format!("Failed to query user_version: {}", e)))?;

    match user_version {
        0 => {
            conn.execute_batch(DDL_SCHEMA).map_err(|e| {
                CatalogError::Storage(format!("Failed to execute schema DDL: {}", e))
            })?;
            conn.execute_batch(&format!(
                "PRAGMA user_version = {};",
                CURRENT_SCHEMA_VERSION
            ))
            .map_err(|e| CatalogError::Storage(format!("Failed to update user_version: {}", e)))?;
        }
        1 => {
            // Migrate v1 -> v2
            conn.execute_batch(MIGRATION_V1_TO_V2).map_err(|e| {
                CatalogError::Storage(format!("Failed to migrate database v1 to v2: {}", e))
            })?;
        }
        v if v == CURRENT_SCHEMA_VERSION => {
            // Already at current schema version.
        }
        v if v > CURRENT_SCHEMA_VERSION => {
            return Err(CatalogError::Storage(format!(
                "Cannot open catalog event log because database version {} is newer than supported version {}. To fix, upgrade baoclaw.",
                v, CURRENT_SCHEMA_VERSION
            )));
        }
        other => {
            return Err(CatalogError::Storage(format!(
                "Corrupt database user_version: {}",
                other
            )));
        }
    }

    conn.execute_batch(
        "CREATE INDEX IF NOT EXISTS idx_events_recorded_at ON events (recorded_at);
         CREATE INDEX IF NOT EXISTS idx_events_causation ON events (causation_id);",
    )
    .map_err(|e| CatalogError::Storage(format!("Failed to ensure indexes: {}", e)))?;

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::Connection;

    #[test]
    fn test_initialize_fresh_db() {
        let conn = Connection::open_in_memory().unwrap();
        initialize_database(&conn).expect("initialization should succeed");

        let version: i32 = conn
            .query_row("PRAGMA user_version;", [], |r| r.get(0))
            .unwrap();
        assert_eq!(version, CURRENT_SCHEMA_VERSION);

        // Verify table exists and constraints work
        let count: i64 = conn
            .query_row("SELECT count(*) FROM events;", [], |r| r.get(0))
            .unwrap();
        assert_eq!(count, 0);
    }

    #[test]
    fn test_initialize_idempotent() {
        let conn = Connection::open_in_memory().unwrap();
        initialize_database(&conn).unwrap();
        initialize_database(&conn).unwrap();

        let version: i32 = conn
            .query_row("PRAGMA user_version;", [], |r| r.get(0))
            .unwrap();
        assert_eq!(version, CURRENT_SCHEMA_VERSION);
    }

    #[test]
    fn test_rejects_newer_version() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("PRAGMA user_version = 99;").unwrap();

        let err = initialize_database(&conn).unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains("newer than supported version"));
        assert!(msg.contains("To fix, upgrade baoclaw."));
    }

    #[test]
    fn test_migrate_v1_to_v2() {
        let conn = Connection::open_in_memory().unwrap();
        // Setup v1 schema
        conn.execute_batch(
            "CREATE TABLE events (
                seq INTEGER PRIMARY KEY AUTOINCREMENT,
                stream_id TEXT NOT NULL,
                version INTEGER NOT NULL,
                event_type TEXT NOT NULL,
                schema_ver INTEGER NOT NULL,
                payload TEXT NOT NULL,
                causation_id TEXT,
                correlation_id TEXT,
                recorded_at TEXT NOT NULL,
                UNIQUE (stream_id, version)
            );
            PRAGMA user_version = 1;",
        )
        .unwrap();

        initialize_database(&conn).expect("migration from v1 should succeed");

        let version: i32 = conn
            .query_row("PRAGMA user_version;", [], |r| r.get(0))
            .unwrap();
        assert_eq!(version, 2);

        // Verify consumer_checkpoints table exists
        conn.execute(
            "INSERT INTO consumer_checkpoints (consumer, seq, updated_at) VALUES (?1, ?2, ?3);",
            rusqlite::params!["test_consumer", 42, "2026-10-05T00:00:00Z"],
        )
        .expect("table consumer_checkpoints should exist and be writable");
    }
}
