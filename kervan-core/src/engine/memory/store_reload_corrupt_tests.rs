//! Hermetic tempdir tests for strict reload parsing of corrupt `memory.jsonl` (#1368).

use crate::engine::memory::store::{MemoryCategory, MemoryEntry, MemoryStore};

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

fn write_file(path: &std::path::Path, entries: &[MemoryEntry]) {
    let body = entries
        .iter()
        .map(|e| serde_json::to_string(e).expect("serialize entry"))
        .collect::<Vec<_>>()
        .join("\n");
    std::fs::write(path, format!("{body}\n")).expect("write memory file");
}

#[tokio::test]
async fn corrupt_memory_jsonl_reports_error_and_keeps_entries() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("memory.jsonl");
    let a = entry("aaaaaaaa", "operator fact");
    write_file(&path, std::slice::from_ref(&a));
    let store = MemoryStore::load_with_path(path.clone());

    // A malformed line in memory.jsonl itself (not just the recovery journal)
    // must fail the reload instead of silently truncating the operator's data.
    let valid = std::fs::read_to_string(&path).unwrap();
    std::fs::write(&path, format!("{valid}{{not json\n")).unwrap();
    let err = store
        .reload_from_disk()
        .await
        .expect_err("corrupt memory.jsonl must fail the reload");
    assert!(
        err.contains("corrupted memory entry at line 2"),
        "got {err:?}"
    );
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
    write_file(&path, std::slice::from_ref(&a));
    assert_eq!(store.reload_from_disk().await.unwrap(), 1);
    let outcome = store
        .add(
            "next write".to_string(),
            MemoryCategory::Fact,
            "user".to_string(),
        )
        .await
        .expect("next write must succeed after repair");
    assert_eq!(outcome.entry.content, "next write");
    assert_eq!(store.list().await.len(), 2);
    assert!(std::fs::read_to_string(&path)
        .unwrap()
        .contains("next write"));
}

#[tokio::test]
async fn degraded_store_stays_degraded_on_corrupt_memory_jsonl() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("memory.jsonl");
    std::fs::create_dir_all(&path).unwrap();
    let store = MemoryStore::load_with_path(path.clone());
    let reason = store.degraded_reason().await.unwrap();

    std::fs::remove_dir(&path).unwrap();
    std::fs::write(&path, "{not json\n").unwrap();
    let err = store
        .reload_from_disk()
        .await
        .expect_err("corrupt file must fail the reload");
    assert!(
        err.contains("corrupted memory entry at line 1"),
        "got {err:?}"
    );
    assert_eq!(store.degraded_reason().await, Some(reason));
    assert!(store.list().await.is_empty());

    write_file(&path, &[entry("aaaaaaaa", "recovered fact")]);
    assert_eq!(store.reload_from_disk().await.unwrap(), 1);
    assert!(store.degraded_reason().await.is_none());
}
