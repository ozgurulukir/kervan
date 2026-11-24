//! Degraded-load guards for `MemoryStore` (#667, second half).
//!
//! Every test injects a read failure with the EISDIR seam — a DIRECTORY sitting
//! at the `memory.jsonl` path — instead of `chmod 000`, which is not
//! deterministic (root ignores mode bits and some filesystems re-apply ACLs).

use super::tests::entry;
use super::*;

/// Create a directory AT `path` so `read_to_string(path)` fails with EISDIR.
fn unreadable_at(path: &std::path::Path) {
    std::fs::create_dir_all(path).expect("dir at memory path");
}

#[tokio::test]
async fn failed_read_marks_store_degraded_and_empty() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("memory.jsonl");
    unreadable_at(&path);

    let store = MemoryStore::load_with_path(path);
    let reason = store
        .degraded_reason()
        .await
        .expect("a failed read must be recorded, not folded into an empty store");
    assert!(
        reason.to_lowercase().contains("read failed"),
        "the marker must name the failure, got {reason:?}"
    );
    assert!(store.list().await.is_empty());
}

#[tokio::test]
async fn project_load_marks_store_degraded() {
    // The daemon builds every per-project store through `load_for_project`
    // (`memory::registry`), so the production loader needs the same guarantee as
    // the global one: a failed read is recorded, not folded into an empty store.
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().join("proj");
    unreadable_at(&cwd.join(".kervan"));
    unreadable_at(&cwd.join(".kervan").join(MEMORY_FILE));

    let store = MemoryStore::load_for_project(&cwd);
    let reason = store
        .degraded_reason()
        .await
        .expect("a failed project read must be recorded");
    assert!(
        reason.to_lowercase().contains("read failed"),
        "the marker must name the failure, got {reason:?}"
    );
    assert_eq!(
        store.file_path().await,
        cwd.join(".kervan").join(MEMORY_FILE)
    );
}

#[tokio::test]
async fn degraded_store_refuses_clear_rewrite() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("memory.jsonl");
    unreadable_at(&path);
    let store = MemoryStore::load_with_path(path.clone());
    assert!(store.degraded_reason().await.is_some());

    // The path becomes a readable regular file again (a repaired mount, a
    // replaced inode). The store's last load still failed, so its snapshot is
    // not the operator's memories and must not be published over them.
    std::fs::remove_dir(&path).unwrap();
    let operator_bytes =
        "{\"id\":\"aaaaaaaa\",\"content\":\"operator fact\",\"category\":\"fact\",\
\"created_at\":\"2026-01-01T00:00:00+00:00\",\"source\":\"op\",\"importance\":0.5,\
\"recall_count\":0,\"last_recalled_at\":null,\"archived\":false}\n";
    std::fs::write(&path, operator_bytes).unwrap();

    let err = store
        .clear()
        .await
        .expect_err("a degraded store must refuse the whole-file rewrite");
    assert!(
        matches!(err, MemoryError::Degraded { .. }),
        "expected the typed refusal, got {err:?}"
    );
    assert!(err.to_string().contains("degraded"));
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        operator_bytes,
        "the operator's file must be byte-identical after a refused rewrite"
    );
}

#[tokio::test]
async fn degraded_store_refuses_delete_rewrite_and_keeps_entries() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("memory.jsonl");
    unreadable_at(&path);
    let store = MemoryStore::load_with_path(path.clone());
    store
        .seed_for_tests(entry("deadbeef", "seeded fact", MemoryCategory::Fact, 0.5))
        .await;
    std::fs::remove_dir(&path).unwrap();
    std::fs::write(&path, "operator-line\n").unwrap();

    let err = store
        .delete("deadbeef")
        .await
        .expect_err("a degraded store must refuse the delete rewrite");
    assert!(matches!(err, MemoryError::Degraded { .. }));
    assert_eq!(
        store.list().await.len(),
        1,
        "the refusal must happen before the in-memory mutation"
    );
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "operator-line\n");
}

#[tokio::test]
async fn clean_load_clears_the_marker_and_allows_rewrites() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("memory.jsonl");
    let line = serde_json::to_string(&entry("aaaa1111", "a fact", MemoryCategory::Fact, 0.5))
        .unwrap()
        + "\n";
    std::fs::write(&path, &line).unwrap();

    let store = MemoryStore::load_with_path(path.clone());
    assert!(
        store.degraded_reason().await.is_none(),
        "a successful load must leave no degraded marker"
    );
    assert_eq!(store.list().await.len(), 1);
    assert_eq!(
        store
            .clear()
            .await
            .expect("clean store must allow a rewrite"),
        1
    );
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "");
}

#[tokio::test]
async fn switch_project_sets_and_clears_the_marker() {
    let dir = tempfile::tempdir().unwrap();
    let readable = dir.path().join("readable");
    std::fs::create_dir_all(readable.join(".kervan")).unwrap();
    let line = serde_json::to_string(&entry(
        "bbbb2222",
        "project fact",
        MemoryCategory::Fact,
        0.5,
    ))
    .unwrap()
        + "\n";
    std::fs::write(readable.join(".kervan").join("memory.jsonl"), &line).unwrap();

    let broken = dir.path().join("broken");
    std::fs::create_dir_all(broken.join(".kervan")).unwrap();
    unreadable_at(&broken.join(".kervan").join("memory.jsonl"));

    let store = MemoryStore::load_with_path(dir.path().join("global.jsonl"));
    assert!(store.degraded_reason().await.is_none());

    store.switch_project(&broken).await;
    assert!(
        store.degraded_reason().await.is_some(),
        "switching to an unreadable project must record the failure"
    );

    store.switch_project(&readable).await;
    assert!(
        store.degraded_reason().await.is_none(),
        "switching to a readable project must clear it"
    );
    assert_eq!(store.list().await.len(), 1);
}

#[tokio::test]
async fn failed_archive_write_restores_exact_active_snapshot() {
    let dir = tempfile::tempdir().unwrap();
    let active_path = dir.path().join("memory.jsonl");
    let archive_path = dir.path().join("memory_archive.jsonl");
    // The archive writer publishes through `<path>.tmp`: a directory there makes
    // the archive write fail with EISDIR before anything is moved.
    std::fs::create_dir_all(archive_path.with_extension("tmp")).unwrap();

    let store = MemoryStore::load_with_path(active_path);
    // Order matters: the low-importance entry sits FIRST, so appending it back
    // during rollback would silently reorder the active store.
    store
        .seed_for_tests(entry(
            "cccc3333",
            "fragile old fact",
            MemoryCategory::Fact,
            0.01,
        ))
        .await;
    store
        .seed_for_tests(entry(
            "dddd4444",
            "critical fact",
            MemoryCategory::Fact,
            0.99,
        ))
        .await;
    let before: Vec<String> = store
        .list()
        .await
        .iter()
        .map(|e| serde_json::to_string(e).unwrap())
        .collect();

    let archive = MemoryArchive::load_with_path(archive_path);
    let config = DecayConfig {
        archive_threshold: 0.5,
        ..DecayConfig::default()
    };
    let result = store.archive_low_importance(&archive, &config).await;
    assert!(
        result.archived_ids.is_empty(),
        "a failed archive write must report nothing archived"
    );

    let after: Vec<String> = store
        .list()
        .await
        .iter()
        .map(|e| serde_json::to_string(e).unwrap())
        .collect();
    assert_eq!(
        after, before,
        "a failed archive must restore the exact pre-archive snapshot: same order, same field values"
    );
    let ids: Vec<String> = store.list().await.into_iter().map(|e| e.id).collect();
    assert_eq!(
        ids,
        vec!["cccc3333".to_string(), "dddd4444".to_string()],
        "the active store order must be preserved, not appended-to"
    );
    assert!(
        archive.list_archived().await.is_empty(),
        "a failed archive write must not leave the entries in the in-memory archive"
    );
}
