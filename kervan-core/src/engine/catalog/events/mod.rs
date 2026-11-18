pub mod fold;
pub mod import;
pub mod schema;
pub mod subscribe;
pub mod types;

pub use fold::*;
pub use import::*;
pub use schema::*;
pub use subscribe::*;
pub use types::*;

use rusqlite::{params, Connection, OptionalExtension};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use crate::engine::catalog::CatalogError;

fn map_sqlite_err(e: rusqlite::Error) -> CatalogError {
    match &e {
        rusqlite::Error::SqliteFailure(ffi_err, _) => {
            // SQLITE_BUSY = 5, SQLITE_LOCKED = 6
            if ffi_err.extended_code == 5
                || ffi_err.code == rusqlite::ErrorCode::DatabaseBusy
                || ffi_err.code == rusqlite::ErrorCode::DatabaseLocked
            {
                CatalogError::Storage(
                    "Cannot append because the catalog database is locked. To fix, stop the competing process."
                        .to_string(),
                )
            } else {
                CatalogError::Storage(format!("SQLite error: {}", e))
            }
        }
        _ => CatalogError::Storage(format!("SQLite error: {}", e)),
    }
}

/// Durable, append-only SQLite event log for catalog operations.
#[derive(Clone)]
pub struct CatalogEventLog {
    conn: Arc<Mutex<Connection>>,
    db_path: Option<PathBuf>,
    notifier: tokio::sync::broadcast::Sender<Arc<CatalogEventRecord>>,
}

impl CatalogEventLog {
    /// Open or create an event log database at the given filesystem path.
    pub fn open(path: impl AsRef<Path>) -> Result<Self, CatalogError> {
        let path = path.as_ref();
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent).map_err(CatalogError::Io)?;
            }
        }

        let conn = Connection::open(path).map_err(map_sqlite_err)?;
        initialize_database(&conn)?;
        let (notifier, _) = tokio::sync::broadcast::channel(1024);

        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
            db_path: Some(path.to_path_buf()),
            notifier,
        })
    }

    /// Open an existing event log database in read-only mode (`SQLITE_OPEN_READ_ONLY`).
    pub fn open_read_only(path: impl AsRef<Path>) -> Result<Self, CatalogError> {
        let path = path.as_ref();
        if !path.exists() {
            return Err(CatalogError::Storage(format!(
                "Cannot open catalog event log at '{}' because file does not exist.",
                path.display()
            )));
        }

        let conn = Connection::open_with_flags(
            path,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
        .map_err(map_sqlite_err)?;

        let (notifier, _) = tokio::sync::broadcast::channel(1);

        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
            db_path: Some(path.to_path_buf()),
            notifier,
        })
    }

    /// Open an ephemeral in-memory event log for tests.
    pub fn new_in_memory() -> Result<Self, CatalogError> {
        let conn = Connection::open_in_memory().map_err(map_sqlite_err)?;
        initialize_database(&conn)?;
        let (notifier, _) = tokio::sync::broadcast::channel(1024);

        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
            db_path: None,
            notifier,
        })
    }

    /// Returns the database file path if backed by disk.
    pub fn db_path(&self) -> Option<&Path> {
        self.db_path.as_deref()
    }

    /// Synchronously append uncommitted events to a stream under a concurrency precondition.
    pub fn append(
        &self,
        stream: &str,
        precondition: Precondition,
        events: Vec<UncommittedEvent>,
    ) -> Result<Vec<CatalogEventRecord>, CatalogError> {
        validate_stream_id(stream)?;
        if events.is_empty() {
            return Ok(Vec::new());
        }

        let mut conn = self
            .conn
            .lock()
            .map_err(|e| CatalogError::Storage(format!("Lock poisoned: {}", e)))?;

        let tx = conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(map_sqlite_err)?;

        let actual_opt: Option<i64> = {
            let mut stmt = tx
                .prepare_cached("SELECT MAX(version) FROM events WHERE stream_id = ?1;")
                .map_err(map_sqlite_err)?;
            stmt.query_row([stream], |row| row.get(0))
                .optional()
                .map_err(map_sqlite_err)?
                .flatten()
        };

        match precondition {
            Precondition::Unconditional => {}
            Precondition::Absent => {
                if actual_opt.is_some() {
                    return Err(CatalogError::PreconditionFailed(PreconditionFailed {
                        stream_id: stream.to_string(),
                        expected: precondition,
                        actual: actual_opt,
                    }));
                }
            }
            Precondition::Present => {
                if actual_opt.is_none() {
                    return Err(CatalogError::PreconditionFailed(PreconditionFailed {
                        stream_id: stream.to_string(),
                        expected: precondition,
                        actual: actual_opt,
                    }));
                }
            }
            Precondition::AtVersion(expected) => {
                if actual_opt != Some(expected) {
                    return Err(CatalogError::PreconditionFailed(PreconditionFailed {
                        stream_id: stream.to_string(),
                        expected: precondition,
                        actual: actual_opt,
                    }));
                }
            }
        }

        let mut current_version = actual_opt.unwrap_or(0);
        let mut committed = Vec::with_capacity(events.len());
        let now = chrono::Utc::now().to_rfc3339();

        {
            let mut insert_stmt = tx
                .prepare_cached(
                    "INSERT INTO events (stream_id, version, event_type, schema_ver, payload, causation_id, correlation_id, recorded_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8);",
                )
                .map_err(map_sqlite_err)?;

            for ev in events {
                current_version += 1;
                insert_stmt
                    .execute(params![
                        stream,
                        current_version,
                        ev.event_type,
                        ev.schema_ver,
                        ev.payload,
                        ev.causation_id,
                        ev.correlation_id,
                        now,
                    ])
                    .map_err(map_sqlite_err)?;

                let seq = tx.last_insert_rowid();
                committed.push(CatalogEventRecord {
                    seq,
                    stream_id: stream.to_string(),
                    version: current_version,
                    event_type: ev.event_type,
                    schema_ver: ev.schema_ver,
                    payload: ev.payload,
                    causation_id: ev.causation_id,
                    correlation_id: ev.correlation_id,
                    recorded_at: now.clone(),
                });
            }
        }

        tx.commit().map_err(map_sqlite_err)?;
        for rec in &committed {
            let _ = self.notifier.send(Arc::new(rec.clone()));
        }
        Ok(committed)
    }

    /// Return the current highest version of a stream, or None if the stream has no events.
    pub fn stream_version(&self, stream: &str) -> Result<Option<i64>, CatalogError> {
        validate_stream_id(stream)?;
        let conn = self
            .conn
            .lock()
            .map_err(|e| CatalogError::Storage(format!("Lock poisoned: {}", e)))?;

        let mut stmt = conn
            .prepare_cached("SELECT MAX(version) FROM events WHERE stream_id = ?1;")
            .map_err(map_sqlite_err)?;

        let version_opt: Option<i64> = stmt
            .query_row([stream], |row| row.get(0))
            .optional()
            .map_err(map_sqlite_err)?
            .flatten();

        Ok(version_opt)
    }

    /// Synchronously append uncommitted events to a stream conditional on multiple stream comparisons.
    /// All compares and the append are executed atomically in a single SQLite IMMEDIATE transaction.
    pub fn append_if(
        &self,
        compares: Vec<Compare>,
        stream: &str,
        events: Vec<UncommittedEvent>,
    ) -> Result<Vec<CatalogEventRecord>, CatalogError> {
        validate_stream_id(stream)?;
        for cmp in &compares {
            validate_stream_id(&cmp.stream_id)?;
        }

        let mut conn = self
            .conn
            .lock()
            .map_err(|e| CatalogError::Storage(format!("Lock poisoned: {}", e)))?;

        let tx = conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(map_sqlite_err)?;

        {
            let mut check_stmt = tx
                .prepare_cached("SELECT MAX(version) FROM events WHERE stream_id = ?1;")
                .map_err(map_sqlite_err)?;

            for cmp in &compares {
                let actual_opt: Option<i64> = check_stmt
                    .query_row([&cmp.stream_id], |row| row.get(0))
                    .optional()
                    .map_err(map_sqlite_err)?
                    .flatten();

                let expected_normalized = match cmp.expected_version {
                    None | Some(0) => None,
                    Some(v) => Some(v),
                };

                if actual_opt != expected_normalized {
                    let expected_prec = match expected_normalized {
                        None => Precondition::Absent,
                        Some(v) => Precondition::AtVersion(v),
                    };
                    return Err(CatalogError::PreconditionFailed(PreconditionFailed {
                        stream_id: cmp.stream_id.clone(),
                        expected: expected_prec,
                        actual: actual_opt,
                    }));
                }
            }
        }

        if events.is_empty() {
            tx.commit().map_err(map_sqlite_err)?;
            return Ok(Vec::new());
        }

        let actual_opt: Option<i64> = {
            let mut stmt = tx
                .prepare_cached("SELECT MAX(version) FROM events WHERE stream_id = ?1;")
                .map_err(map_sqlite_err)?;
            stmt.query_row([stream], |row| row.get(0))
                .optional()
                .map_err(map_sqlite_err)?
                .flatten()
        };

        let mut current_version = actual_opt.unwrap_or(0);
        let mut committed = Vec::with_capacity(events.len());
        let now = chrono::Utc::now().to_rfc3339();

        {
            let mut insert_stmt = tx
                .prepare_cached(
                    "INSERT INTO events (stream_id, version, event_type, schema_ver, payload, causation_id, correlation_id, recorded_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8);",
                )
                .map_err(map_sqlite_err)?;

            for ev in events {
                current_version += 1;
                insert_stmt
                    .execute(params![
                        stream,
                        current_version,
                        ev.event_type,
                        ev.schema_ver,
                        ev.payload,
                        ev.causation_id,
                        ev.correlation_id,
                        now,
                    ])
                    .map_err(map_sqlite_err)?;

                let seq = tx.last_insert_rowid();
                committed.push(CatalogEventRecord {
                    seq,
                    stream_id: stream.to_string(),
                    version: current_version,
                    event_type: ev.event_type,
                    schema_ver: ev.schema_ver,
                    payload: ev.payload,
                    causation_id: ev.causation_id,
                    correlation_id: ev.correlation_id,
                    recorded_at: now.clone(),
                });
            }
        }

        tx.commit().map_err(map_sqlite_err)?;
        for rec in &committed {
            let _ = self.notifier.send(Arc::new(rec.clone()));
        }
        Ok(committed)
    }

    /// Read all events belonging to a single stream in version order.
    pub fn read_stream(&self, stream: &str) -> Result<Vec<CatalogEventRecord>, CatalogError> {
        validate_stream_id(stream)?;
        let conn = self
            .conn
            .lock()
            .map_err(|e| CatalogError::Storage(format!("Lock poisoned: {}", e)))?;

        let mut stmt = conn
            .prepare_cached(
                "SELECT seq, stream_id, version, event_type, schema_ver, payload, causation_id, correlation_id, recorded_at
                 FROM events WHERE stream_id = ?1 ORDER BY version ASC;",
            )
            .map_err(map_sqlite_err)?;

        let rows = stmt
            .query_map([stream], |row| {
                Ok(CatalogEventRecord {
                    seq: row.get(0)?,
                    stream_id: row.get(1)?,
                    version: row.get(2)?,
                    event_type: row.get(3)?,
                    schema_ver: row.get(4)?,
                    payload: row.get(5)?,
                    causation_id: row.get(6)?,
                    correlation_id: row.get(7)?,
                    recorded_at: row.get(8)?,
                })
            })
            .map_err(map_sqlite_err)?;

        let mut records = Vec::new();
        for r in rows {
            records.push(r.map_err(map_sqlite_err)?);
        }
        Ok(records)
    }

    /// Read global events ordered by monotonic seq.
    pub fn read_all(
        &self,
        from_exclusive: Option<i64>,
        limit: Option<usize>,
    ) -> Result<Vec<CatalogEventRecord>, CatalogError> {
        let from_seq = from_exclusive.unwrap_or(0);
        let limit_val = limit.map(|l| l as i64).unwrap_or(-1);

        let conn = self
            .conn
            .lock()
            .map_err(|e| CatalogError::Storage(format!("Lock poisoned: {}", e)))?;

        let mut stmt = conn
            .prepare_cached(
                "SELECT seq, stream_id, version, event_type, schema_ver, payload, causation_id, correlation_id, recorded_at
                 FROM events WHERE seq > ?1 ORDER BY seq ASC LIMIT ?2;",
            )
            .map_err(map_sqlite_err)?;

        let rows = stmt
            .query_map(params![from_seq, limit_val], |row| {
                Ok(CatalogEventRecord {
                    seq: row.get(0)?,
                    stream_id: row.get(1)?,
                    version: row.get(2)?,
                    event_type: row.get(3)?,
                    schema_ver: row.get(4)?,
                    payload: row.get(5)?,
                    causation_id: row.get(6)?,
                    correlation_id: row.get(7)?,
                    recorded_at: row.get(8)?,
                })
            })
            .map_err(map_sqlite_err)?;

        let mut records = Vec::new();
        for r in rows {
            records.push(r.map_err(map_sqlite_err)?);
        }
        Ok(records)
    }

    /// Return the highest sequence number present in the event log.
    pub fn last_seq(&self) -> Result<i64, CatalogError> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| CatalogError::Storage(format!("Lock poisoned: {}", e)))?;

        let seq: i64 = conn
            .query_row("SELECT COALESCE(MAX(seq), 0) FROM events;", [], |r| {
                r.get(0)
            })
            .map_err(map_sqlite_err)?;
        Ok(seq)
    }

    /// Read all events up to and including a maximum sequence number.
    pub fn read_up_to_seq(&self, max_seq: i64) -> Result<Vec<CatalogEventRecord>, CatalogError> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| CatalogError::Storage(format!("Lock poisoned: {}", e)))?;

        let mut stmt = conn
            .prepare_cached(
                "SELECT seq, stream_id, version, event_type, schema_ver, payload, causation_id, correlation_id, recorded_at
                 FROM events WHERE seq <= ?1 ORDER BY seq ASC;",
            )
            .map_err(map_sqlite_err)?;

        let rows = stmt
            .query_map([max_seq], |row| {
                Ok(CatalogEventRecord {
                    seq: row.get(0)?,
                    stream_id: row.get(1)?,
                    version: row.get(2)?,
                    event_type: row.get(3)?,
                    schema_ver: row.get(4)?,
                    payload: row.get(5)?,
                    causation_id: row.get(6)?,
                    correlation_id: row.get(7)?,
                    recorded_at: row.get(8)?,
                })
            })
            .map_err(map_sqlite_err)?;

        let mut records = Vec::new();
        for r in rows {
            records.push(r.map_err(map_sqlite_err)?);
        }
        Ok(records)
    }

    /// Find the highest sequence number recorded at or before the given RFC 3339 timestamp.
    pub fn find_seq_by_timestamp(
        &self,
        timestamp_rfc3339: &str,
    ) -> Result<Option<i64>, CatalogError> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| CatalogError::Storage(format!("Lock poisoned: {}", e)))?;

        let mut stmt = conn
            .prepare_cached(
                "SELECT seq FROM events WHERE recorded_at <= ?1 ORDER BY seq DESC LIMIT 1;",
            )
            .map_err(map_sqlite_err)?;

        let seq_opt: Option<i64> = stmt
            .query_row([timestamp_rfc3339], |row| row.get(0))
            .optional()
            .map_err(map_sqlite_err)?;

        Ok(seq_opt)
    }

    /// Read historical events for a specific catalog entry URN, optionally bounded by sequence.
    pub fn read_history_for_urn(
        &self,
        urn: &str,
        max_seq: Option<i64>,
    ) -> Result<Vec<CatalogEventRecord>, CatalogError> {
        let stream = format!("entry/{}", urn);
        let conn = self
            .conn
            .lock()
            .map_err(|e| CatalogError::Storage(format!("Lock poisoned: {}", e)))?;

        let mut records = Vec::new();
        if let Some(limit_seq) = max_seq {
            let mut stmt = conn
                .prepare_cached(
                    "SELECT seq, stream_id, version, event_type, schema_ver, payload, causation_id, correlation_id, recorded_at
                     FROM events WHERE stream_id = ?1 AND seq <= ?2 ORDER BY seq ASC;",
                )
                .map_err(map_sqlite_err)?;

            let rows = stmt
                .query_map(params![stream, limit_seq], |row| {
                    Ok(CatalogEventRecord {
                        seq: row.get(0)?,
                        stream_id: row.get(1)?,
                        version: row.get(2)?,
                        event_type: row.get(3)?,
                        schema_ver: row.get(4)?,
                        payload: row.get(5)?,
                        causation_id: row.get(6)?,
                        correlation_id: row.get(7)?,
                        recorded_at: row.get(8)?,
                    })
                })
                .map_err(map_sqlite_err)?;

            for r in rows {
                records.push(r.map_err(map_sqlite_err)?);
            }
        } else {
            let mut stmt = conn
                .prepare_cached(
                    "SELECT seq, stream_id, version, event_type, schema_ver, payload, causation_id, correlation_id, recorded_at
                     FROM events WHERE stream_id = ?1 ORDER BY seq ASC;",
                )
                .map_err(map_sqlite_err)?;

            let rows = stmt
                .query_map([stream], |row| {
                    Ok(CatalogEventRecord {
                        seq: row.get(0)?,
                        stream_id: row.get(1)?,
                        version: row.get(2)?,
                        event_type: row.get(3)?,
                        schema_ver: row.get(4)?,
                        payload: row.get(5)?,
                        causation_id: row.get(6)?,
                        correlation_id: row.get(7)?,
                        recorded_at: row.get(8)?,
                    })
                })
                .map_err(map_sqlite_err)?;

            for r in rows {
                records.push(r.map_err(map_sqlite_err)?);
            }
        }

        Ok(records)
    }

    /// Subscribe to live committed events.
    pub fn subscribe_events(&self) -> tokio::sync::broadcast::Receiver<Arc<CatalogEventRecord>> {
        self.notifier.subscribe()
    }

    /// Broadcast an event notification to all active subscribers.
    pub fn notify_event(&self, record: Arc<CatalogEventRecord>) {
        let _ = self.notifier.send(record);
    }

    /// Open a resumable watch cursor on this event log.
    pub fn watch(
        &self,
        from_seq: Option<i64>,
        filter: WatchFilter,
    ) -> Result<EventWatcher, CatalogError> {
        EventWatcher::new(self.clone(), from_seq, filter)
    }

    /// Read global events ordered by monotonic seq, matching optional filter criteria.
    pub fn read_all_filtered(
        &self,
        from_exclusive: Option<i64>,
        limit: Option<usize>,
        filter: &WatchFilter,
    ) -> Result<Vec<CatalogEventRecord>, CatalogError> {
        let from_seq = from_exclusive.unwrap_or(0);
        let limit_val = limit.map(|l| l as i64).unwrap_or(-1);

        let conn = self
            .conn
            .lock()
            .map_err(|e| CatalogError::Storage(format!("Lock poisoned: {}", e)))?;

        let has_prefix = filter
            .stream_prefix
            .as_ref()
            .map(|p| !p.is_empty())
            .unwrap_or(false);
        let has_types = filter
            .event_types
            .as_ref()
            .map(|t| !t.is_empty())
            .unwrap_or(false);
        if !has_prefix && !has_types {
            drop(conn);
            return self.read_all(from_exclusive, limit);
        }

        let mut query = "SELECT seq, stream_id, version, event_type, schema_ver, payload, causation_id, correlation_id, recorded_at
                         FROM events WHERE seq > ?".to_string();
        let mut params_vec: Vec<rusqlite::types::Value> =
            vec![rusqlite::types::Value::Integer(from_seq)];

        if let Some(ref prefix) = filter.stream_prefix {
            if !prefix.is_empty() {
                let pfx_len = prefix.chars().count() as i64;
                query.push_str(" AND substr(stream_id, 1, ?) = ?");
                params_vec.push(rusqlite::types::Value::Integer(pfx_len));
                params_vec.push(rusqlite::types::Value::Text(prefix.clone()));
            }
        }

        if let Some(ref types) = filter.event_types {
            if !types.is_empty() {
                let placeholders: Vec<String> = (0..types.len()).map(|_| "?".to_string()).collect();
                query.push_str(&format!(" AND event_type IN ({})", placeholders.join(", ")));
                for t in types {
                    params_vec.push(rusqlite::types::Value::Text(t.clone()));
                }
            }
        }

        query.push_str(" ORDER BY seq ASC");
        if limit_val > 0 {
            query.push_str(&format!(" LIMIT {}", limit_val));
        }

        let mut stmt = conn.prepare(&query).map_err(map_sqlite_err)?;
        let rusqlite_params = rusqlite::params_from_iter(params_vec.iter());

        let rows = stmt
            .query_map(rusqlite_params, |row| {
                Ok(CatalogEventRecord {
                    seq: row.get(0)?,
                    stream_id: row.get(1)?,
                    version: row.get(2)?,
                    event_type: row.get(3)?,
                    schema_ver: row.get(4)?,
                    payload: row.get(5)?,
                    causation_id: row.get(6)?,
                    correlation_id: row.get(7)?,
                    recorded_at: row.get(8)?,
                })
            })
            .map_err(map_sqlite_err)?;

        let mut records = Vec::new();
        for r in rows {
            records.push(r.map_err(map_sqlite_err)?);
        }
        Ok(records)
    }

    /// Poll SQLite data_version to detect commits by other connections/processes.
    pub fn poll_data_version(&self) -> Result<u32, CatalogError> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| CatalogError::Storage(format!("Lock poisoned: {}", e)))?;

        let version: u32 = conn
            .query_row("PRAGMA data_version;", [], |r| r.get(0))
            .map_err(map_sqlite_err)?;
        Ok(version)
    }

    /// Get consumer checkpoint sequence number.
    pub fn get_checkpoint(&self, consumer: &str) -> Result<Option<i64>, CatalogError> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| CatalogError::Storage(format!("Lock poisoned: {}", e)))?;

        let mut stmt = conn
            .prepare_cached("SELECT seq FROM consumer_checkpoints WHERE consumer = ?1;")
            .map_err(map_sqlite_err)?;

        let seq_opt: Option<i64> = stmt
            .query_row([consumer], |row| row.get(0))
            .optional()
            .map_err(map_sqlite_err)?;
        Ok(seq_opt)
    }

    /// Set consumer checkpoint sequence number (upsert).
    pub fn set_checkpoint(&self, consumer: &str, seq: i64) -> Result<(), CatalogError> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| CatalogError::Storage(format!("Lock poisoned: {}", e)))?;

        let now = chrono::Utc::now().to_rfc3339();
        let mut stmt = conn
            .prepare_cached(
                "INSERT INTO consumer_checkpoints (consumer, seq, updated_at)
                 VALUES (?1, ?2, ?3)
                 ON CONFLICT(consumer) DO UPDATE SET seq = excluded.seq, updated_at = excluded.updated_at;",
            )
            .map_err(map_sqlite_err)?;

        stmt.execute(params![consumer, seq, now])
            .map_err(map_sqlite_err)?;
        Ok(())
    }

    /// Lowest sequence number any registered consumer still needs, or `None`
    /// when no consumer has ever checkpointed (#454).
    fn min_consumer_checkpoint(conn: &Connection) -> Result<Option<i64>, CatalogError> {
        let mut stmt = conn
            .prepare_cached("SELECT MIN(seq) FROM consumer_checkpoints;")
            .map_err(map_sqlite_err)?;
        let min: Option<i64> = stmt
            .query_row([], |row| row.get::<_, Option<i64>>(0))
            .optional()
            .map_err(map_sqlite_err)?
            .unwrap_or(None);
        Ok(min)
    }

    /// Retention primitive (#454): delete every event with
    /// `seq < min_seq_exclusive` that no registered consumer still needs.
    ///
    /// The consumer-checkpoint watermark is the correctness bound: the
    /// subscribe/watch catch-up path re-reads missing records, so deleting
    /// an event above a lagging consumer's checkpoint would hand it holes.
    /// Events with no registered consumer (no checkpoints at all) are pruned
    /// by age alone — operators relying on unbounded from-the-beginning
    /// replay should register a consumer or raise the retention window.
    ///
    /// Returns the number of deleted rows.
    pub fn prune_events_before_seq(&self, min_seq_exclusive: i64) -> Result<usize, CatalogError> {
        let mut conn = self
            .conn
            .lock()
            .map_err(|e| CatalogError::Storage(format!("Lock poisoned: {}", e)))?;

        let watermark = Self::min_consumer_checkpoint(&conn)?.unwrap_or(i64::MAX);
        let bound = min_seq_exclusive.min(watermark);

        let tx = conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(map_sqlite_err)?;
        let deleted = tx
            .execute("DELETE FROM events WHERE seq < ?1", params![bound])
            .map_err(map_sqlite_err)?;
        tx.commit().map_err(map_sqlite_err)?;
        Ok(deleted)
    }

    /// Age-based retention wrapper (#454): delete events recorded more than
    /// `retention_days` ago (still bounded by the consumer watermark). `0`
    /// disables retention entirely. Returns the number of deleted rows.
    pub fn prune_events_older_than(&self, retention_days: u32) -> Result<usize, CatalogError> {
        if retention_days == 0 {
            return Ok(0);
        }
        let cutoff =
            (chrono::Utc::now() - chrono::Duration::days(retention_days as i64)).to_rfc3339();
        let cutoff_seq = self.find_seq_by_timestamp(&cutoff)?.unwrap_or(0);
        if cutoff_seq == 0 {
            return Ok(0); // nothing is older than the window
        }
        self.prune_events_before_seq(cutoff_seq + 1)
    }

    // ── Async Facade ────────────────────────────────────────────────────────

    pub async fn append_async(
        &self,
        stream: String,
        precondition: Precondition,
        events: Vec<UncommittedEvent>,
    ) -> Result<Vec<CatalogEventRecord>, CatalogError> {
        let this = self.clone();
        tokio::task::spawn_blocking(move || this.append(&stream, precondition, events))
            .await
            .map_err(|e| CatalogError::Storage(format!("Join error: {}", e)))?
    }

    pub async fn read_stream_async(
        &self,
        stream: String,
    ) -> Result<Vec<CatalogEventRecord>, CatalogError> {
        let this = self.clone();
        tokio::task::spawn_blocking(move || this.read_stream(&stream))
            .await
            .map_err(|e| CatalogError::Storage(format!("Join error: {}", e)))?
    }

    pub async fn read_all_async(
        &self,
        from_exclusive: Option<i64>,
        limit: Option<usize>,
    ) -> Result<Vec<CatalogEventRecord>, CatalogError> {
        let this = self.clone();
        tokio::task::spawn_blocking(move || this.read_all(from_exclusive, limit))
            .await
            .map_err(|e| CatalogError::Storage(format!("Join error: {}", e)))?
    }

    pub async fn read_all_filtered_async(
        &self,
        from_exclusive: Option<i64>,
        limit: Option<usize>,
        filter: WatchFilter,
    ) -> Result<Vec<CatalogEventRecord>, CatalogError> {
        let this = self.clone();
        tokio::task::spawn_blocking(move || this.read_all_filtered(from_exclusive, limit, &filter))
            .await
            .map_err(|e| CatalogError::Storage(format!("Join error: {}", e)))?
    }

    pub async fn last_seq_async(&self) -> Result<i64, CatalogError> {
        let this = self.clone();
        tokio::task::spawn_blocking(move || this.last_seq())
            .await
            .map_err(|e| CatalogError::Storage(format!("Join error: {}", e)))?
    }

    pub async fn poll_data_version_async(&self) -> Result<u32, CatalogError> {
        let this = self.clone();
        tokio::task::spawn_blocking(move || this.poll_data_version())
            .await
            .map_err(|e| CatalogError::Storage(format!("Join error: {}", e)))?
    }

    pub async fn get_checkpoint_async(
        &self,
        consumer: String,
    ) -> Result<Option<i64>, CatalogError> {
        let this = self.clone();
        tokio::task::spawn_blocking(move || this.get_checkpoint(&consumer))
            .await
            .map_err(|e| CatalogError::Storage(format!("Join error: {}", e)))?
    }

    pub async fn set_checkpoint_async(
        &self,
        consumer: String,
        seq: i64,
    ) -> Result<(), CatalogError> {
        let this = self.clone();
        tokio::task::spawn_blocking(move || this.set_checkpoint(&consumer, seq))
            .await
            .map_err(|e| CatalogError::Storage(format!("Join error: {}", e)))?
    }

    pub async fn stream_version_async(&self, stream: String) -> Result<Option<i64>, CatalogError> {
        let this = self.clone();
        tokio::task::spawn_blocking(move || this.stream_version(&stream))
            .await
            .map_err(|e| CatalogError::Storage(format!("Join error: {}", e)))?
    }

    pub async fn append_if_async(
        &self,
        compares: Vec<Compare>,
        stream: String,
        events: Vec<UncommittedEvent>,
    ) -> Result<Vec<CatalogEventRecord>, CatalogError> {
        let this = self.clone();
        tokio::task::spawn_blocking(move || this.append_if(compares, &stream, events))
            .await
            .map_err(|e| CatalogError::Storage(format!("Join error: {}", e)))?
    }
}

#[cfg(test)]
mod retention_tests {
    use super::*;
    use crate::engine::catalog::events::types::{Precondition, UncommittedEvent};

    fn log_with_n_events(n: usize) -> CatalogEventLog {
        let log = CatalogEventLog::new_in_memory().expect("in-memory log");
        for i in 0..n {
            let event =
                UncommittedEvent::entry_invalidated(format!("reason-{i}"), None, None, None)
                    .expect("event");
            log.append(
                &format!("entry/test:urn-{i}"),
                Precondition::Unconditional,
                vec![event],
            )
            .expect("append");
        }
        log
    }

    /// Retention must keep events at or above a registered consumer's
    /// checkpoint even when they are older than the window (#454).
    #[test]
    fn prune_respects_consumer_checkpoint_watermark() {
        let log = log_with_n_events(5);
        // A lagging consumer has only consumed up to seq 2.
        log.set_checkpoint("watch", 2).unwrap();

        // Ask to prune everything below seq 5. The bound clamps to the
        // watermark: only seq < 2 (one event) may go; seq 2..4 are still
        // needed by the lagging consumer and must survive.
        let deleted = log.prune_events_before_seq(5).unwrap();
        assert_eq!(deleted, 1, "only events below the watermark are deleted");
        assert_eq!(
            log.read_all(None, None).unwrap().len(),
            4,
            "events at/above the lagging consumer's checkpoint survive"
        );

        // Catch the consumer up; now the watermark allows the full prune.
        log.set_checkpoint("watch", 5).unwrap();
        let deleted = log.prune_events_before_seq(5).unwrap();
        assert_eq!(deleted, 3, "newly-released events are pruned");
        assert_eq!(log.last_seq().unwrap(), 5, "seq numbering is preserved");
        assert_eq!(
            log.read_all(None, None).unwrap().len(),
            1,
            "only the event at/above the watermark survives"
        );
    }

    /// With no registered consumer, pruning follows the age/seq bound alone.
    #[test]
    fn prune_without_consumers_follows_the_bound() {
        let log = log_with_n_events(5);
        let deleted = log.prune_events_before_seq(3).unwrap();
        assert_eq!(deleted, 2, "events below the bound are pruned");
        let remaining = log.read_all(None, None).unwrap();
        assert_eq!(remaining.len(), 3);
        assert!(
            remaining.iter().all(|r| r.seq >= 3),
            "no surviving event may sit below the bound"
        );
    }

    /// A zero retention window disables pruning entirely.
    #[test]
    fn zero_retention_disables_pruning() {
        let log = log_with_n_events(3);
        let deleted = log.prune_events_older_than(0).unwrap();
        assert_eq!(deleted, 0);
        assert_eq!(log.read_all(None, None).unwrap().len(), 3);
    }

    /// The age wrapper never deletes events younger than the window.
    #[test]
    fn age_window_keeps_recent_events() {
        let log = log_with_n_events(3);
        // All events were recorded "now"; a 90-day window must prune nothing.
        let deleted = log.prune_events_older_than(90).unwrap();
        assert_eq!(deleted, 0);
        assert_eq!(log.read_all(None, None).unwrap().len(), 3);
    }
}
