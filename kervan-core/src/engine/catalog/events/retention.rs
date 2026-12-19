use rusqlite::{params, Connection, OptionalExtension};

use super::{map_sqlite_err, CatalogEventLog};
use crate::engine::catalog::CatalogError;

impl CatalogEventLog {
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

    /// Lowest sequence number still present in the log, or `None` when empty.
    pub fn first_available_seq(&self) -> Result<Option<i64>, CatalogError> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| CatalogError::Storage(format!("Lock poisoned: {}", e)))?;
        let seq: Option<i64> = conn
            .query_row("SELECT MIN(seq) FROM events;", [], |row| row.get(0))
            .map_err(map_sqlite_err)?;
        Ok(seq)
    }

    /// Highest sequence ever allocated, including rows removed by pruning.
    pub fn highest_allocated_seq(&self) -> Result<i64, CatalogError> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| CatalogError::Storage(format!("Lock poisoned: {}", e)))?;
        let seq: i64 = conn
            .query_row(
                "SELECT COALESCE(seq, 0) FROM sqlite_sequence WHERE name = 'events';",
                [],
                |row| row.get(0),
            )
            .optional()
            .map_err(map_sqlite_err)?
            .unwrap_or(0);
        Ok(seq)
    }

    /// Whether retention pruning removed events from the front of the log.
    ///
    /// `sqlite_sequence` keeps the AUTOINCREMENT high-water mark after DELETE,
    /// so a fully pruned log is detectable even when no rows remain.
    pub fn history_pruned(&self) -> Result<bool, CatalogError> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| CatalogError::Storage(format!("Lock poisoned: {}", e)))?;
        let first: Option<i64> = conn
            .query_row("SELECT MIN(seq) FROM events;", [], |row| row.get(0))
            .map_err(map_sqlite_err)?;
        let allocated: i64 = conn
            .query_row(
                "SELECT COALESCE(seq, 0) FROM sqlite_sequence WHERE name = 'events';",
                [],
                |row| row.get(0),
            )
            .optional()
            .map_err(map_sqlite_err)?
            .unwrap_or(0);
        let present: i64 = conn
            .query_row("SELECT COALESCE(MAX(seq), 0) FROM events;", [], |row| {
                row.get(0)
            })
            .map_err(map_sqlite_err)?;
        Ok(first.map_or(allocated > 0, |seq| seq > 1) || allocated > present)
    }

    /// Delete every event with `seq < min_seq_exclusive` that no registered
    /// consumer still needs (#454). Returns the number of deleted rows.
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

    /// Delete events recorded more than `retention_days` ago (bounded by the
    /// consumer watermark). `0` disables retention (#454).
    pub fn prune_events_older_than(&self, retention_days: u32) -> Result<usize, CatalogError> {
        if retention_days == 0 {
            return Ok(0);
        }
        let cutoff =
            (chrono::Utc::now() - chrono::Duration::days(retention_days as i64)).to_rfc3339();
        let cutoff_seq = self.find_seq_by_timestamp(&cutoff)?.unwrap_or(0);
        if cutoff_seq == 0 {
            return Ok(0);
        }
        self.prune_events_before_seq(cutoff_seq + 1)
    }

    /// Run age-based retention on a blocking thread and log the outcome (#454).
    pub async fn prune_retention_logged(&self, days: u32) {
        if days == 0 {
            return;
        }
        let log = self.clone();
        let pruned = tokio::task::spawn_blocking(move || log.prune_events_older_than(days))
            .await
            .map_err(|e| CatalogError::Storage(format!("Retention join error: {}", e)))
            .and_then(|r| r);
        match pruned {
            Ok(0) => {}
            Ok(n) => crate::log_lifecycle!(
                info,
                "[catalog] event-log retention pruned {} events (window: {} days)",
                n,
                days
            ),
            Err(e) => crate::log_lifecycle!(warn, "[catalog] event-log retention failed: {}", e),
        }
    }
}
