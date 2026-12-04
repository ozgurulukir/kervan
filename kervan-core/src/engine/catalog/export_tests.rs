//! Unit tests for the debounced catalog exporter.

use super::*;
use chrono::Utc;
use std::path::PathBuf;
use tempfile::tempdir;

use crate::engine::catalog::entry::{IndexCategory, Provenance};

fn make_test_entry(urn: &str) -> IndexEntry {
    IndexEntry {
        urn: urn.to_string(),
        category: IndexCategory::Artifact,
        name: "test".to_string(),
        relative_path: PathBuf::from("artifacts/test.txt"),
        content_hash: "abcd".to_string(),
        size_bytes: 42,
        created_at: Utc::now(),
        updated_at: Utc::now(),
        provenance: Provenance::default(),
        metadata: serde_json::json!({}),
    }
}

/// Poll for the worker's write instead of sleeping a fixed interval, so a slow
/// CI runner cannot turn a correct write into a timeout flake.
async fn wait_for_content(path: &std::path::Path, needle: &str) -> String {
    for _ in 0..200 {
        if let Ok(read) = std::fs::read_to_string(path) {
            if read.contains(needle) {
                return read;
            }
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    std::fs::read_to_string(path).unwrap_or_default()
}

#[test]
fn test_atomic_export_and_read() {
    let dir = tempdir().unwrap();
    let export_path = dir.path().join("catalog.jsonl");

    let entries = vec![
        make_test_entry("urn:kervan:artifact:proj:1"),
        make_test_entry("urn:kervan:artifact:proj:2"),
    ];

    export_snapshot(&export_path, &entries).unwrap();

    let content = std::fs::read_to_string(&export_path).unwrap();
    let lines: Vec<&str> = content.lines().collect();
    assert_eq!(lines.len(), 2);
}

/// A worker snapshot taken before an explicit flush must not roll the export
/// back when its (slower) write lands after the flush.
#[tokio::test]
async fn test_stale_worker_snapshot_cannot_overwrite_flush() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("catalog.jsonl");
    let gate = Arc::new(Notify::new());
    let entered = Arc::new(Notify::new());
    let getter_gate = gate.clone();
    let getter_entered = entered.clone();

    let exporter = DebouncedExporter::new(
        path.clone(),
        move || {
            let gate = getter_gate.clone();
            let entered = getter_entered.clone();
            let entries: EntriesFuture = Box::pin(async move {
                entered.notify_one();
                gate.notified().await;
                vec![make_test_entry("urn:kervan:artifact:proj:stale")]
            });
            entries
        },
        std::time::Duration::from_millis(10),
    );

    exporter.schedule_export();
    // Park the worker inside the getter so it holds a snapshot older than the
    // explicit flush that follows. The worker read this generation before the
    // flush claims the next one, so the flush's write wins.
    entered.notified().await;
    let expected = exporter.current_generation();

    exporter
        .flush_now(
            expected,
            vec![make_test_entry("urn:kervan:artifact:proj:fresh")],
        )
        .await
        .unwrap();
    gate.notify_one();

    let content = wait_for_content(&path, "fresh").await;
    assert!(
        content.contains("fresh"),
        "flushed snapshot missing: {content}"
    );
    assert!(
        !content.contains("stale"),
        "stale worker write overwrote the flush: {content}"
    );
}

/// #851: an insert landing between the snapshot and the flush must not be
/// dropped. `schedule_export` is exactly what `CatalogStore::insert` calls, so
/// parking it between the generation capture and `flush_now` reproduces the
/// race deterministically without needing a store-level timing seam.
#[tokio::test]
async fn test_insert_between_snapshot_and_flush_is_kept() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("catalog.jsonl");
    let fresh = make_test_entry("urn:kervan:artifact:proj:fresh");

    let exporter = DebouncedExporter::new(
        path.clone(),
        move || {
            let entry = fresh.clone();
            let fut: EntriesFuture = Box::pin(async move { vec![entry] });
            fut
        },
        std::time::Duration::from_millis(10),
    );

    // Snapshot taken before the insert, with its generation.
    let expected = exporter.current_generation();
    let stale_snapshot = vec![make_test_entry("urn:kervan:artifact:proj:stale")];

    // An insert lands between the snapshot and the flush: dirty + generation
    // bump, exactly as `CatalogStore::insert` does via `schedule_export`.
    exporter.schedule_export();

    // The stale flush must decline to commit and leave the worker dirty.
    exporter.flush_now(expected, stale_snapshot).await.unwrap();

    // The worker must still write a fresh snapshot that includes the insert.
    let content = wait_for_content(&path, "fresh").await;
    assert!(
        content.contains("fresh"),
        "insert between snapshot and flush was lost: {content}"
    );
    assert!(
        !content.contains("stale"),
        "stale snapshot was committed: {content}"
    );
}

/// The declined-flush path must be observed before the worker is released:
/// otherwise a buggy flush could commit the stale snapshot, the worker could
/// overwrite it with fresh data, and the sampled file would look correct by the
/// time any assertion ran (#859).
#[tokio::test]
async fn test_declined_flush_writes_nothing_before_the_worker_runs() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("catalog.jsonl");
    let gate = Arc::new(Notify::new());
    let entered = Arc::new(Notify::new());
    let getter_gate = gate.clone();
    let getter_entered = entered.clone();

    let exporter = DebouncedExporter::new(
        path.clone(),
        move || {
            let gate = getter_gate.clone();
            let entered = getter_entered.clone();
            let entries: EntriesFuture = Box::pin(async move {
                entered.notify_one();
                gate.notified().await;
                vec![make_test_entry("urn:kervan:artifact:proj:fresh")]
            });
            entries
        },
        std::time::Duration::from_millis(10),
    );

    // Park the worker inside the getter with generation N.
    exporter.schedule_export();
    entered.notified().await;
    let expected = exporter.current_generation();
    let stale = vec![make_test_entry("urn:kervan:artifact:proj:stale")];

    // An insert lands after the snapshot was taken: the flush must decline.
    exporter.schedule_export();
    exporter.flush_now(expected, stale).await.unwrap();

    // Assert *now*, while the worker is still parked: a flush that ignored the
    // CAS would have written `stale` already.
    let immediate = std::fs::read_to_string(&path).unwrap_or_default();
    assert!(
        !immediate.contains("stale"),
        "a stale flush committed its snapshot before the worker ran: {immediate}"
    );

    // Release the worker and prove the fresh snapshot wins.
    gate.notify_one();
    let mut content = String::new();
    for _ in 0..40 {
        if let Ok(read) = std::fs::read_to_string(&path) {
            if read.contains("fresh") {
                content = read;
                break;
            }
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert!(
        content.contains("fresh"),
        "fresh snapshot missing: {content}"
    );
    assert!(
        !content.contains("stale"),
        "stale snapshot landed: {content}"
    );
}

/// #848: a worker that panics must not pass CI silently. The `JoinHandle` is
/// retained, so `shutdown_and_check` observes the stored `JoinError` instead of
/// letting tokio swallow it (which in release aborts the daemon outright).
#[tokio::test]
async fn test_panicking_worker_is_reported() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("catalog.jsonl");
    let exporter = DebouncedExporter::new(
        path,
        || -> EntriesFuture { panic!("injected worker panic") },
        std::time::Duration::from_millis(10),
    );

    exporter.schedule_export();
    // Let the worker call the panicking getter inside its own task.
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;

    let result = exporter.shutdown_and_check().await;
    let err = result.expect_err("a panicking export worker must be reported");
    assert!(
        err.to_string().contains("worker"),
        "the error must name the dead worker: {err}"
    );
}
