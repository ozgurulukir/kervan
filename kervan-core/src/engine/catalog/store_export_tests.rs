//! Regression cover for #843: the debounced catalog exporter must never block
//! the runtime.
//!
//! The worker lives inside a `tokio::spawn`ed task, and the snapshot getter it
//! calls used to take `RwLock::blocking_read`. tokio panics on that call site
//! ("Cannot block the current thread from within a runtime"), which the dev
//! profile swallows inside the task harness — so the worker simply stopped
//! exporting and no test noticed — while the release profile (`panic = "abort"`)
//! aborted the whole process.
//!
//! The first `insert` into a file-backed store also writes an eager snapshot,
//! which hides a dead worker. Every assertion below therefore inspects the
//! *second* insert: only the debounced worker can write it.

use super::*;
use crate::engine::catalog::entry::Provenance;
use chrono::Utc;
use std::path::PathBuf;

fn probe_entry(urn: &str, relative_path: &str) -> IndexEntry {
    IndexEntry {
        urn: urn.to_string(),
        category: IndexCategory::Artifact,
        name: "export probe".to_string(),
        relative_path: PathBuf::from(relative_path),
        content_hash: format!("hash-{urn}"),
        size_bytes: 1,
        created_at: Utc::now(),
        updated_at: Utc::now(),
        provenance: Provenance::default(),
        metadata: serde_json::json!({}),
    }
}

/// Wait for `urn` to reach the export file, bounded by a deadline.
///
/// A single sleep-then-read would hand the whole margin to the CI scheduler;
/// polling keeps a slow runner slow instead of red, and still fails hard when
/// the entry never lands.
async fn wait_for_export(path: &Path, urn: &str) {
    for _ in 0..40 {
        if let Ok(snapshot) = tokio::fs::read_to_string(path).await {
            if snapshot.contains(urn) {
                return;
            }
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    let snapshot = tokio::fs::read_to_string(path).await.unwrap_or_default();
    panic!("timed out waiting for {urn} in the catalog export (#843): {snapshot}");
}

/// The debounce path (`schedule_export` -> worker -> snapshot) keeps writing
/// after its first run instead of dying inside the task.
#[tokio::test]
async fn test_debounced_export_keeps_writing_after_first_run() {
    let temp = tempfile::tempdir().unwrap();
    let catalog_path = temp.path().join(".kervan").join("catalog.jsonl");
    let store = CatalogStore::open(&catalog_path).await.unwrap();

    store
        .insert(probe_entry(
            "urn:kervan:artifact:proj:first",
            "reports/first.md",
        ))
        .await
        .unwrap();
    // Past the 100 ms debounce: the worker fires here and (before the fix)
    // panicked on `blocking_read`, leaving the snapshot frozen at "first".
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;

    store
        .insert(probe_entry(
            "urn:kervan:artifact:proj:second",
            "reports/second.md",
        ))
        .await
        .unwrap();
    wait_for_export(&catalog_path, "urn:kervan:artifact:proj:second").await;

    let snapshot = tokio::fs::read_to_string(&catalog_path).await.unwrap();
    assert!(
        snapshot.contains("urn:kervan:artifact:proj:first"),
        "eager snapshot from the first insert is missing: {snapshot}"
    );
}

/// The shutdown branch (`Drop` -> notify -> flush) calls the same getter, so it
/// has to be async too; the two call sites drift independently.
#[tokio::test]
async fn test_drop_flushes_pending_export() {
    let temp = tempfile::tempdir().unwrap();
    let catalog_path = temp.path().join(".kervan").join("catalog.jsonl");
    {
        let store = CatalogStore::open(&catalog_path).await.unwrap();
        store
            .insert(probe_entry(
                "urn:kervan:artifact:proj:first",
                "reports/first.md",
            ))
            .await
            .unwrap();
        // Let the worker fire once so a panicking getter has been exercised.
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;

        store
            .insert(probe_entry(
                "urn:kervan:artifact:proj:pending",
                "reports/pending.md",
            ))
            .await
            .unwrap();
        // Nothing between `schedule_export()` and this point yields to the
        // runtime, so the worker cannot have run yet. Asserting that keeps the
        // test honest: if a future change introduces a yield there, the
        // debounce branch would produce identical content and silently stand in
        // for the shutdown branch this test exists to cover.
        let before_drop = std::fs::read_to_string(&catalog_path).unwrap();
        assert!(
            !before_drop.contains("urn:kervan:artifact:proj:pending"),
            "the debounce branch ran before the drop, so this test no longer covers the shutdown branch: {before_drop}"
        );
        // Dropping the last store drops the exporter: shutdown + notify, and a
        // dirty flag the worker must still flush on its way out. The flush is
        // best-effort by design — it only lands because this runtime outlives
        // the drop, which a process exiting right after the drop does not.
    }

    wait_for_export(&catalog_path, "urn:kervan:artifact:proj:pending").await;
}

/// #851: an insert landing between `flush_export`'s snapshot and its flush
/// must not be dropped. Reproduce the store's ordering here — capture the
/// generation before `list_all`, insert, then flush the stale snapshot — and
/// assert the worker still writes the new entry.
#[tokio::test]
async fn test_flush_export_keeps_concurrent_insert() {
    let temp = tempfile::tempdir().unwrap();
    let catalog_path = temp.path().join(".kervan").join("catalog.jsonl");
    let store = CatalogStore::open(&catalog_path).await.unwrap();

    // First insert writes the eager snapshot.
    store
        .insert(probe_entry(
            "urn:kervan:artifact:proj:first",
            "reports/first.md",
        ))
        .await
        .unwrap();

    // Mirror flush_export: capture the generation BEFORE the snapshot.
    let expected = store.exporter.as_ref().unwrap().current_generation();
    let stale_snapshot = store.list_all().await;

    // An insert lands between the snapshot and the flush.
    store
        .insert(probe_entry(
            "urn:kervan:artifact:proj:second",
            "reports/second.md",
        ))
        .await
        .unwrap();

    // Flushing the stale snapshot must decline to commit it.
    store
        .exporter
        .as_ref()
        .unwrap()
        .flush_now(expected, stale_snapshot)
        .await
        .unwrap();

    // The debounced worker must still write the second entry.
    wait_for_export(&catalog_path, "urn:kervan:artifact:proj:second").await;
}
