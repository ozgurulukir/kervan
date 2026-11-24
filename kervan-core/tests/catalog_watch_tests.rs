use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tempfile::tempdir;

use kervan_core::engine::catalog::events::{
    spawn_data_version_poller, CatalogEventLog, EventWatcher, Precondition, UncommittedEvent,
    WatchFilter,
};

fn make_dummy_event(urn: &str, content: &str) -> UncommittedEvent {
    UncommittedEvent::deliverable_version_recorded(
        urn.to_string(),
        "artifacts/out.txt".to_string(),
        content.to_string(),
        None,
        None,
    )
    .unwrap()
}

/// Task 7.0 / Acceptance Criterion 2:
/// Verify that when broadcast channel lags, EventWatcher falls back to SQLite WAL
/// without dropping any events (fixing defect G8).
#[tokio::test]
async fn test_criterion_2_forced_lag_recovers_without_data_loss() {
    let tmp = tempdir().unwrap();
    let log = CatalogEventLog::open(tmp.path().join("events.db")).unwrap();

    let stream = "deliverable/proj/doc.txt";

    // 1. Commit initial event
    log.append(
        stream,
        Precondition::Unconditional,
        vec![make_dummy_event("urn:1", "c1")],
    )
    .unwrap();

    // 2. Attach watcher with max_lag = 5000
    let mut watcher =
        EventWatcher::with_max_lag(log.clone(), Some(0), WatchFilter::default(), 5000)
            .expect("watcher should attach");

    // 3. Receive initial event
    let first = watcher.next_event().await.unwrap().expect("first event");
    assert_eq!(first.seq, 1);

    // 4. Overwhelm the broadcast channel buffer (size 1024) by appending 1500 events
    // without reading from the watcher
    let mut batch = Vec::with_capacity(1500);
    for i in 2..=1501 {
        batch.push(make_dummy_event(&format!("urn:{}", i), &format!("c{}", i)));
    }
    log.append(stream, Precondition::Unconditional, batch)
        .unwrap();

    // 5. Drain the watcher. Because broadcast channel lagged, watcher MUST seamlessly
    // catch up from SQLite WAL and deliver all events from seq 2 to 1501 in exact order.
    let mut current_seq = 1;
    for _ in 2..=1501 {
        let ev = watcher
            .next_event()
            .await
            .unwrap()
            .expect("should deliver event despite channel lag");
        assert_eq!(
            ev.seq,
            current_seq + 1,
            "Sequence must be strictly contiguous"
        );
        current_seq = ev.seq;
    }

    assert_eq!(current_seq, 1501);
}

/// Acceptance Criterion 1:
/// Given a writer committing 10k events while a watcher attaches,
/// when the watcher drains, then it receives every sequence number exactly once in order with no gap.
#[tokio::test]
async fn test_criterion_1_writer_racing_during_watch_attach() {
    let tmp = tempdir().unwrap();
    let log = Arc::new(CatalogEventLog::open(tmp.path().join("events.db")).unwrap());
    let stream = "deliverable/proj/stress.txt";

    let total_events = 2_000; // Scaled for fast, deterministic unit test execution
    let log_writer = Arc::clone(&log);
    let writer_done = Arc::new(AtomicBool::new(false));
    let writer_done_clone = Arc::clone(&writer_done);

    // Background task commits batches concurrently
    let writer_handle = tokio::spawn(async move {
        for chunk in 0..(total_events / 100) {
            let mut batch = Vec::with_capacity(100);
            for i in 0..100 {
                let id = chunk * 100 + i + 1;
                batch.push(make_dummy_event(
                    &format!("urn:{}", id),
                    &format!("c{}", id),
                ));
            }
            log_writer
                .append_async(stream.to_string(), Precondition::Unconditional, batch)
                .await
                .unwrap();
            tokio::task::yield_now().await;
        }
        writer_done_clone.store(true, Ordering::Release);
    });

    // Attach watcher mid-flight
    tokio::time::sleep(Duration::from_millis(5)).await;
    let mut watcher = EventWatcher::with_max_lag(
        (*log).clone(),
        Some(0),
        WatchFilter::default(),
        total_events + 500,
    )
    .expect("watcher attach");

    writer_handle.await.unwrap();

    let mut delivered_seqs = Vec::with_capacity(total_events);
    for _ in 0..total_events {
        let ev = watcher.next_event().await.unwrap().expect("event");
        delivered_seqs.push(ev.seq);
    }

    // Verify exactly 1..=total_events delivered with zero duplicates and zero gaps
    assert_eq!(delivered_seqs.len(), total_events);
    for (i, seq) in delivered_seqs.iter().enumerate() {
        assert_eq!(*seq, (i + 1) as i64, "Sequence mismatch at index {}", i);
    }
}

/// Acceptance Criterion 3:
/// Given a consumer checkpoint at N, when the consumer resumes, then delivery resumes at N+1.
#[tokio::test]
async fn test_criterion_3_consumer_checkpoints_resume() {
    let tmp = tempdir().unwrap();
    let db_file = tmp.path().join("events.db");
    let log = CatalogEventLog::open(&db_file).unwrap();
    let stream = "deliverable/proj/chk.txt";

    // 1. Initial checkpoint is None
    assert_eq!(log.get_checkpoint("gateway_telegram").unwrap(), None);

    // 2. Append 10 events
    for i in 1..=10 {
        log.append(
            stream,
            Precondition::Unconditional,
            vec![make_dummy_event(&format!("urn:{}", i), &format!("c{}", i))],
        )
        .unwrap();
    }

    // 3. Set checkpoint at seq 5
    log.set_checkpoint("gateway_telegram", 5).unwrap();
    assert_eq!(log.get_checkpoint("gateway_telegram").unwrap(), Some(5));

    // 4. Simulate restart: read checkpoint and attach watch from checkpoint seq
    let resume_seq = log.get_checkpoint("gateway_telegram").unwrap().unwrap();
    let mut watcher = log.watch(Some(resume_seq), WatchFilter::default()).unwrap();

    let next_ev = watcher.next_event().await.unwrap().expect("next event");
    assert_eq!(next_ev.seq, 6, "Must resume at checkpoint + 1");

    let next_ev2 = watcher.next_event().await.unwrap().expect("next event 2");
    assert_eq!(next_ev2.seq, 7);
}

/// Acceptance Criterion 4:
/// Cross-process tailing with PRAGMA data_version poller.
#[tokio::test]
async fn test_criterion_4_cross_process_data_version_poller() {
    let tmp = tempdir().unwrap();
    let db_file = tmp.path().join("events.db");

    // Daemon log connection
    let daemon_log = CatalogEventLog::open(&db_file).unwrap();
    // External CLI connection
    let cli_log = CatalogEventLog::open(&db_file).unwrap();

    let (stop_tx, stop_rx) = tokio::sync::watch::channel(false);
    let _poller = spawn_data_version_poller(daemon_log.clone(), Duration::from_millis(50), stop_rx);

    // Attach watcher on the daemon connection
    let mut watcher = daemon_log
        .watch(Some(0), WatchFilter::default())
        .expect("attach");

    // External process writes to SQLite
    cli_log
        .append(
            "deliverable/cli/external.txt",
            Precondition::Unconditional,
            vec![make_dummy_event("urn:ext:1", "external commit")],
        )
        .unwrap();

    // Daemon watcher must receive the event via the data_version poller within 1s
    let ev = tokio::time::timeout(Duration::from_secs(1), watcher.next_event())
        .await
        .expect("timeout waiting for cross-process event")
        .unwrap()
        .expect("must deliver event");

    assert_eq!(ev.seq, 1);
    assert_eq!(ev.stream_id, "deliverable/cli/external.txt");

    let _ = stop_tx.send(true);
}

/// Regression (#650): the poller started the way `main.rs` starts it —
/// no stop channel — used to spin a core at ~190k iterations/s on a
/// dropped-sender stop receiver (the select arm was always ready) and
/// never polled. With the fallback sender owned by the task, the poller
/// stays alive AND actually bridges cross-process writes.
#[tokio::test]
async fn poller_without_stop_channel_polls_and_stays_alive() {
    let tmp = tempdir().unwrap();
    let db_file = tmp.path().join("events.db");

    let daemon_log = CatalogEventLog::open(&db_file).unwrap();
    let cli_log = CatalogEventLog::open(&db_file).unwrap();

    // The `None` stop-channel path on CatalogStore keeps its fallback
    // sender alive; mirror it by holding a sender over the running poller.
    let (_keep_alive_tx, none_rx) = tokio::sync::watch::channel(false);
    let poller = spawn_data_version_poller(daemon_log.clone(), Duration::from_millis(50), none_rx);
    // A dropped-sender stop receiver must terminate promptly instead of
    // spinning forever (#650).
    let (dead_tx, dead_rx) = tokio::sync::watch::channel(false);
    drop(dead_tx);
    let spinner = spawn_data_version_poller(daemon_log.clone(), Duration::from_millis(50), dead_rx);
    tokio::time::timeout(Duration::from_secs(2), spinner)
        .await
        .expect("dropped-sender poller must terminate, not spin")
        .expect("poller task completed without panic");

    let mut watcher = daemon_log
        .watch(Some(0), WatchFilter::default())
        .expect("attach");
    cli_log
        .append(
            "deliverable/cli/external2.txt",
            Precondition::Unconditional,
            vec![make_dummy_event("urn:ext:2", "external commit 2")],
        )
        .unwrap();
    let ev = tokio::time::timeout(Duration::from_secs(1), watcher.next_event())
        .await
        .expect("timeout waiting for cross-process event")
        .unwrap()
        .expect("must deliver event");
    assert_eq!(ev.seq, 1);

    assert!(!poller.is_finished(), "the None-config poller stays alive");
    poller.abort();
}

/// Position requested beyond head returns actionable error.
#[test]
fn test_requested_position_beyond_head_returns_actionable_error() {
    let tmp = tempdir().unwrap();
    let log = CatalogEventLog::open(tmp.path().join("events.db")).unwrap();

    // Log is empty (head = 0)
    let err = log.watch(Some(10), WatchFilter::default()).unwrap_err();
    let msg = err.to_string();
    assert!(msg.contains("Cannot watch from position 10 because the log ends at 0."));
    assert!(msg.contains("To fix, re-watch from 0."));
}

/// Filter matching by stream prefix and event types.
#[tokio::test]
async fn test_watch_filter_stream_prefix_and_event_types() {
    let tmp = tempdir().unwrap();
    let log = CatalogEventLog::open(tmp.path().join("events.db")).unwrap();

    log.append(
        "entry/urn:1",
        Precondition::Unconditional,
        vec![UncommittedEvent::entry_recorded(
            kervan_core::engine::catalog::IndexEntry {
                urn: "urn:1".to_string(),
                category: kervan_core::engine::catalog::IndexCategory::Artifact,
                name: "test".to_string(),
                relative_path: std::path::PathBuf::from("a.txt"),
                content_hash: "h1".to_string(),
                size_bytes: 10,
                created_at: chrono::Utc::now(),
                updated_at: chrono::Utc::now(),
                provenance: kervan_core::engine::catalog::Provenance::default(),
                metadata: serde_json::Value::Null,
            },
            vec![],
            None,
            None,
        )
        .unwrap()],
    )
    .unwrap();

    log.append(
        "deliverable/myproj/out.md",
        Precondition::Unconditional,
        vec![make_dummy_event("urn:deliv:1", "c1")],
    )
    .unwrap();

    let filter = WatchFilter {
        stream_prefix: Some("deliverable/myproj".to_string()),
        event_types: Some(vec!["DeliverableVersionRecorded".to_string()]),
    };

    let mut watcher = log.watch(Some(0), filter).unwrap();
    let ev = watcher.next_event().await.unwrap().expect("event");
    assert_eq!(ev.seq, 2);
    assert_eq!(ev.stream_id, "deliverable/myproj/out.md");
}
