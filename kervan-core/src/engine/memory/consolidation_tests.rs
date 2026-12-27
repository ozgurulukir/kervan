//! Hermetic fixtures for the deterministic consolidation pass (#1365).
//! Every test uses a tempdir path seam; no real `~/.kervan` is touched.

use super::*;
use crate::engine::memory::{
    cleanup::MemoryCleanupScheduler, registry::MemoryStoreRegistry, DecayConfig, MemoryArchive,
    MemoryCategory, MemoryEntry,
};
use std::path::{Path, PathBuf};

const T1: &str = "2026-01-01T00:00:00+00:00";
const T2: &str = "2026-01-02T00:00:00+00:00";
const T3: &str = "2026-01-03T00:00:00+00:00";

fn entry(
    id: &str,
    content: &str,
    category: MemoryCategory,
    topic: Option<&str>,
    created_at: &str,
    valid_from: &str,
) -> MemoryEntry {
    MemoryEntry {
        id: id.to_string(),
        content: content.to_string(),
        category,
        created_at: created_at.to_string(),
        source: "user".to_string(),
        topic_key: topic.map(str::to_string),
        importance: 0.5,
        recall_count: 0,
        last_recalled_at: None,
        archived: false,
        valid_from: valid_from.to_string(),
        valid_until: None,
        supersedes: None,
        superseded_by: None,
    }
}

/// Write fixture rows to `path` and load a clean store from it.
fn store_with(path: PathBuf, entries: &[MemoryEntry]) -> Arc<MemoryStore> {
    let body = entries
        .iter()
        .map(|e| serde_json::to_string(e).unwrap())
        .collect::<Vec<_>>()
        .join("\n")
        + "\n";
    std::fs::write(&path, &body).unwrap();
    let store = Arc::new(MemoryStore::load_with_path(path));
    // These assertions inspect closed rows through `list()`, so opt out of
    // the default temporal filtering.
    store.set_decay_config(DecayConfig {
        temporal_enabled: false,
        ..DecayConfig::default()
    });
    store
}

fn bytes(path: &Path) -> Vec<u8> {
    std::fs::read(path).unwrap()
}

/// Two actives under one topic with different content survive load-time
/// exact-content dedup and exercise multi-active repair.
fn multi_active_topic_fixture() -> Vec<MemoryEntry> {
    vec![
        entry(
            "d1",
            "fact version one",
            MemoryCategory::Fact,
            Some("topic:a"),
            T1,
            T1,
        ),
        entry(
            "d2",
            "fact version two",
            MemoryCategory::Fact,
            Some("topic:a"),
            T2,
            T2,
        ),
    ]
}

#[tokio::test]
async fn disabled_via_zero_interval_leaves_store_byte_identical() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("memory.jsonl");
    let now = chrono::Utc::now().to_rfc3339();
    let entries = vec![
        entry(
            "d1",
            "same fact",
            MemoryCategory::Fact,
            Some("topic:a"),
            &now,
            "",
        ),
        entry(
            "d2",
            "same fact",
            MemoryCategory::Fact,
            Some("topic:a"),
            &now,
            "",
        ),
    ];
    let store = store_with(path.clone(), &entries);
    let before = bytes(&path);
    let archive = Arc::new(MemoryArchive::load_with_path(
        dir.path().join("archive.jsonl"),
    ));
    let config = DecayConfig {
        decay_rate: 1.0,
        consolidation_interval_hours: 0,
        ..DecayConfig::default()
    };
    let scheduler = MemoryCleanupScheduler::new(Arc::clone(&store), archive, config);

    assert!(!scheduler.is_consolidation_due().await);
    scheduler.run_cleanup().await;
    assert_eq!(bytes(&path), before);
}

#[tokio::test]
async fn identical_duplicates_compact_to_one_active_and_second_pass_is_noop() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("memory.jsonl");
    let entries = vec![
        entry(
            "d1",
            "same fact",
            MemoryCategory::Fact,
            Some("topic:a"),
            T1,
            T1,
        ),
        entry(
            "d2",
            "same fact",
            MemoryCategory::Fact,
            Some("topic:a"),
            T2,
            T2,
        ),
        entry(
            "d3",
            "same fact",
            MemoryCategory::Fact,
            Some("topic:a"),
            T3,
            T3,
        ),
    ];
    // Load-time exact-content dedup drops duplicate visible rows, so seed the
    // in-memory duplicate actives directly (as a concurrent append could).
    let store = Arc::new(MemoryStore::load_with_path(path.clone()));
    store.set_decay_config(DecayConfig {
        temporal_enabled: false,
        ..DecayConfig::default()
    });
    for e in &entries {
        store.seed_for_tests(e.clone()).await;
    }

    let delta = consolidate_store(&store).await.unwrap();
    assert_eq!(delta.entries_closed, 2);
    assert_eq!(delta.links_repaired, 0);
    let after_first = bytes(&path);

    let list = store.list().await;
    let active: Vec<_> = list.iter().filter(|e| e.valid_until.is_none()).collect();
    assert_eq!(active.len(), 1);
    assert_eq!(active[0].id, "d3");
    assert_eq!(active[0].supersedes.as_deref(), Some("d2"));
    for id in ["d1", "d2"] {
        let closed = list.iter().find(|e| e.id == id).unwrap();
        assert!(closed.valid_until.is_some());
        assert_eq!(closed.superseded_by.as_deref(), Some("d3"));
        assert_eq!(closed.content, "same fact");
    }
    // Persisted state matches in-memory state on reload, and stays a no-op.
    let reloaded = MemoryStore::load_with_path(path.clone());
    reloaded.set_decay_config(store.decay_config());
    assert_eq!(reloaded.list().await.len(), 3);
    assert!(consolidate_store(&reloaded).await.unwrap().is_noop());

    let second = consolidate_store(&store).await.unwrap();
    assert!(second.is_noop());
    assert_eq!(bytes(&path), after_first);
}

#[tokio::test]
async fn multi_active_topic_repairs_to_latest_valid_from_and_second_pass_is_noop() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("memory.jsonl");
    // `valid_from`, not `created_at`, selects the kept version.
    let entries = vec![
        entry(
            "m1",
            "version one",
            MemoryCategory::Fact,
            Some("incident:db-down"),
            T3,
            T1,
        ),
        entry(
            "m2",
            "version three",
            MemoryCategory::Fact,
            Some("incident:db-down"),
            T1,
            T3,
        ),
        entry(
            "m3",
            "version two",
            MemoryCategory::Fact,
            Some("incident:db-down"),
            T2,
            T2,
        ),
    ];
    let store = store_with(path.clone(), &entries);

    let delta = consolidate_store(&store).await.unwrap();
    assert_eq!(delta.entries_closed, 2);
    let after_first = bytes(&path);

    let list = store.list().await;
    let kept = list.iter().find(|e| e.id == "m2").unwrap();
    assert_eq!(kept.content, "version three");
    assert_eq!(kept.valid_until, None);
    assert_eq!(kept.supersedes.as_deref(), Some("m3"));
    for id in ["m1", "m3"] {
        let closed = list.iter().find(|e| e.id == id).unwrap();
        assert!(closed.valid_until.is_some());
        assert_eq!(closed.superseded_by.as_deref(), Some("m2"));
    }

    assert!(consolidate_store(&store).await.unwrap().is_noop());
    assert_eq!(bytes(&path), after_first);
}

#[tokio::test]
async fn dangling_pointers_cleared_without_content_changes_and_second_pass_is_noop() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("memory.jsonl");
    let mut old = entry("a", "older content", MemoryCategory::Fact, None, T1, T1);
    old.valid_until = Some(T2.to_string());
    old.superseded_by = Some("b".to_string());
    let mut current = entry("b", "current content", MemoryCategory::Fact, None, T2, T2);
    current.supersedes = Some("a".to_string());
    let mut orphan_closed = entry("c", "orphan closed", MemoryCategory::Fact, None, T1, T1);
    orphan_closed.superseded_by = Some("missing-successor".to_string());
    let mut orphan_linked = entry("d", "orphan linked", MemoryCategory::Fact, None, T2, T2);
    orphan_linked.supersedes = Some("missing-predecessor".to_string());
    let entries = vec![old, current, orphan_closed, orphan_linked];
    let store = store_with(path.clone(), &entries);

    let delta = consolidate_store(&store).await.unwrap();
    assert_eq!(delta.links_repaired, 2);
    assert_eq!(delta.entries_closed, 0);
    let after_first = bytes(&path);

    let list = store.list().await;
    let by_id = |id: &str| list.iter().find(|e| e.id == id).unwrap();
    assert_eq!(by_id("a").superseded_by.as_deref(), Some("b"));
    assert_eq!(by_id("b").supersedes.as_deref(), Some("a"));
    assert_eq!(by_id("c").superseded_by, None);
    assert_eq!(by_id("d").supersedes, None);
    for (idx, original) in entries.iter().enumerate() {
        assert_eq!(list[idx].content, original.content);
    }

    assert!(consolidate_store(&store).await.unwrap().is_noop());
    assert_eq!(bytes(&path), after_first);
}

#[tokio::test]
async fn near_duplicate_cluster_counted_but_untouched_and_second_pass_is_noop() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("memory.jsonl");
    // 9/10 shared terms => Jaccard 0.9, at the threshold.
    let entries = vec![
        entry(
            "n1",
            "alpha beta gamma delta epsilon zeta eta theta iota",
            MemoryCategory::Fact,
            None,
            T1,
            T1,
        ),
        entry(
            "n2",
            "alpha beta gamma delta epsilon zeta eta theta iota kappa",
            MemoryCategory::Fact,
            None,
            T2,
            T2,
        ),
        entry(
            "n3",
            "unrelated completely different words here",
            MemoryCategory::Fact,
            None,
            T3,
            T3,
        ),
    ];
    let store = store_with(path.clone(), &entries);
    let before = bytes(&path);

    let delta = consolidate_store(&store).await.unwrap();
    assert_eq!(delta.clusters_found, 1);
    assert_eq!(delta.entries_closed, 0);
    assert_eq!(delta.links_repaired, 0);
    assert!(delta.is_noop());
    assert_eq!(bytes(&path), before);
    assert_eq!(store.list().await.len(), 3);

    let second = consolidate_store(&store).await.unwrap();
    assert_eq!(second.clusters_found, 1);
    assert_eq!(bytes(&path), before);
}

#[tokio::test]
async fn degraded_store_skipped_and_other_stores_still_processed() {
    let dir = tempfile::tempdir().unwrap();
    let bad_path = dir.path().join("bad.jsonl");
    std::fs::create_dir_all(&bad_path).unwrap();
    let degraded = Arc::new(MemoryStore::load_with_path(bad_path.clone()));
    assert!(degraded.degraded_reason().await.is_some());

    let good_path = dir.path().join("good.jsonl");
    let good = store_with(good_path.clone(), &multi_active_topic_fixture());

    let summary = consolidate_stores(&[Arc::clone(&degraded), Arc::clone(&good)]).await;
    assert_eq!(summary.stores_processed, 1);
    assert_eq!(summary.stores_skipped, 1);
    assert_eq!(summary.entries_closed, 1);
    assert_eq!(
        good.list()
            .await
            .iter()
            .filter(|e| e.valid_until.is_none())
            .count(),
        1
    );
    assert!(bad_path.is_dir());
}

#[tokio::test]
async fn project_store_in_registry_gets_consolidated() {
    let dir = tempfile::tempdir().unwrap();
    let default_path = dir.path().join("global.jsonl");
    let project_cwd = dir.path().join("proj");
    std::fs::create_dir_all(project_cwd.join(".kervan")).unwrap();
    let project_path = MemoryStore::project_memory_path(&project_cwd);

    let fixture = multi_active_topic_fixture();
    let default_body = fixture
        .iter()
        .map(|e| serde_json::to_string(e).unwrap())
        .collect::<Vec<_>>()
        .join("\n")
        + "\n";
    std::fs::write(&default_path, &default_body).unwrap();
    std::fs::write(&project_path, &default_body).unwrap();

    let config = DecayConfig {
        decay_rate: 1.0,
        consolidation_interval_hours: 1,
        temporal_enabled: false,
        ..DecayConfig::default()
    };
    let default_store = Arc::new(MemoryStore::load_with_path(default_path.clone()));
    default_store.set_decay_config(config.clone());
    let registry = Arc::new(MemoryStoreRegistry::with_default_path(
        Arc::clone(&default_store),
        default_path.clone(),
    ));
    let project_store = registry.store_for(&project_cwd);
    let archive = Arc::new(MemoryArchive::load_with_path(
        dir.path().join("archive.jsonl"),
    ));
    let scheduler = MemoryCleanupScheduler::new(Arc::clone(&default_store), archive, config)
        .with_stores(registry);

    assert!(scheduler.is_consolidation_due().await);
    scheduler.run_cleanup().await;
    assert!(!scheduler.is_consolidation_due().await);

    for (store, path) in [
        (&default_store, &default_path),
        (&project_store, &project_path),
    ] {
        let list = store.list().await;
        assert_eq!(list.iter().filter(|e| e.valid_until.is_none()).count(), 1);
        let on_disk = MemoryStore::load_with_path(path.clone());
        on_disk.set_decay_config(store.decay_config());
        assert_eq!(
            on_disk
                .list()
                .await
                .iter()
                .filter(|e| e.valid_until.is_none())
                .count(),
            1
        );
    }
    let after_first_default = bytes(&default_path);
    let after_first_project = bytes(&project_path);
    scheduler.run_cleanup().await;
    assert_eq!(bytes(&default_path), after_first_default);
    assert_eq!(bytes(&project_path), after_first_project);
}

#[tokio::test]
async fn consolidation_due_respects_disabled_and_live_config_reload() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("memory.jsonl");
    let store = store_with(path, &multi_active_topic_fixture());
    let archive = Arc::new(MemoryArchive::load_with_path(
        dir.path().join("archive.jsonl"),
    ));
    let scheduler = MemoryCleanupScheduler::new(
        Arc::clone(&store),
        archive,
        DecayConfig {
            consolidation_interval_hours: 0,
            ..DecayConfig::default()
        },
    );

    assert!(!scheduler.is_consolidation_due().await);
    scheduler.update_config(DecayConfig {
        consolidation_interval_hours: 1,
        ..DecayConfig::default()
    });
    assert!(scheduler.is_consolidation_due().await);
    scheduler.run_consolidation().await;
    assert!(!scheduler.is_consolidation_due().await);
}

#[tokio::test]
async fn recency_compares_rfc3339_instants_across_offsets_and_z() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("memory.jsonl");
    let entries = vec![
        // 00:00Z — lexicographically largest, chronologically oldest.
        entry(
            "o1",
            "offset zero",
            MemoryCategory::Fact,
            Some("topic:offsets"),
            T1,
            "2026-01-02T00:00:00+00:00",
        ),
        // 04:00Z — chronologically newest despite the smaller string.
        entry(
            "o2",
            "offset minus five",
            MemoryCategory::Fact,
            Some("topic:offsets"),
            T1,
            "2026-01-01T23:00:00-05:00",
        ),
        // 03:00Z — `Z` suffix, between the other two.
        entry(
            "o3",
            "zulu",
            MemoryCategory::Fact,
            Some("topic:offsets"),
            T1,
            "2026-01-02T03:00:00Z",
        ),
    ];
    let store = store_with(path.clone(), &entries);

    let delta = consolidate_store(&store).await.unwrap();
    assert_eq!(delta.entries_closed, 2);
    let after_first = bytes(&path);

    let list = store.list().await;
    let kept = list.iter().find(|e| e.id == "o2").unwrap();
    assert_eq!(kept.valid_until, None);
    assert_eq!(kept.supersedes.as_deref(), Some("o3"));
    for id in ["o1", "o3"] {
        let closed = list.iter().find(|e| e.id == id).unwrap();
        assert_eq!(closed.superseded_by.as_deref(), Some("o2"));
    }
    assert!(consolidate_store(&store).await.unwrap().is_noop());
    assert_eq!(bytes(&path), after_first);
}

#[tokio::test]
async fn failed_rewrite_rolls_back_in_memory_snapshot() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("memory.jsonl");
    let store = store_with(path.clone(), &multi_active_topic_fixture());
    let before = bytes(&path);
    let before_list = store.list().await;

    let serialize = |entries: &[MemoryEntry]| -> Vec<String> {
        entries
            .iter()
            .map(|e| serde_json::to_string(e).unwrap())
            .collect()
    };
    // Redirect the rewrite target to a directory so the atomic rename fails.
    *store.file_path.lock().await = dir.path().to_path_buf();
    assert!(consolidate_store(&store).await.is_err());
    assert_eq!(serialize(&store.list().await), serialize(&before_list));
    assert_eq!(bytes(&path), before);

    *store.file_path.lock().await = path;
    let delta = consolidate_store(&store).await.unwrap();
    assert_eq!(delta.entries_closed, 1);
}

#[tokio::test]
async fn legacy_row_with_successor_is_not_rewritten_into_chain_cycle() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("memory.jsonl");
    let mut legacy = entry(
        "l1",
        "newer with stale successor",
        MemoryCategory::Fact,
        Some("topic:legacy"),
        T2,
        T2,
    );
    legacy.superseded_by = Some("l2".to_string());
    let older = entry(
        "l2",
        "older content",
        MemoryCategory::Fact,
        Some("topic:legacy"),
        T1,
        T1,
    );
    let entries = vec![legacy, older];
    let store = store_with(path.clone(), &entries);
    let before = bytes(&path);

    let delta = consolidate_store(&store).await.unwrap();
    assert!(delta.is_noop());
    assert_eq!(bytes(&path), before);
    let list = store.list().await;
    assert_eq!(list[0].superseded_by.as_deref(), Some("l2"));
    assert_eq!(list[0].valid_until, None);
    assert_eq!(list[0].supersedes, None);
    assert_eq!(list[1].superseded_by, None);
}

#[tokio::test]
async fn report_only_clustering_runs_without_holding_store_locks() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("memory.jsonl");
    let store = store_with(path, &multi_active_topic_fixture());

    let delta = store
        .apply_consolidation(
            |_| ConsolidationDelta::default(),
            |_| {
                assert!(store.persist.try_lock().is_ok());
                assert!(store.entries.try_lock().is_ok());
                1
            },
        )
        .await
        .unwrap();
    assert_eq!(delta.clusters_found, 1);
}
