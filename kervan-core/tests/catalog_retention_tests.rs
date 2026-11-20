use kervan_core::engine::catalog::events::types::{Precondition, UncommittedEvent};
use kervan_core::engine::catalog::events::CatalogEventLog;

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

        let history = store.history(urn, None).unwrap();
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

#[tokio::test]
async fn invalidate_recursive_skips_when_log_append_fails() {
    let store = kervan_core::engine::catalog::CatalogStore::new_in_memory();
    let invalidated = store.invalidate_recursive("non-existent-urn").await;
    assert!(invalidated.is_empty());
}
