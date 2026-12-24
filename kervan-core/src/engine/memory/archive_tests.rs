//! Tests for [`MemoryArchive`] — split out of `archive.rs` (`#[path]` module, the
//! same shape as `store_tests.rs`) so the archive module stays under its cap.

use super::*;

use crate::engine::memory::store::MemoryCategory;

fn create_test_memory(id: &str, importance: f64) -> MemoryEntry {
    MemoryEntry {
        id: id.to_string(),
        content: format!("test content for {}", id),
        category: MemoryCategory::Fact,
        created_at: chrono::Utc::now().to_rfc3339(),
        source: "test".to_string(),
        importance,
        recall_count: 0,
        last_recalled_at: None,
        archived: false,
        ..MemoryEntry::default()
    }
}

/// Fresh archive in a throwaway directory (the TempDir must stay bound
/// for the test's lifetime, hence the tuple).
async fn fresh_archive() -> (tempfile::TempDir, MemoryArchive) {
    let dir = tempfile::tempdir().unwrap();
    let archive = MemoryArchive::load_with_path(dir.path().join("archive.jsonl"));
    (dir, archive)
}

#[tokio::test]
async fn test_archive_single_memory() {
    let (_dir, archive) = fresh_archive().await;

    let memory = create_test_memory("test-archive-1", 0.05);
    let archived = archive
        .archive_memory(memory.clone())
        .await
        .expect("archive write");

    assert!(archived.archived);
    assert_eq!(archived.id, "test-archive-1");

    // Cleanup
    archive
        .delete_archived("test-archive-1")
        .await
        .expect("delete");
}

#[tokio::test]
async fn test_archive_multiple_memories() {
    let (_dir, archive) = fresh_archive().await;

    let memories = vec![
        create_test_memory("test-multi-1", 0.05),
        create_test_memory("test-multi-2", 0.03),
    ];

    let result = archive
        .archive_memories(memories)
        .await
        .expect("archive write");

    assert_eq!(result.archived_ids.len(), 2);
    assert!(result.archived_ids.contains(&"test-multi-1".to_string()));
    assert!(result.archived_ids.contains(&"test-multi-2".to_string()));
    assert_eq!(result.deleted_count, 0);

    // Verify they're in the archive
    let listed = archive.list_archived().await;
    assert!(listed.iter().any(|e| e.id == "test-multi-1"));
    assert!(listed.iter().any(|e| e.id == "test-multi-2"));
}

#[tokio::test]
async fn test_restore_memory() {
    let (_dir, archive) = fresh_archive().await;

    let memory = create_test_memory("test-restore", 0.05);
    archive.archive_memory(memory).await.expect("archive write");

    let restored = archive
        .restore_memory("test-restore")
        .await
        .expect("restore");

    assert!(restored.is_some());
    let restored = restored.unwrap();
    assert_eq!(restored.id, "test-restore");
    assert!(!restored.archived); // Should be unmarked

    // Should no longer be in archive
    let listed = archive.list_archived().await;
    assert!(!listed.iter().any(|e| e.id == "test-restore"));
}

#[tokio::test]
async fn test_restore_nonexistent() {
    let (_dir, archive) = fresh_archive().await;

    let result = archive
        .restore_memory("nonexistent")
        .await
        .expect("restore");
    assert!(result.is_none());
}

#[tokio::test]
async fn test_get_archived() {
    let (_dir, archive) = fresh_archive().await;

    let memory = create_test_memory("test-get", 0.05);
    archive.archive_memory(memory).await.expect("archive write");

    let retrieved = archive.get_archived("test-get").await;
    assert!(retrieved.is_some());
    assert_eq!(retrieved.unwrap().id, "test-get");

    // Should still be in archive
    let listed = archive.list_archived().await;
    assert!(listed.iter().any(|e| e.id == "test-get"));
}

#[tokio::test]
async fn test_delete_archived() {
    let (_dir, archive) = fresh_archive().await;

    let memory = create_test_memory("test-delete", 0.05);
    archive.archive_memory(memory).await.expect("archive write");

    let deleted = archive
        .delete_archived("test-delete")
        .await
        .expect("delete");
    assert!(deleted);

    // Should no longer be in archive
    let listed = archive.list_archived().await;
    assert!(!listed.iter().any(|e| e.id == "test-delete"));
}

#[tokio::test]
async fn test_delete_nonexistent() {
    let (_dir, archive) = fresh_archive().await;

    let deleted = archive
        .delete_archived("nonexistent")
        .await
        .expect("delete");
    assert!(!deleted);
}

#[tokio::test]
async fn test_list_archived() {
    let (_dir, archive) = fresh_archive().await;

    assert!(archive.list_archived().await.is_empty());

    let memories = vec![
        create_test_memory("test-list-1", 0.05),
        create_test_memory("test-list-2", 0.03),
    ];
    archive
        .archive_memories(memories)
        .await
        .expect("archive write");

    let listed = archive.list_archived().await;
    assert_eq!(listed.len(), 2);
}

#[tokio::test]
async fn test_clear() {
    let (_dir, archive) = fresh_archive().await;

    let memories = vec![
        create_test_memory("test-clear-1", 0.05),
        create_test_memory("test-clear-2", 0.03),
    ];
    archive
        .archive_memories(memories)
        .await
        .expect("archive write");

    let count = archive.clear().await.expect("clear");
    assert_eq!(count, 2);
    assert!(archive.list_archived().await.is_empty());
}

#[tokio::test]
async fn test_count() {
    let (_dir, archive) = fresh_archive().await;

    assert_eq!(archive.count().await, 0);

    let memories = vec![
        create_test_memory("test-count-1", 0.05),
        create_test_memory("test-count-2", 0.03),
    ];
    archive
        .archive_memories(memories)
        .await
        .expect("archive write");

    assert_eq!(archive.count().await, 2);
}

#[tokio::test]
async fn test_search() {
    let (_dir, archive) = fresh_archive().await;

    let mut memory1 = create_test_memory("test-search-1", 0.05);
    memory1.content = "Important fact about Rust programming".to_string();

    let mut memory2 = create_test_memory("test-search-2", 0.03);
    memory2.content = "User prefers dark mode".to_string();

    archive
        .archive_memories(vec![memory1, memory2])
        .await
        .expect("archive write");

    // Search for "rust"
    let results = archive.search("rust").await;
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].id, "test-search-1");

    // Search for "prefers"
    let results = archive.search("prefers").await;
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].id, "test-search-2");

    // Search for "test" (should match neither)
    let results = archive.search("nonexistent_keyword").await;
    assert!(results.is_empty());
}

#[tokio::test]
async fn test_cleanup() {
    // Create archive with low max_entries for testing
    let (_dir, archive) = fresh_archive().await;

    // Manually set low limit
    {
        let mut entries = archive.entries.lock().await;
        // Add more entries than max
        for i in 0..5 {
            entries.push(create_test_memory(&format!("test-cleanup-{}", i), 0.05));
        }
    }

    // Trigger cleanup with manual file write
    let count = archive.cleanup().await.expect("cleanup");
    // Should not trigger cleanup since we didn't set max_entries
    assert_eq!(count, 0);
}

#[tokio::test]
async fn test_needs_cleanup() {
    let (_dir, archive) = fresh_archive().await;

    assert!(!archive.needs_cleanup().await);

    // Add many entries
    let memories: Vec<MemoryEntry> = (0..1001)
        .map(|i| create_test_memory(&format!("test-needs-{}", i), 0.05))
        .collect();
    archive
        .archive_memories(memories)
        .await
        .expect("archive write");

    // Note: archive_memories performs cleanup, so this depends on max_entries
}

// --- #1189 regressions -----------------------------------------------------

/// A directory at the archive path makes the final `rename` of a unique temp
/// fail deterministically on both Unix and Windows, with a clean load first.
fn block_archive_path(path: &std::path::Path) {
    if path.exists() {
        std::fs::remove_file(path).expect("replace archive file with a dir");
    }
    std::fs::create_dir_all(path).expect("dir at archive path");
}

fn assert_no_temp_leftovers(dir: &std::path::Path) {
    let leftovers: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|name| name.contains("tmp"))
        .collect();
    assert!(
        leftovers.is_empty(),
        "failed writes must clean up temps: {leftovers:?}"
    );
}

#[tokio::test]
async fn read_error_degrades_archive_and_refuses_rewrite() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("archive.jsonl");
    std::fs::create_dir_all(&path).unwrap(); // EISDIR on read

    let archive = MemoryArchive::load_with_path(path.clone());
    let reason = archive
        .degraded_reason()
        .expect("a read error must degrade the archive, not look empty");
    assert!(reason.contains("read failed"), "got {reason:?}");
    assert!(archive.list_archived().await.is_empty());

    let err = archive
        .archive_memory(create_test_memory("read-error", 0.5))
        .await
        .expect_err("a degraded archive must refuse the write");
    assert!(
        err.to_string().contains("degraded"),
        "the refusal must name the degradation, got {err:?}"
    );
    assert!(archive.list_archived().await.is_empty());
}

#[tokio::test]
async fn malformed_archive_line_degrades_and_blocks_rewrite() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("archive.jsonl");
    let valid = serde_json::to_string(&create_test_memory("valid-line", 0.5)).unwrap();
    std::fs::write(&path, format!("{valid}\nnot-json\n")).unwrap();

    let archive = MemoryArchive::load_with_path(path.clone());
    let reason = archive
        .degraded_reason()
        .expect("a malformed line must degrade the archive instead of being dropped");
    assert!(
        reason.contains("line 2"),
        "the bad line must be named: {reason:?}"
    );
    assert!(
        archive.list_archived().await.is_empty(),
        "a partial read must never be published as the archive"
    );
    assert!(archive
        .try_archive_memories(vec![create_test_memory("new-line", 0.5)])
        .await
        .is_err());
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        format!("{valid}\nnot-json\n"),
        "no rewrite may publish over the malformed file"
    );
}

#[tokio::test]
async fn concurrent_archive_writes_use_unique_temp_paths() {
    let paths: Vec<_> = (0..256)
        .map(|_| crate::engine::memory::store::temp_path_for(std::path::Path::new("archive.jsonl")))
        .collect();
    let unique: std::collections::HashSet<_> = paths.iter().collect();
    assert_eq!(unique.len(), paths.len(), "temp paths must never collide");

    let (dir, archive) = fresh_archive().await;
    let (first, second) = tokio::join!(
        archive.archive_memory(create_test_memory("concurrent-1", 0.5)),
        archive.archive_memory(create_test_memory("concurrent-2", 0.5)),
    );
    first.expect("first concurrent write");
    second.expect("second concurrent write");

    let file = dir.path().join("archive.jsonl");
    assert_eq!(
        std::fs::read_to_string(&file).unwrap().lines().count(),
        2,
        "both writes must land in the archive"
    );
    assert_no_temp_leftovers(dir.path());
}

#[tokio::test]
async fn archive_write_failure_rolls_back_single_archive() {
    let (dir, archive) = fresh_archive().await;
    block_archive_path(&dir.path().join("archive.jsonl"));

    let err = archive
        .archive_memory(create_test_memory("rollback-archive", 0.5))
        .await
        .expect_err("a failed write must fail loudly");
    assert!(
        !err.to_string().is_empty(),
        "the write error must be surfaced"
    );
    assert!(
        archive.list_archived().await.is_empty(),
        "a failed append must not leave a ghost entry"
    );
    assert_no_temp_leftovers(dir.path());
}

#[tokio::test]
async fn restore_write_failure_rolls_back_archive_removal() {
    let (dir, archive) = fresh_archive().await;
    let file = dir.path().join("archive.jsonl");
    archive
        .archive_memory(create_test_memory("rollback-restore", 0.5))
        .await
        .expect("archive write");
    block_archive_path(&file);

    let err = archive
        .restore_memory("rollback-restore")
        .await
        .expect_err("a failed restore rewrite must fail loudly");
    assert!(
        !err.to_string().is_empty(),
        "the write error must be surfaced"
    );
    let listed = archive.list_archived().await;
    assert_eq!(listed.len(), 1, "the entry must be back in the archive");
    assert!(listed[0].archived, "and still marked archived");
    assert_no_temp_leftovers(dir.path());
}

#[tokio::test]
async fn delete_write_failure_rolls_back_archive_removal() {
    let (dir, archive) = fresh_archive().await;
    let file = dir.path().join("archive.jsonl");
    archive
        .archive_memory(create_test_memory("rollback-delete", 0.5))
        .await
        .expect("archive write");
    block_archive_path(&file);

    let err = archive
        .delete_archived("rollback-delete")
        .await
        .expect_err("a failed delete rewrite must fail loudly");
    assert!(
        !err.to_string().is_empty(),
        "the write error must be surfaced"
    );
    assert_eq!(
        archive.list_archived().await.len(),
        1,
        "the entry must be back in the archive"
    );
    assert_no_temp_leftovers(dir.path());
}

#[tokio::test]
async fn no_root_archive_refuses_all_writes() {
    let archive = MemoryArchive::no_root();
    assert!(archive.degraded_reason().is_some());
    assert!(archive
        .archive_memory(create_test_memory("no-root", 0.5))
        .await
        .is_err());
    assert!(archive
        .try_archive_memories(vec![create_test_memory("no-root-batch", 0.5)])
        .await
        .is_err());
    assert!(archive.clear().await.is_err());
}
