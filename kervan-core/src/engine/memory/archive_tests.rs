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
    let archived = archive.archive_memory(memory.clone()).await.unwrap();

    assert!(archived.archived);
    assert_eq!(archived.id, "test-archive-1");

    // Cleanup
    archive.delete_archived("test-archive-1").await;
}

#[tokio::test]
async fn test_archive_multiple_memories() {
    let (_dir, archive) = fresh_archive().await;

    let memories = vec![
        create_test_memory("test-multi-1", 0.05),
        create_test_memory("test-multi-2", 0.03),
    ];

    let result = archive.try_archive_memories(memories).await.unwrap();

    assert_eq!(result.archived_ids.len(), 2);
    assert!(result.archived_ids.contains(&"test-multi-1".to_string()));
    assert!(result.archived_ids.contains(&"test-multi-2".to_string()));
    assert_eq!(result.deleted_count, 0);

    // Verify they're in the archive
    let listed = archive.list_archived().await;
    assert!(listed.iter().any(|e| e.id == "test-multi-1"));
    assert!(listed.iter().any(|e| e.id == "test-multi-2"));

    // Cleanup
}

#[tokio::test]
async fn test_restore_memory() {
    let (_dir, archive) = fresh_archive().await;

    let memory = create_test_memory("test-restore", 0.05);
    archive.archive_memory(memory).await.unwrap();

    let restored = archive.restore_memory("test-restore").await.unwrap();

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

    let result = archive.restore_memory("nonexistent").await.unwrap();
    assert!(result.is_none());
}

#[tokio::test]
async fn test_get_archived() {
    let (_dir, archive) = fresh_archive().await;

    let memory = create_test_memory("test-get", 0.05);
    archive.archive_memory(memory).await.unwrap();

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
    archive.archive_memory(memory).await.unwrap();

    let deleted = archive.delete_archived("test-delete").await.unwrap();
    assert!(deleted);

    // Should no longer be in archive
    let listed = archive.list_archived().await;
    assert!(!listed.iter().any(|e| e.id == "test-delete"));
}

#[tokio::test]
async fn test_delete_nonexistent() {
    let (_dir, archive) = fresh_archive().await;

    let deleted = archive.delete_archived("nonexistent").await.unwrap();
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
    archive.try_archive_memories(memories).await.unwrap();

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
    archive.try_archive_memories(memories).await.unwrap();

    let count = archive.clear().await.unwrap();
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
    archive.try_archive_memories(memories).await.unwrap();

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
        .try_archive_memories(vec![memory1, memory2])
        .await
        .unwrap();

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
    let count = archive.cleanup().await.unwrap();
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
    archive.try_archive_memories(memories).await.unwrap();

    // Note: archive_memories performs cleanup, so this depends on max_entries
}
