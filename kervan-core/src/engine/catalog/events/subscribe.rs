//! Resumable event watch cursor with seamless historical-to-live handoff.
//!
//! Provides gap-free, ordered, resumable event delivery using SQLite WAL as the
//! single source of truth, inspired by etcd Watch and NATS JetStream consumer cursors.

use std::collections::VecDeque;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::broadcast::error::RecvError;

use crate::engine::catalog::events::{CatalogEventLog, CatalogEventRecord, WatchFilter};
use crate::engine::catalog::CatalogError;

pub const DEFAULT_MAX_LAG: usize = 10_000;

/// A resumable event watch cursor that guarantees gap-free, ordered delivery.
pub struct EventWatcher {
    log: CatalogEventLog,
    filter: WatchFilter,
    rx: tokio::sync::broadcast::Receiver<Arc<CatalogEventRecord>>,
    buffered: VecDeque<CatalogEventRecord>,
    last_delivered_seq: i64,
    last_processed_seq: i64,
    max_lag: usize,
}

impl std::fmt::Debug for EventWatcher {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EventWatcher")
            .field("filter", &self.filter)
            .field("buffered_len", &self.buffered.len())
            .field("last_delivered_seq", &self.last_delivered_seq)
            .field("last_processed_seq", &self.last_processed_seq)
            .field("max_lag", &self.max_lag)
            .finish()
    }
}

impl EventWatcher {
    /// Create a new event watcher starting from an optional sequence position.
    ///
    /// Validates that `from_seq` does not exceed the current log head.
    /// Subscribes to the live notification bus before reading historical events
    /// to prevent races where events are committed during attachment.
    pub fn new(
        log: CatalogEventLog,
        from_seq: Option<i64>,
        filter: WatchFilter,
    ) -> Result<Self, CatalogError> {
        Self::with_max_lag(log, from_seq, filter, DEFAULT_MAX_LAG)
    }

    /// Create a new event watcher with a custom maximum lag threshold.
    pub fn with_max_lag(
        log: CatalogEventLog,
        from_seq: Option<i64>,
        filter: WatchFilter,
        max_lag: usize,
    ) -> Result<Self, CatalogError> {
        let start_pos = from_seq.unwrap_or(0);

        // 1. Subscribe to live broadcast bus FIRST (#512: buffer events before reading head)
        let rx = log.subscribe_events();
        let last_seq = log.last_seq()?;

        if let Some(requested) = from_seq {
            if requested > last_seq {
                return Err(CatalogError::Storage(format!(
                    "Cannot watch from position {} because the log ends at {}. To fix, re-watch from {}.",
                    requested, last_seq, last_seq
                )));
            }
        }

        // 2. Read historical committed events up to last_seq
        let historical = log.read_all_filtered(Some(start_pos), None, &filter)?;
        let mut buffered = VecDeque::with_capacity(historical.len());
        for rec in historical {
            buffered.push_back(rec);
        }

        Ok(Self {
            log,
            filter,
            rx,
            buffered,
            last_delivered_seq: start_pos,
            last_processed_seq: last_seq,
            max_lag,
        })
    }

    /// Return the last sequence number successfully delivered by this watcher.
    pub fn last_delivered_seq(&self) -> i64 {
        self.last_delivered_seq
    }

    /// Convenience alias for [`EventWatcher::next_event`].
    pub async fn next(&mut self) -> Result<Option<CatalogEventRecord>, CatalogError> {
        self.next_event().await
    }

    /// Fetch the next ordered event, replaying history or waiting for live emissions.
    ///
    /// If channel lag or gaps occur, falls back to querying the database to ensure zero data loss.
    pub async fn next_event(&mut self) -> Result<Option<CatalogEventRecord>, CatalogError> {
        loop {
            // Drain pre-buffered historical or catch-up events
            if let Some(event) = self.buffered.pop_front() {
                if event.seq > self.last_delivered_seq {
                    self.last_delivered_seq = event.seq;
                    self.last_processed_seq = self.last_processed_seq.max(event.seq);
                    return Ok(Some(event));
                }
                continue; // Dedup
            }

            // Await live notification
            match self.rx.recv().await {
                Ok(arc_rec) => {
                    let rec = (*arc_rec).clone();
                    if rec.seq <= self.last_delivered_seq || rec.seq <= self.last_processed_seq {
                        continue; // Dedup already processed or delivered events (#512)
                    }

                    // Gap detected in live stream (e.g. cross-process commit or missed broadcast)
                    if rec.seq > self.last_processed_seq + 1 {
                        let missing = self
                            .log
                            .read_all_filtered_async(
                                Some(self.last_processed_seq),
                                None,
                                self.filter.clone(),
                            )
                            .await?;

                        self.last_processed_seq = rec.seq;

                        for m in missing {
                            if m.seq > self.last_delivered_seq {
                                self.buffered.push_back(m);
                            }
                        }

                        if let Some(first) = self.buffered.pop_front() {
                            self.last_delivered_seq = first.seq;
                            return Ok(Some(first));
                        }
                        continue;
                    }

                    // Contiguous next event
                    self.last_processed_seq = rec.seq;
                    if self.filter.matches(&rec) {
                        self.last_delivered_seq = rec.seq;
                        return Ok(Some(rec));
                    }
                }
                Err(RecvError::Lagged(_missed)) => {
                    // Receiver lagged behind live bus: check actual stream lag against head
                    let current_head = self.log.last_seq_async().await?;
                    let lag = (current_head - self.last_processed_seq).max(0) as usize;
                    if lag > self.max_lag {
                        return Err(CatalogError::Storage(format!(
                            "Watcher disconnected: lag exceeded max_lag limit ({} > {}). To fix, re-attach watch cursor.",
                            lag, self.max_lag
                        )));
                    }

                    let missed_records = self
                        .log
                        .read_all_filtered_async(
                            Some(self.last_processed_seq),
                            None,
                            self.filter.clone(),
                        )
                        .await?;

                    self.last_processed_seq = current_head;

                    for m in missed_records {
                        if m.seq > self.last_delivered_seq {
                            self.buffered.push_back(m);
                        }
                    }

                    if let Some(first) = self.buffered.pop_front() {
                        self.last_delivered_seq = first.seq;
                        return Ok(Some(first));
                    }
                }
                Err(RecvError::Closed) => {
                    // Final check on DB in case events were committed before shutdown
                    let trailing = self
                        .log
                        .read_all_filtered_async(
                            Some(self.last_processed_seq),
                            None,
                            self.filter.clone(),
                        )
                        .await?;

                    for t in trailing {
                        if t.seq > self.last_delivered_seq {
                            self.buffered.push_back(t);
                        }
                    }

                    if let Some(first) = self.buffered.pop_front() {
                        self.last_delivered_seq = first.seq;
                        return Ok(Some(first));
                    }

                    return Ok(None);
                }
            }
        }
    }
}

/// Spawns a background task that polls SQLite `PRAGMA data_version` every `poll_interval`.
///
/// When another process commits changes to SQLite in WAL mode, `data_version` increments.
/// The poller reads newly committed events from disk and broadcasts them to local subscribers,
/// bridging cross-process CLI and daemon workflows.
pub fn spawn_data_version_poller(
    log: CatalogEventLog,
    poll_interval: Duration,
    mut stop_rx: tokio::sync::watch::Receiver<bool>,
) -> tokio::task::JoinHandle<()> {
    let mut last_version = log.poll_data_version().unwrap_or(0);
    let mut last_seen_seq = log.last_seq().unwrap_or(0);

    tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = tokio::time::sleep(poll_interval) => {
                    let ver = log.poll_data_version_async().await.unwrap_or(last_version);
                    let current_seq = log.last_seq_async().await.unwrap_or(last_seen_seq);
                    if ver != last_version || current_seq > last_seen_seq {
                        last_version = ver;
                        if let Ok(new_events) = log.read_all_async(Some(last_seen_seq), None).await {
                            for ev in new_events {
                                if ev.seq > last_seen_seq {
                                    last_seen_seq = ev.seq;
                                    log.notify_event(Arc::new(ev));
                                }
                            }
                        }
                    }
                }
                _ = stop_rx.changed() => {
                    if *stop_rx.borrow() {
                        break;
                    }
                }
            }
        }
    })
}
