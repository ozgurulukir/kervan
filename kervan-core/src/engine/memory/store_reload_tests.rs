//! Hermetic tempdir tests for explicit memory reload (#1368).

use std::sync::Arc;

use super::{reload_succeeded, StoreReloadOutcome};
use crate::engine::memory::store::{MemoryCategory, MemoryEntry, MemoryStore};
use crate::engine::memory::MemoryStoreRegistry;

fn entry(id: &str, content: &str) -> MemoryEntry {
    MemoryEntry {
        id: id.to_string(),
        content: content.to_string(),
        category: MemoryCategory::Fact,
        created_at: "2026-01-01T00:00:00+00:00".to_string(),
        source: "test".to_string(),
        importance: 0.5,
        ..Default::default()
    }
}

fn jsonl(entries: &[MemoryEntry]) -> String {
    entries
        .iter()
        .map(|e| serde_json::to_string(e).expect("serialize entry"))
        .collect::<Vec<_>>()
        .join("\n")
        + "\n"
}

fn write_file(path: &std::path::Path, entries: &[MemoryEntry]) {
    std::fs::write(path, jsonl(entries)).expect("write memory file");
}

fn unreadable_at(path: &std::path::Path) {
    std::fs::create_dir_all(path).expect("dir at memory path");
}

#[tokio::test]
async fn external_edit_is_reflected_in_search_and_prompt_fragment() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("memory.jsonl");
    let a = entry("aaaaaaaa", "alpha needle");
    let b = entry("bbbbbbbb", "beta needle");
    let c = entry("cccccccc", "gamma needle");
    write_file(&path, &[a.clone(), b]);
    let store = MemoryStore::load_with_path(path.clone());

    // A different tool / manual edit removes B and appends C on disk.
    write_file(&path, &[a.clone(), c.clone()]);
    let before: Vec<String> = store.list().await.into_iter().map(|e| e.content).collect();
    assert_eq!(before, vec!["alpha needle", "beta needle"]);

    assert_eq!(store.reload_from_disk().await.unwrap(), 2);
    let after: Vec<String> = store.list().await.into_iter().map(|e| e.content).collect();
    assert_eq!(after, vec!["alpha needle", "gamma needle"]);

    let hits = store.search_scored("gamma", None, false, 10).await;
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].1.id, c.id);
    let fragment = store.build_prompt_fragment().await.expect("fragment");
    assert!(fragment.contains("gamma needle"), "got {fragment:?}");
    assert!(!fragment.contains("beta needle"), "got {fragment:?}");
}

#[tokio::test]
async fn corrupt_journal_reports_error_and_keeps_entries() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("memory.jsonl");
    let a = entry("aaaaaaaa", "operator fact");
    write_file(&path, std::slice::from_ref(&a));
    let store = MemoryStore::load_with_path(path.clone());

    // `try_load_with_path` replays the journal first; a corrupt journal is a
    // deterministic parse failure even for root (unlike chmod 000).
    let journal = dir.path().join("memory_two_file.journal.json");
    std::fs::write(&journal, "{not json").unwrap();
    let err = store
        .reload_from_disk()
        .await
        .expect_err("corrupt journal must fail the reload");
    assert!(err.contains("corrupt recovery journal"), "got {err:?}");
    assert!(store.degraded_reason().await.is_none());
    assert_eq!(
        store
            .list()
            .await
            .into_iter()
            .map(|e| e.content)
            .collect::<Vec<_>>(),
        vec!["operator fact"]
    );

    // Repair the file and confirm the next successful write still works.
    std::fs::remove_file(&journal).unwrap();
    let outcome = store
        .add(
            "next write".to_string(),
            MemoryCategory::Fact,
            "user".to_string(),
        )
        .await
        .expect("next write must succeed on a clean store");
    assert_eq!(outcome.entry.content, "next write");
    assert_eq!(store.list().await.len(), 2);
}

#[tokio::test]
async fn unreadable_file_reports_error_and_keeps_entries() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("memory.jsonl");
    let a = entry("aaaaaaaa", "operator fact");
    write_file(&path, std::slice::from_ref(&a));
    let store = MemoryStore::load_with_path(path.clone());

    std::fs::remove_file(&path).unwrap();
    unreadable_at(&path);
    let err = store
        .reload_from_disk()
        .await
        .expect_err("EISDIR must fail the reload");
    assert!(err.contains("read failed"), "got {err:?}");
    assert_eq!(store.list().await.len(), 1);
    assert!(store.degraded_reason().await.is_none());

    std::fs::remove_dir(&path).unwrap();
    write_file(&path, &[a]);
    store
        .add(
            "after repair".to_string(),
            MemoryCategory::Fact,
            "user".to_string(),
        )
        .await
        .expect("write after repair must succeed");
    assert_eq!(store.list().await.len(), 2);
}

#[tokio::test]
async fn degraded_store_reload_clears_marker_on_valid_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("memory.jsonl");
    unreadable_at(&path);
    let store = MemoryStore::load_with_path(path.clone());
    let reason = store
        .degraded_reason()
        .await
        .expect("initial failed load degrades the store");

    std::fs::remove_dir(&path).unwrap();
    write_file(&path, &[entry("aaaaaaaa", "recovered fact")]);
    assert_eq!(store.reload_from_disk().await.unwrap(), 1);
    assert!(store.degraded_reason().await.is_none());
    assert_eq!(store.list().await.len(), 1);
    // Dedup/supersede rewrites are no longer refused.
    let res = store.delete("aaaaaaaa").await;
    assert!(matches!(res, Ok(true)), "got {res:?}");
    assert!(store.degraded_reason().await.is_none(), "{reason}");
}

#[tokio::test]
async fn degraded_store_reload_keeps_state_on_still_invalid_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("memory.jsonl");
    unreadable_at(&path);
    let store = MemoryStore::load_with_path(path.clone());
    let reason = store.degraded_reason().await.unwrap();

    let err = store
        .reload_from_disk()
        .await
        .expect_err("still-unreadable file must fail");
    assert!(err.contains("read failed"), "got {err:?}");
    assert_eq!(store.degraded_reason().await, Some(reason));
    assert!(store.list().await.is_empty());
}

#[tokio::test]
async fn unchanged_file_reload_does_not_rewrite_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("memory.jsonl");
    write_file(
        &path,
        &[
            entry("aaaaaaaa", "stable one"),
            entry("bbbbbbbb", "stable two"),
        ],
    );
    let store = MemoryStore::load_with_path(path.clone());
    let before = std::fs::read(&path).unwrap();

    assert_eq!(store.reload_from_disk().await.unwrap(), 2);
    assert_eq!(store.reload_from_disk().await.unwrap(), 2);
    assert_eq!(std::fs::read(&path).unwrap(), before);
    let temps: Vec<_> = std::fs::read_dir(dir.path())
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.file_name().unwrap().to_string_lossy().contains(".tmp."))
        .collect();
    assert!(
        temps.is_empty(),
        "reload must not write temp files: {temps:?}"
    );
}

#[tokio::test]
async fn registry_reload_succeeds_store_by_store() {
    let dir = tempfile::tempdir().unwrap();
    let global_path = dir.path().join("global.jsonl");
    let cwd = dir.path().join("project");
    let project_path = cwd.join(".kervan").join("memory.jsonl");
    std::fs::create_dir_all(project_path.parent().unwrap()).unwrap();
    write_file(&global_path, &[entry("aaaaaaaa", "global one")]);
    write_file(&project_path, &[entry("bbbbbbbb", "project one")]);

    let registry = MemoryStoreRegistry::with_default_path(
        Arc::new(MemoryStore::load_with_path(global_path.clone())),
        global_path.clone(),
    );
    let project_store = registry.store_for(&cwd);

    write_file(
        &global_path,
        &[
            entry("aaaaaaaa", "global one"),
            entry("cccccccc", "global two"),
        ],
    );
    write_file(&project_path, &[entry("dddddddd", "project two")]);

    let outcomes = registry.reload_all().await;
    assert_eq!(outcomes.len(), 2);
    assert!(reload_succeeded(&outcomes), "got {outcomes:?}");
    assert_eq!(registry.default_store().list().await.len(), 2);
    assert_eq!(project_store.list().await.len(), 1);
    assert_eq!(project_store.list().await[0].content, "project two");
    for outcome in &outcomes {
        assert!(!outcome.degraded);
        assert!(outcome.error.is_none());
        assert!(outcome.path.ends_with("jsonl"), "got {}", outcome.path);
    }

    // One failing store does not stop the others from reloading.
    std::fs::remove_file(&project_path).unwrap();
    unreadable_at(&project_path);
    let outcomes: Vec<StoreReloadOutcome> = registry.reload_all().await;
    assert!(!reload_succeeded(&outcomes));
    let project = outcomes
        .iter()
        .find(|o| o.path.ends_with("project/.kervan/memory.jsonl"))
        .expect("project outcome");
    assert!(project.error.as_deref().unwrap().contains("read failed"));
    assert_eq!(project.entries_loaded, 1);
    assert!(!project.degraded);
    let global = outcomes
        .iter()
        .find(|o| o.path.ends_with("global.jsonl"))
        .expect("global outcome");
    assert!(global.error.is_none());
    assert_eq!(global.entries_loaded, 2);
}
