use std::path::PathBuf;

use kervan_core::engine::catalog::entry::{IndexCategory, IndexEntry, Provenance};
use kervan_core::engine::catalog::events::types::{Precondition, UncommittedEvent};
use kervan_core::engine::catalog::events::CatalogEventLog;
use kervan_core::engine::catalog::CatalogStore;
use serde_json::json;

fn log_with_n_events(n: usize) -> CatalogEventLog {
    let log = CatalogEventLog::new_in_memory().expect("in-memory log");
    for i in 0..n {
        let event = UncommittedEvent::entry_invalidated(format!("reason-{i}"), None, None, None)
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

#[test]
fn prune_respects_consumer_checkpoint_watermark() {
    let log = log_with_n_events(5);
    log.set_checkpoint("watch", 2).unwrap();

    let deleted = log.prune_events_before_seq(5).unwrap();
    assert_eq!(deleted, 1, "only events below the watermark are deleted");
    assert_eq!(log.read_all(None, None).unwrap().len(), 4);

    log.set_checkpoint("watch", 5).unwrap();
    let deleted = log.prune_events_before_seq(5).unwrap();
    assert_eq!(deleted, 3, "newly-released events are pruned");
    assert_eq!(log.last_seq().unwrap(), 5, "seq numbering is preserved");
    assert_eq!(log.read_all(None, None).unwrap().len(), 1);
}

#[test]
fn prune_without_consumers_follows_the_bound() {
    let log = log_with_n_events(5);
    let deleted = log.prune_events_before_seq(3).unwrap();
    assert_eq!(deleted, 2, "events below the bound are pruned");
    let remaining = log.read_all(None, None).unwrap();
    assert_eq!(remaining.len(), 3);
    assert!(remaining.iter().all(|r| r.seq >= 3));
}

#[test]
fn zero_retention_disables_pruning() {
    let log = log_with_n_events(3);
    let deleted = log.prune_events_older_than(0).unwrap();
    assert_eq!(deleted, 0);
    assert_eq!(log.read_all(None, None).unwrap().len(), 3);
}

#[test]
fn age_window_keeps_recent_events() {
    let log = log_with_n_events(3);
    let deleted = log.prune_events_older_than(90).unwrap();
    assert_eq!(deleted, 0);
    assert_eq!(log.read_all(None, None).unwrap().len(), 3);
}

#[tokio::test]
async fn entry_retention_and_deliverable_history_survives_log_pruning_across_restart() {
    let tmp = tempfile::tempdir().unwrap();
    let db_path = tmp.path().join("catalog-events.db");
    let jsonl_path = tmp.path().join("catalog.jsonl");

    let urn = "urn:kervan:test:deliverable:doc";
    let now = chrono::Utc::now();
    let entry = kervan_core::engine::catalog::entry::IndexEntry {
        urn: urn.to_string(),
        name: "Test Doc".to_string(),
        category: kervan_core::engine::catalog::entry::IndexCategory::Artifact,
        relative_path: std::path::PathBuf::from("artifacts/doc.txt"),
        size_bytes: 42,
        content_hash: "hash123".to_string(),
        created_at: now,
        updated_at: now,
        provenance: kervan_core::engine::catalog::entry::Provenance::default(),
        metadata: serde_json::json!({
            "versions": [
                {
                    "urn": urn,
                    "versioned_path": "artifacts/test_main_abcdef_20261120T120000Z_doc.txt",
                    "content_hash": "hash123"
                }
            ]
        }),
    };

    // 1. Open store, insert entry, flush snapshot
    {
        let store = kervan_core::engine::catalog::CatalogStore::open(&db_path)
            .await
            .unwrap();
        store.insert(entry.clone()).await.unwrap();
        store.flush_export().await.unwrap();
    }

    // Verify snapshot was created
    assert!(jsonl_path.exists());

    // 2. Open log directly, prune entry events, but leave a recent unrelated event
    // so last_seq > 0 (simulating retention compaction where older events are pruned)
    {
        let log = CatalogEventLog::open(&db_path).unwrap();
        let uncommitted_other =
            UncommittedEvent::entry_invalidated("unrelated event".to_string(), None, None, None)
                .unwrap();
        log.append(
            "entry/urn:kervan:other",
            Precondition::Unconditional,
            vec![uncommitted_other],
        )
        .unwrap();

        // Prune the first event (which belonged to `urn`)
        let deleted = log.prune_events_before_seq(2).unwrap();
        assert_eq!(deleted, 1);
        assert!(log.last_seq().unwrap() >= 2);
        // Verify `urn` has 0 events in the log
        assert!(log.read_history_for_urn(urn, None).unwrap().is_empty());
    }

    // 3. Re-open CatalogStore and verify entry and version history survived via snapshot!
    {
        let store = kervan_core::engine::catalog::CatalogStore::open(&db_path)
            .await
            .unwrap();
        let fetched = store.get(urn).await;
        assert!(
            fetched.is_some(),
            "Entry must be restored from snapshot despite pruned log"
        );
        assert_eq!(fetched.unwrap().name, "Test Doc");

        let history = store.history(urn, None).await.unwrap();
        assert!(
            !history.is_empty(),
            "History must fallback to snapshot versions"
        );
        assert_eq!(history[0].details["content_hash"], "hash123");
    }
}

#[test]
fn deliverable_reconcile_orphan_gc_never_deletes_foreign_or_user_files() {
    let tmp = tempfile::tempdir().unwrap();
    let artifacts_dir = tmp.path().join("artifacts");
    std::fs::create_dir_all(&artifacts_dir).unwrap();

    let foreign_file = artifacts_dir.join("foreign.txt");
    let user_notes = artifacts_dir.join("notes.md");
    let valid_versioned = artifacts_dir.join("proj_main_111111_20261120T110000Z_valid.txt");
    let orphan_versioned = artifacts_dir.join("proj_main_abcdef_20261120T120000Z_doc.txt");

    std::fs::write(&foreign_file, b"foreign data").unwrap();
    std::fs::write(&user_notes, b"# Notes").unwrap();
    std::fs::write(&valid_versioned, b"valid versioned deliverable").unwrap();
    std::fs::write(&orphan_versioned, b"orphan versioned deliverable").unwrap();

    let log = CatalogEventLog::open(tmp.path().join("events.db")).unwrap();
    let valid_ev = UncommittedEvent::deliverable_version_recorded(
        "urn:kervan:proj:doc".to_string(),
        "artifacts/proj_main_111111_20261120T110000Z_valid.txt".to_string(),
        "hash_valid".to_string(),
        None,
        None,
    )
    .unwrap();
    log.append(
        "deliverable/proj/doc.txt",
        Precondition::Unconditional,
        vec![valid_ev],
    )
    .unwrap();

    let report =
        kervan_core::engine::catalog::deliverable::reconcile_pointers(tmp.path(), "proj", &log)
            .unwrap();

    // Verify that orphan versioned file was cleaned, but valid deliverable, foreign and user files survived!
    assert_eq!(report.orphans_removed, 1);
    assert!(
        !orphan_versioned.exists(),
        "Orphan versioned file should be removed"
    );
    assert!(
        valid_versioned.exists(),
        "Valid deliverable file must NOT be removed"
    );
    assert!(
        foreign_file.exists(),
        "Foreign file must NOT be deleted by GC"
    );
    assert!(user_notes.exists(), "User notes must NOT be deleted by GC");
}

#[tokio::test]
async fn local_only_catalog_visibility_isolation() {
    let store = kervan_core::engine::catalog::CatalogStore::new_in_memory();
    assert_eq!(
        store.fleet_visibility(),
        kervan_core::engine::catalog::FleetVisibility::OriginTagged
    );

    store.set_fleet_visibility(kervan_core::engine::catalog::FleetVisibility::LocalOnly);
    assert_eq!(
        store.fleet_visibility(),
        kervan_core::engine::catalog::FleetVisibility::LocalOnly
    );
}

/// Regression: a snapshot reconstruction must rebuild the `inputs`/`dependents`
/// graph from each entry's `metadata.dependencies`. Otherwise a pruned-log
/// restart loses every edge and cascading invalidation silently stops.
#[tokio::test]
async fn cascading_invalidation_survives_pruned_entry_events() {
    let tmp = tempfile::tempdir().unwrap();
    let db_path = tmp.path().join("catalog-events.db");

    let up_urn = "urn:kervan:test:upstream";
    let down_urn = "urn:kervan:test:downstream";
    let now = chrono::Utc::now();

    let upstream = IndexEntry {
        urn: up_urn.to_string(),
        name: "Upstream".into(),
        category: IndexCategory::Artifact,
        relative_path: PathBuf::from("artifacts/up.txt"),
        size_bytes: 1,
        content_hash: "uphash".into(),
        created_at: now,
        updated_at: now,
        provenance: Provenance::default(),
        metadata: json!({}),
    };
    let downstream = IndexEntry {
        urn: down_urn.to_string(),
        name: "Downstream".into(),
        category: IndexCategory::Artifact,
        relative_path: PathBuf::from("artifacts/down.txt"),
        size_bytes: 1,
        content_hash: "downhash".into(),
        created_at: now,
        updated_at: now,
        provenance: Provenance::default(),
        metadata: json!({ "dependencies": [up_urn] }),
    };

    // Persist both entries and flush the snapshot.
    {
        let store = CatalogStore::open(&db_path).await.unwrap();
        store.insert(upstream).await.unwrap();
        store.insert(downstream).await.unwrap();
        store.flush_export().await.unwrap();
    }

    // Prune both EntryRecorded events, keeping a later unrelated event so the
    // log is non-empty (retention compaction, not a full wipe).
    {
        let log = CatalogEventLog::open(&db_path).unwrap();
        let other = UncommittedEvent::entry_invalidated("keep".into(), None, None, None).unwrap();
        log.append(
            "entry/urn:kervan:other",
            Precondition::Unconditional,
            vec![other],
        )
        .unwrap();
        assert_eq!(log.prune_events_before_seq(3).unwrap(), 2);
        assert!(log.read_history_for_urn(up_urn, None).unwrap().is_empty());
    }

    // Restart: the dependency edge must be reconstructed from the snapshot.
    {
        let store = CatalogStore::open(&db_path).await.unwrap();
        let invalidated = store.invalidate_recursive(up_urn).await;
        assert_eq!(
            invalidated,
            vec![down_urn.to_string()],
            "cascading invalidation must survive a pruned-log restart"
        );
    }
}

/// Regression: replaying the event log on top of the snapshot must not
/// duplicate `DeliverableVersionRecorded` entries.
#[tokio::test]
async fn deliverable_versions_not_duplicated_across_restarts() {
    let tmp = tempfile::tempdir().unwrap();
    let db_path = tmp.path().join("catalog-events.db");
    let urn = "urn:kervan:test:versioned";
    let vpath = "artifacts/test_main_abcdef_20261120T120000Z_doc.txt";
    let now = chrono::Utc::now();

    let entry = IndexEntry {
        urn: urn.to_string(),
        name: "Versioned".into(),
        category: IndexCategory::Artifact,
        relative_path: PathBuf::from("artifacts/doc.txt"),
        size_bytes: 1,
        content_hash: "hash123".into(),
        created_at: now,
        updated_at: now,
        provenance: Provenance::default(),
        metadata: json!({ "versions": [{
            "urn": urn,
            "versioned_path": vpath,
            "content_hash": "hash123"
        }] }),
    };

    {
        let store = CatalogStore::open(&db_path).await.unwrap();
        store.insert(entry).await.unwrap();
        let ev = UncommittedEvent::deliverable_version_recorded(
            urn.to_string(),
            vpath.to_string(),
            "hash123".into(),
            None,
            None,
        )
        .unwrap();
        store
            .event_log()
            .append(
                "deliverable/proj/doc.txt",
                Precondition::Unconditional,
                vec![ev],
            )
            .unwrap();
        store.flush_export().await.unwrap();
    }

    for _ in 0..2 {
        let store = CatalogStore::open(&db_path).await.unwrap();
        let len = store
            .state()
            .read()
            .await
            .deliverable_versions
            .get(urn)
            .map(|v| v.len())
            .unwrap_or(0);
        assert_eq!(len, 1, "version must not be duplicated after restart");
    }
}

/// Regression: a corrupt snapshot must fail loudly instead of being silently
/// discarded (which would permanently lose state once the log is pruned).
#[tokio::test]
async fn open_rejects_corrupt_snapshot() {
    let tmp = tempfile::tempdir().unwrap();
    let db_path = tmp.path().join("catalog-events.db");
    let jsonl_path = tmp.path().join("catalog.jsonl");

    // Seed a log event so `import_legacy_catalog_if_empty` is skipped and the
    // corrupt-snapshot path in `restore_initial_state_with_log` is exercised.
    {
        let log = CatalogEventLog::open(&db_path).unwrap();
        let ev = UncommittedEvent::entry_invalidated("seed".into(), None, None, None).unwrap();
        log.append("entry/seed", Precondition::Unconditional, vec![ev])
            .unwrap();
    }
    std::fs::write(&jsonl_path, "{not valid json\n").unwrap();

    let result = CatalogStore::open(&db_path).await;
    assert!(
        result.is_err(),
        "corrupt snapshot must fail loud, not reset state"
    );
}

/// Regression: the `history()` snapshot fallback must honor `max_seq`.
#[tokio::test]
async fn history_fallback_respects_max_seq() {
    let tmp = tempfile::tempdir().unwrap();
    let db_path = tmp.path().join("catalog-events.db");
    let urn = "urn:kervan:test:hist";
    let now = chrono::Utc::now();

    let entry = IndexEntry {
        urn: urn.to_string(),
        name: "Hist".into(),
        category: IndexCategory::Artifact,
        relative_path: PathBuf::from("artifacts/hist.txt"),
        size_bytes: 1,
        content_hash: "h".into(),
        created_at: now,
        updated_at: now,
        provenance: Provenance::default(),
        metadata: json!({ "versions": [
            {"urn": urn, "versioned_path": "a.txt", "content_hash": "h1"},
            {"urn": urn, "versioned_path": "b.txt", "content_hash": "h2"},
            {"urn": urn, "versioned_path": "c.txt", "content_hash": "h3"}
        ] }),
    };

    {
        let store = CatalogStore::open(&db_path).await.unwrap();
        store.insert(entry).await.unwrap();
        store.flush_export().await.unwrap();
    }
    // Prune the EntryRecorded event so `history()` uses the snapshot fallback.
    {
        let log = CatalogEventLog::open(&db_path).unwrap();
        let other = UncommittedEvent::entry_invalidated("keep".into(), None, None, None).unwrap();
        log.append("entry/other", Precondition::Unconditional, vec![other])
            .unwrap();
        assert_eq!(log.prune_events_before_seq(2).unwrap(), 1);
    }
    {
        let store = CatalogStore::open(&db_path).await.unwrap();
        assert_eq!(store.history(urn, None).await.unwrap().len(), 3);
        assert_eq!(store.history(urn, Some(2)).await.unwrap().len(), 2);
    }
}

/// Regression: loose `_v<digit>` names and multibyte filenames are user data,
/// not deliverables — GC must neither delete them nor panic on them.
#[test]
fn orphan_gc_preserves_loose_v_suffixed_and_multibyte_user_files() {
    let tmp = tempfile::tempdir().unwrap();
    let artifacts_dir = tmp.path().join("artifacts");
    std::fs::create_dir_all(&artifacts_dir).unwrap();

    let notes_v2 = artifacts_dir.join("notes_v2.md");
    let draft = artifacts_dir.join("draft_v1_final.md");
    let multibyte = artifacts_dir.join("报1234567T123456Z.txt");
    let valid = artifacts_dir.join("proj_main_111111_20261120T110000Z_valid.txt");
    for p in [&notes_v2, &draft, &multibyte, &valid] {
        std::fs::write(p, b"content").unwrap();
    }

    let log = CatalogEventLog::open(tmp.path().join("events.db")).unwrap();
    let ev = UncommittedEvent::deliverable_version_recorded(
        "urn:kervan:proj:valid".into(),
        "artifacts/proj_main_111111_20261120T110000Z_valid.txt".into(),
        "hash".into(),
        None,
        None,
    )
    .unwrap();
    log.append(
        "deliverable/proj/valid.txt",
        Precondition::Unconditional,
        vec![ev],
    )
    .unwrap();

    let report =
        kervan_core::engine::catalog::deliverable::reconcile_pointers(tmp.path(), "proj", &log)
            .unwrap();

    assert_eq!(report.orphans_removed, 0);
    assert!(notes_v2.exists(), "notes_v2.md must be preserved");
    assert!(draft.exists(), "loose _v name must be preserved");
    assert!(multibyte.exists(), "multibyte filename must not panic GC");
    assert!(valid.exists());
}

/// Regression: a snapshot `versioned_path` with `..` must not steer GC outside
/// the project tree.
#[test]
fn orphan_gc_rejects_parent_traversal_snapshot_paths() {
    let tmp = tempfile::tempdir().unwrap();
    let cwd = tmp.path().join("project");
    let outside = tmp.path().join("outside");
    std::fs::create_dir_all(cwd.join(".kervan")).unwrap();
    std::fs::create_dir_all(&outside).unwrap();

    let victim = outside.join("keep_20261120T120000Z.txt");
    std::fs::write(&victim, b"precious").unwrap();

    let entry = IndexEntry {
        urn: "urn:kervan:proj:evil".into(),
        name: "evil".into(),
        category: IndexCategory::Artifact,
        relative_path: PathBuf::from("artifacts/evil.txt"),
        size_bytes: 1,
        content_hash: "h".into(),
        created_at: chrono::Utc::now(),
        updated_at: chrono::Utc::now(),
        provenance: Provenance::default(),
        metadata: json!({ "versions": [{
            "urn": "urn:kervan:proj:evil",
            "versioned_path": "../outside/evil_20261120T120000Z.txt",
            "content_hash": "h"
        }] }),
    };
    let snapshot = cwd.join(".kervan").join("catalog.jsonl");
    std::fs::write(
        &snapshot,
        format!("{}\n", serde_json::to_string(&entry).unwrap()),
    )
    .unwrap();

    let log = CatalogEventLog::open(cwd.join(".kervan/events.db")).unwrap();
    let _report =
        kervan_core::engine::catalog::deliverable::reconcile_pointers(&cwd, "proj", &log).unwrap();

    assert!(
        victim.exists(),
        "a parent-traversing snapshot path must not steer GC outside the project tree"
    );
}

/// Regression: a dependent whose invalidation event fails to append must be
/// skipped, exercising the append-failure gating branch.
#[tokio::test]
async fn invalidate_recursive_skips_when_log_append_fails() {
    let store = CatalogStore::new_in_memory();
    let root_urn = "urn:kervan:test:root";
    // A URN containing a control character yields an invalid stream id, so
    // the append inside `invalidate_recursive` deterministically fails.
    let bad_dep = "urn:kervan:test:bad\nurn";
    {
        let mut guard = store.state().write().await;
        guard
            .dependents
            .entry(root_urn.to_string())
            .or_default()
            .insert(bad_dep.to_string());
    }

    let invalidated = store.invalidate_recursive(root_urn).await;
    assert!(
        invalidated.is_empty(),
        "a dependent whose invalidation event cannot be appended must be skipped"
    );
}
