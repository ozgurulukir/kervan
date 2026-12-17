//! #1189 regressions: failed archive writes never mutate in-memory state,
//! malformed archive lines fail closed, and temp names cannot collide.

use super::*;
use crate::engine::memory::store::MemoryCategory;

fn entry(id: &str) -> MemoryEntry {
    MemoryEntry {
        id: id.to_string(),
        content: format!("archived {id}"),
        category: MemoryCategory::Fact,
        created_at: chrono::Utc::now().to_rfc3339(),
        source: "test".into(),
        importance: 0.2,
        recall_count: 0,
        last_recalled_at: None,
        archived: true,
    }
}

/// After load, turn the archive file into a directory so tmp+rename fails.
fn fail_archive_writes(path: &std::path::Path) {
    std::fs::remove_file(path).ok();
    std::fs::create_dir_all(path).unwrap();
}

#[tokio::test]
async fn failed_archive_write_leaves_entries_unchanged() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("memory_archive.jsonl");
    std::fs::write(
        &path,
        serde_json::to_string(&entry("aaaa1111")).unwrap() + "\n",
    )
    .unwrap();
    let archive = MemoryArchive::load_with_path(path.clone());
    assert_eq!(archive.count().await, 1);
    fail_archive_writes(&path);

    assert!(archive.archive_memory(entry("bbbb2222")).await.is_err());
    assert_eq!(
        archive
            .list_archived()
            .await
            .iter()
            .map(|e| e.id.as_str())
            .collect::<Vec<_>>(),
        vec!["aaaa1111"],
        "a failed append must not add a ghost archive entry"
    );
    assert!(archive.restore_memory("aaaa1111").await.is_err());
    assert!(archive.delete_archived("aaaa1111").await.is_err());
    assert_eq!(
        archive.count().await,
        1,
        "failed restore/delete must roll back"
    );
}

#[tokio::test]
async fn malformed_archive_line_is_not_silently_dropped() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("memory_archive.jsonl");
    let good = serde_json::to_string(&entry("aaaa1111")).unwrap();
    std::fs::write(&path, format!("{good}\n{{not json}}\n")).unwrap();
    let archive = MemoryArchive::load_with_path(path.clone());
    assert_eq!(
        archive.count().await,
        0,
        "the malformed file is not an empty archive"
    );
    assert!(archive.archive_memory(entry("bbbb2222")).await.is_err());
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        format!("{good}\n{{not json}}\n"),
        "a degraded archive must never republish its blank snapshot"
    );
}

#[test]
fn concurrent_rewrites_use_unique_temp_names() {
    let path = std::path::Path::new("/tmp/irrelevant/memory_archive.jsonl");
    let names: std::sync::Arc<_> = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    std::thread::scope(|scope| {
        for _ in 0..8 {
            let names = names.clone();
            scope.spawn(move || {
                for _ in 0..32 {
                    names
                        .lock()
                        .unwrap()
                        .push(super::super::jsonl::temp_path_for(path));
                }
            });
        }
    });
    let names = names.lock().unwrap();
    let unique: std::collections::HashSet<_> = names.iter().collect();
    assert_eq!(
        unique.len(),
        names.len(),
        "no two writers may share a temp path"
    );
    assert!(names
        .iter()
        .all(|p| p.to_string_lossy().contains("jsonl.tmp.")));
}
