use super::tests::{entry, temp_store};
use super::*;

#[tokio::test]
async fn switch_project_resets_recall_debounce() {
    let (dir, store) = temp_store("memory.jsonl");
    let first = store
        .add(
            "first project memory".to_string(),
            MemoryCategory::Fact,
            "auto".to_string(),
        )
        .await
        .unwrap();
    // Arms the debounce timestamp (immediate leading-edge write).
    store
        .record_recall(
            std::slice::from_ref(&first.entry.id),
            &DecayConfig::default(),
        )
        .await;

    // A second project with its own memory file.
    let new_project = dir.path().join("new-project");
    std::fs::create_dir_all(new_project.join(".kervan")).unwrap();
    let second = entry(
        "second-id",
        "second project memory",
        MemoryCategory::Fact,
        0.5,
    );
    std::fs::write(
        new_project.join(".kervan").join("memory.jsonl"),
        serde_json::to_string(&second).unwrap() + "\n",
    )
    .unwrap();

    store.switch_project(&new_project).await;
    // Immediately recall on the new project: must NOT be skipped by the
    // debounce timestamp left over from the old project (#545).
    store
        .record_recall(&["second-id".to_string()], &DecayConfig::default())
        .await;

    tokio::time::sleep(std::time::Duration::from_millis(650)).await;
    let reloaded = MemoryStore::load_with_path(new_project.join(".kervan").join("memory.jsonl"));
    let persisted = reloaded.list().await;
    assert_eq!(persisted.len(), 1);
    assert_eq!(
        persisted[0].recall_count, 1,
        "recall right after a project switch must not be skipped"
    );
}

#[tokio::test]
async fn record_recall_matches_ids_exactly_not_by_prefix() {
    // A short/prefix id must not boost longer ids that merely start
    // with it; production callers always pass full entry ids.
    let (_dir, store) = temp_store("memory.jsonl");
    store
        .seed_for_tests(entry(
            "filler0",
            "first filler fact",
            MemoryCategory::Fact,
            0.5,
        ))
        .await;
    store
        .seed_for_tests(entry(
            "filler1",
            "second filler fact",
            MemoryCategory::Fact,
            0.5,
        ))
        .await;
    store
        .record_recall(&["filler".to_string()], &DecayConfig::default())
        .await;
    for e in store.list().await {
        assert_eq!(e.recall_count, 0, "prefix id must not boost {}", e.id);
    }
}

#[tokio::test]
async fn record_recall_with_no_matches_skips_rewrite() {
    let (_dir, store) = temp_store("memory.jsonl");
    store
        .add(
            "something".to_string(),
            MemoryCategory::Fact,
            "auto".to_string(),
        )
        .await
        .unwrap();
    // Must not panic or touch the file.
    store
        .record_recall(&["zzzz".to_string()], &DecayConfig::default())
        .await;
    let list = store.list().await;
    assert_eq!(list[0].recall_count, 0);
}

#[tokio::test]
async fn memory_file_gets_owner_only_permissions() {
    let (_dir, store) = temp_store("memory.jsonl");
    store
        .add(
            "secret-ish memory".to_string(),
            MemoryCategory::Fact,
            "auto".to_string(),
        )
        .await
        .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let meta = std::fs::metadata(_dir.path().join("memory.jsonl")).unwrap();
        assert_eq!(meta.permissions().mode() & 0o777, 0o600);
    }
}

#[tokio::test]
async fn high_concurrency_stress_test_100_concurrent_operations() {
    let (_dir, store) = temp_store("memory.jsonl");
    let store = std::sync::Arc::new(store);

    let mut handles = Vec::new();
    // 50 concurrent writers and 50 concurrent readers
    for i in 0..50 {
        let s = std::sync::Arc::clone(&store);
        handles.push(tokio::spawn(async move {
            s.add(
                format!("concurrent memory entry {}", i),
                MemoryCategory::Fact,
                "stress_test".to_string(),
            )
            .await
            .unwrap();
        }));
    }
    for _ in 0..50 {
        let s = std::sync::Arc::clone(&store);
        handles.push(tokio::spawn(async move {
            let _ = s.list().await;
        }));
    }

    for h in handles {
        h.await.unwrap();
    }

    let all = store.list().await;
    assert_eq!(all.len(), 50);

    // Verify reloaded store matches
    let path = _dir.path().join("memory.jsonl");
    let reloaded = MemoryStore::load_with_path(path);
    let reloaded_entries = reloaded.list().await;
    assert_eq!(reloaded_entries.len(), 50);
}

#[tokio::test]
async fn test_upsert_deliverable_decision_flow() {
    let (_dir, store) = temp_store("memory.jsonl");
    // Exercise the legacy in-place update path with temporal filtering off.
    store.set_decay_config(DecayConfig {
        temporal_enabled: false,
        ..DecayConfig::default()
    });
    let source = "deliverable:urn:kervan:artifact:myproj:rfc-001.md";

    // 1. Initial insert
    let outcome1 = store
        .upsert_deliverable_decision(
            source,
            "[RFC-001] We adopt SQLite append-only log.".to_string(),
            0.85,
        )
        .await
        .unwrap();
    assert!(outcome1.created);
    assert_eq!(outcome1.entry.category, MemoryCategory::Decision);
    assert_eq!(outcome1.entry.importance, 0.85);
    assert_eq!(outcome1.entry.recall_count, 0);

    // 2. Exact same content -> idempotent (created: false, same id)
    let outcome2 = store
        .upsert_deliverable_decision(
            source,
            "[RFC-001] We adopt SQLite append-only log.".to_string(),
            0.85,
        )
        .await
        .unwrap();
    assert!(!outcome2.created);
    assert_eq!(outcome2.entry.id, outcome1.entry.id);

    let list_after_idempotent = store.list().await;
    assert_eq!(list_after_idempotent.len(), 1);

    // 3. Content updated in v2 of deliverable
    let outcome3 = store
        .upsert_deliverable_decision(
            source,
            "[RFC-001] We adopt SQLite in WAL mode with petgraph indexing.".to_string(),
            0.90,
        )
        .await
        .unwrap();
    assert!(!outcome3.created);
    assert_eq!(outcome3.entry.id, outcome1.entry.id);
    assert_eq!(outcome3.entry.importance, 0.90);
    assert_eq!(outcome3.entry.recall_count, 1);
    assert!(outcome3.entry.last_recalled_at.is_some());

    // Verify disk matches
    let path = _dir.path().join("memory.jsonl");
    let reloaded = MemoryStore::load_with_path(path);
    let entries = reloaded.list().await;
    assert_eq!(entries.len(), 1);
    assert_eq!(
        entries[0].content,
        "[RFC-001] We adopt SQLite in WAL mode with petgraph indexing."
    );
    assert_eq!(entries[0].recall_count, 1);

    // 4. Security rejection
    let rejected = store
        .upsert_deliverable_decision(
            source,
            "sk-123456789012345678901234567890".to_string(),
            0.85,
        )
        .await;
    assert!(rejected.is_err());
}

#[test]
fn temp_path_is_unique_per_writer() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("memory.jsonl");
    let a = temp_path_for(&path);
    let b = temp_path_for(&path);
    assert_ne!(a, b, "each writer must get a distinct temp path");
    let name = a.file_name().unwrap().to_string_lossy();
    assert!(name.starts_with("memory.jsonl.tmp."), "got {name}");
    assert!(name.contains(&std::process::id().to_string()), "got {name}");
}
