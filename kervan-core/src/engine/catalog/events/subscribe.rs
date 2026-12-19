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

/// Refuse a resume position that retention has already removed from the log.
/// Reading from the first *available* sequence would otherwise look like a
/// clean handoff while silently dropping every pruned event in between.
fn ensure_no_pruned_gap(log: &CatalogEventLog, resume_from: i64) -> Result<(), CatalogError> {
    if let Some(first) = log.first_available_seq()? {
        if resume_from < first {
            return Err(CatalogError::Storage(format!(
                "Cannot resume event watch from seq {} because the log was pruned and now starts at seq {}. To fix, re-attach from seq {}.",
                resume_from,
                first,
                first.saturating_sub(1)
            )));
        }
    } else if log.history_pruned()? {
        let highest = log.highest_allocated_seq()?;
        if resume_from <= highest {
            return Err(CatalogError::Storage(format!(
                "Cannot resume event watch from seq {} because the log was fully pruned through seq {}. To fix, re-attach from seq {}.",
                resume_from,
                highest,
                highest
            )));
        }
    }
    Ok(())
}

/// A resumable event watch cursor that guarantees gap-free, ordered delivery.
pub struct EventWatcher {
    log: CatalogEventLog,
    filter: WatchFilter,
    rx: tokio::sync::broadcast::Receiver<Arc<CatalogEventRecord>>,
    buffered: VecDeque<CatalogEventRecord>,
    last_delivered_seq: i64,
    last_processed_seq: i64,
    max_lag: usize,
    /// The pruned-gap guard enforces the explicit-resume contract only; a fresh
    /// watch attaches at the head and must not be rejected by retention.
    enforce_resume_boundary: bool,
}

impl std::fmt::Debug for EventWatcher {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EventWatcher")
            .field("filter", &self.filter)
            .field("buffered_len", &self.buffered.len())
            .field("last_delivered_seq", &self.last_delivered_seq)
            .field("last_processed_seq", &self.last_processed_seq)
            .field("max_lag", &self.max_lag)
            .field("enforce_resume_boundary", &self.enforce_resume_boundary)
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
        // A pruned gap only breaks an explicit resume. A fresh watch attaches at
        // the head, so retention must never reject it here or on a later catch-up.
        let enforce_resume_boundary = from_seq.is_some();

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
        if enforce_resume_boundary {
            ensure_no_pruned_gap(&log, start_pos + 1)?;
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
            enforce_resume_boundary,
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
                        if self.enforce_resume_boundary {
                            ensure_no_pruned_gap(&self.log, self.last_processed_seq + 1)?;
                        }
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

                    if self.enforce_resume_boundary {
                        ensure_no_pruned_gap(&self.log, self.last_processed_seq + 1)?;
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
                    if self.enforce_resume_boundary {
                        ensure_no_pruned_gap(&self.log, self.last_processed_seq + 1)?;
                    }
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
    stop_rx: tokio::sync::watch::Receiver<bool>,
) -> tokio::task::JoinHandle<()> {
    // Baseline the version/seq at CALL time (synchronously, before the
    // spawned task first polls): a baseline taken lazily inside the task
    // would swallow any write committed between the call and the first
    // poll, which is exactly what the poller exists to deliver.
    let baseline_version = log.poll_data_version().unwrap_or(0u32);
    let baseline_seq = log.last_seq().unwrap_or(0);
    tokio::spawn(run_data_version_poller(
        log,
        poll_interval,
        stop_rx,
        baseline_version,
        baseline_seq,
    ))
}

/// Resolves when an explicit `true` is signalled on the stop channel OR the
/// channel closes (all senders dropped). A closed channel must stop the
/// poller: a dropped-sender receiver resolves `changed()` with
/// `Err(Closed)` immediately and forever, and treating only `Ok(true)` as
/// the stop condition left the select arm always-ready — the loop spun at
/// ~190k iterations/s and the poll sleep was cancelled before its deadline
/// every pass, so the poller never polled (#650).
async fn stop_requested(rx: &mut tokio::sync::watch::Receiver<bool>) {
    loop {
        if *rx.borrow_and_update() {
            break;
        }
        if rx.changed().await.is_err() {
            break; // all senders dropped → stop
        }
    }
}

/// The poller body, split from `spawn_data_version_poller` so callers that
/// need to keep a fallback stop channel alive for the task's whole lifetime
/// can own the spawn themselves (the `None` case in
/// `CatalogStore::spawn_data_version_poller`, #650).
pub async fn run_data_version_poller(
    log: CatalogEventLog,
    poll_interval: Duration,
    mut stop_rx: tokio::sync::watch::Receiver<bool>,
    mut last_version: u32,
    mut last_seen_seq: i64,
) {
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
            _ = stop_requested(&mut stop_rx) => break,
        }
    }
}

#[cfg(test)]
mod issue_1188_tests {
    use super::*;
    use crate::engine::catalog::events::Precondition;
    use tempfile::tempdir;

    #[tokio::test]
    async fn watch_resume_over_pruned_gap_is_rejected() {
        let temp = tempdir().unwrap();
        let log = CatalogEventLog::open(temp.path().join("events.db")).unwrap();
        for i in 1..=4 {
            log.append(
                "deliverable/proj/doc.txt",
                Precondition::Unconditional,
                vec![
                    crate::engine::catalog::events::UncommittedEvent::deliverable_version_recorded(
                        format!("urn:kervan:artifact:proj:doc:{}", i),
                        format!("docs/doc-{}.txt", i),
                        format!("hash-{}", i),
                        None,
                        None,
                    )
                    .unwrap(),
                ],
            )
            .unwrap();
        }
        assert_eq!(log.prune_events_before_seq(3).unwrap(), 2);

        let err = EventWatcher::new(log.clone(), Some(0), WatchFilter::default())
            .expect_err("resuming before a pruned prefix must not silently skip sequences");
        assert!(
            err.to_string().contains("pruned")
                && err.to_string().contains("seq 3")
                && err.to_string().contains("re-attach from seq 2"),
            "unexpected error: {}",
            err
        );

        // Resuming at the first retained sequence remains a clean handoff.
        let watcher = EventWatcher::new(log, Some(2), WatchFilter::default()).unwrap();
        assert_eq!(watcher.last_delivered_seq(), 2);
    }

    #[tokio::test]
    async fn fresh_watch_across_pruned_history_is_accepted() {
        let temp = tempdir().unwrap();
        let log = CatalogEventLog::open(temp.path().join("events.db")).unwrap();
        for i in 1..=4 {
            log.append(
                "deliverable/proj/doc.txt",
                Precondition::Unconditional,
                vec![
                    crate::engine::catalog::events::UncommittedEvent::deliverable_version_recorded(
                        format!("urn:kervan:artifact:proj:doc:{}", i),
                        format!("docs/doc-{}.txt", i),
                        format!("hash-{}", i),
                        None,
                        None,
                    )
                    .unwrap(),
                ],
            )
            .unwrap();
        }
        assert_eq!(log.prune_events_before_seq(3).unwrap(), 2);

        // A fresh watch (from_seq = None) attaches at the head even though
        // retention removed seq 1-2; it must replay the retained events 3 and 4.
        let mut watcher = EventWatcher::new(log, None, WatchFilter::default()).unwrap();
        assert_eq!(watcher.last_delivered_seq(), 0);

        for expected_seq in [3, 4] {
            let event = tokio::time::timeout(Duration::from_secs(2), watcher.next())
                .await
                .expect("fresh watch must not hang")
                .unwrap()
                .expect("retained history must be delivered");
            assert_eq!(event.seq, expected_seq);
        }
        assert_eq!(watcher.last_delivered_seq(), 4);
    }
}
