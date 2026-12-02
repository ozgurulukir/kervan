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
    // explicit flush that follows.
    entered.notified().await;

    exporter
        .flush_now(vec![make_test_entry("urn:kervan:artifact:proj:fresh")])
        .await
        .unwrap();
    gate.notify_one();
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;

    let content = std::fs::read_to_string(&path).unwrap();
    assert!(
        content.contains("fresh"),
        "flushed snapshot missing: {content}"
    );
    assert!(
        !content.contains("stale"),
        "stale worker write overwrote the flush: {content}"
    );
}
