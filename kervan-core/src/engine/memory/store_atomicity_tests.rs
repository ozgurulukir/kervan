//! Two-file archive/active atomicity under double failure (#1245).
//!
//! Each test is falsifiable on the pre-journal code: (1) a retention
//! eviction persisted by the archive write was lost when the active rewrite
//! failed; (2) a failed restore whose compensating archive write also
//! failed lost the entry from both halves; (3) a failed archive-by-id left
//! the entry in both halves with only a log line. Failures are injected
//! deterministically: a directory at the active path fails its rewrite /
//! append, and `fail_writes_for_tests` fails exactly the compensating
//! archive write (skip the first, fail the second).

use super::tests::entry;
use super::*;

use crate::engine::memory::journal::journal_path_for;

fn block_path(path: &std::path::Path) {
    if path.exists() {
        std::fs::remove_file(path).expect("replace file with a directory");
    }
    std::fs::create_dir_all(path).expect("dir at blocked path");
}

fn journal_of(active_path: &std::path::Path) -> std::path::PathBuf {
    journal_path_for(active_path)
}

#[tokio::test]
async fn failed_active_rewrite_restores_evicted_archive_entries() {
    let dir = tempfile::tempdir().unwrap();
    let active_path = dir.path().join("memory.jsonl");
    let archive_path = dir.path().join("memory_archive.jsonl");
    let store = MemoryStore::load_with_path(active_path.clone());
    let archive = MemoryArchive::load_with_path(archive_path.clone());
    // Two archived entries at the retention limit; archiving one more
    // evicts the oldest inside the same archive write.
    archive
        .archive_memory(entry(
            "evict001",
            "oldest archived",
            MemoryCategory::Fact,
            0.05,
        ))
        .await
        .unwrap();
    archive
        .archive_memory(entry(
            "evict002",
            "newer archived",
            MemoryCategory::Fact,
            0.05,
        ))
        .await
        .unwrap();
    archive.set_max_entries(2);
    store
        .seed_for_tests(entry(
            "low00001",
            "fragile old fact",
            MemoryCategory::Fact,
            0.01,
        ))
        .await;
    block_path(&active_path);

    let config = DecayConfig {
        archive_threshold: 0.5,
        ..DecayConfig::default()
    };
    let result = store.archive_low_importance(&archive, &config).await;

    assert!(
        result.archived_ids.is_empty(),
        "the move must report failure"
    );
    let archived_ids: Vec<String> = archive
        .list_archived()
        .await
        .into_iter()
        .map(|e| e.id)
        .collect();
    assert_eq!(
        archived_ids,
        vec!["evict001".to_string(), "evict002".to_string()],
        "the evicted entry must be restored and the new one must not remain"
    );
    assert_eq!(
        store.list().await.len(),
        1,
        "the active entry must be restored in memory"
    );
    // The rollback's own active rewrite also hits the blocked path, so the
    // journal is retained for the next load instead of being cleared.
    assert!(
        journal_of(&active_path).exists(),
        "the blocked active rewrite keeps the journal for recovery"
    );

    std::fs::remove_dir(&active_path).unwrap();
    let store2 = MemoryStore::load_with_path(active_path.clone());
    let archive2 = MemoryArchive::load_with_path(archive_path.clone());
    let recovered_ids: Vec<String> = archive2
        .list_archived()
        .await
        .into_iter()
        .map(|e| e.id)
        .collect();
    assert_eq!(
        recovered_ids,
        vec!["evict001".to_string(), "evict002".to_string()],
        "recovery must keep the evicted entry and drop the new one"
    );
    assert_eq!(store2.list().await.len(), 1, "the active entry is back");
    assert!(
        !journal_of(&active_path).exists(),
        "recovery clears the journal"
    );
}

#[tokio::test]
async fn restore_double_failure_recovers_from_journal_on_reload() {
    let dir = tempfile::tempdir().unwrap();
    let active_path = dir.path().join("memory.jsonl");
    let archive_path = dir.path().join("memory_archive.jsonl");
    let store = MemoryStore::load_with_path(active_path.clone());
    let archive = MemoryArchive::load_with_path(archive_path.clone());
    store
        .seed_for_tests(entry("keeper01", "keeper fact", MemoryCategory::Fact, 0.9))
        .await;
    archive
        .archive_memory(entry(
            "restore001",
            "restore me",
            MemoryCategory::Fact,
            0.05,
        ))
        .await
        .unwrap();
    // Archive write #1 (the removal) succeeds; write #2 (the undo) fails.
    archive.fail_writes_for_tests(1, 1);
    block_path(&active_path);

    let err = store
        .restore_from_archive("restore001", &archive)
        .await
        .expect_err("a double failure must fail loudly");
    assert!(matches!(err, MemoryError::Io(_)), "got {err:?}");
    assert!(
        err.to_string().contains("memory_two_file.journal"),
        "the error must name the retained journal, got {err:?}"
    );
    assert!(
        store.list().await.iter().all(|e| e.id != "restore001"),
        "the entry must not be active"
    );
    let journal_path = journal_of(&active_path);
    assert!(journal_path.exists(), "the journal must be retained");
    assert!(
        std::fs::read_to_string(&journal_path)
            .unwrap()
            .contains("restore001"),
        "the journal must carry the entry's pre-image"
    );
    assert!(
        !std::fs::read_to_string(&archive_path)
            .unwrap()
            .contains("restore001"),
        "on disk the removal landed — the divergence the journal repairs"
    );

    std::fs::remove_dir(&active_path).unwrap();
    let store2 = MemoryStore::load_with_path(active_path.clone());
    let archive2 = MemoryArchive::load_with_path(archive_path.clone());
    let restored = archive2.list_archived().await;
    assert_eq!(restored.len(), 1, "recovery must put the entry back");
    assert!(restored[0].archived);
    assert_eq!(
        store2
            .list()
            .await
            .iter()
            .map(|e| e.id.as_str())
            .collect::<Vec<_>>(),
        vec!["keeper01"],
        "the active file must be the pre-restore state"
    );
    assert!(!journal_path.exists(), "recovery clears the journal");
}

#[tokio::test]
async fn archive_by_id_double_failure_recovers_from_journal_on_reload() {
    let dir = tempfile::tempdir().unwrap();
    let active_path = dir.path().join("memory.jsonl");
    let archive_path = dir.path().join("memory_archive.jsonl");
    let store = MemoryStore::load_with_path(active_path.clone());
    let archive = MemoryArchive::load_with_path(archive_path.clone());
    store
        .seed_for_tests(entry("archive001", "archive me", MemoryCategory::Fact, 0.5))
        .await;
    // Archive write #1 (the move) succeeds; write #2 (the undo) fails.
    archive.fail_writes_for_tests(1, 1);
    block_path(&active_path);

    let err = store
        .archive_by_id("archive001", &archive)
        .await
        .expect_err("a double failure must fail loudly");
    assert!(matches!(err, MemoryError::Io(_)), "got {err:?}");
    assert!(
        err.to_string().contains("memory_two_file.journal"),
        "the error must name the retained journal, got {err:?}"
    );
    assert_eq!(store.list().await.len(), 1, "the entry stays active");
    assert!(
        journal_of(&active_path).exists(),
        "the journal must be retained for reconciliation"
    );

    std::fs::remove_dir(&active_path).unwrap();
    let store2 = MemoryStore::load_with_path(active_path.clone());
    let archive2 = MemoryArchive::load_with_path(archive_path.clone());
    assert_eq!(store2.list().await.len(), 1, "the entry is active again");
    assert!(
        archive2.list_archived().await.is_empty(),
        "and not duplicated in the archive"
    );
    assert!(!journal_of(&active_path).exists());
}

#[tokio::test]
async fn unwritable_journal_aborts_move_before_anything_moves() {
    let dir = tempfile::tempdir().unwrap();
    let active_path = dir.path().join("memory.jsonl");
    let archive_path = dir.path().join("memory_archive.jsonl");
    let store = MemoryStore::load_with_path(active_path.clone());
    let archive = MemoryArchive::load_with_path(archive_path.clone());
    store
        .seed_for_tests(entry(
            "journal001",
            "never moves",
            MemoryCategory::Fact,
            0.5,
        ))
        .await;
    // A directory at the journal path makes the journal rename fail.
    std::fs::create_dir_all(journal_of(&active_path)).unwrap();

    let err = store
        .archive_by_id("journal001", &archive)
        .await
        .expect_err("an unwritable journal must abort the move");
    assert!(matches!(err, MemoryError::Io(_)), "got {err:?}");
    assert_eq!(store.list().await.len(), 1, "the entry stays active");
    assert!(archive.list_archived().await.is_empty());
    assert!(!active_path.exists(), "the active file was never touched");
    assert!(!archive_path.exists(), "the archive file was never touched");
}
