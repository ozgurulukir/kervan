//! Regression tests for #667 (memory durability), #668 (persistence), and #669 (automation).

use kervan_core::engine::evolution::EvolutionEngine;
use kervan_core::engine::memory::{DecayConfig, MemoryArchive, MemoryCategory, MemoryStore};
use tempfile::tempdir;

#[tokio::test]
async fn memory_archive_failure_preserves_active_store() {
    let dir = tempdir().unwrap();
    let active_path = dir.path().join("memory.jsonl");
    let archive_path = dir.path().join("memory_archive.jsonl");
    // The archive file path becomes a directory after load: atomic tmp+rename
    // now fails on rename, so the old fixed-.tmp collision seam is gone (#1189).

    let store = MemoryStore::load_with_path(active_path.clone());
    let added = store
        .add_with_importance(
            "important fact".into(),
            MemoryCategory::Fact,
            "test".into(),
            0.01,
        )
        .await
        .unwrap();
    let id = added.entry.id.clone();

    let archive = MemoryArchive::load_with_path(archive_path.clone());
    std::fs::remove_file(&archive_path).ok();
    std::fs::create_dir_all(&archive_path).unwrap();
    let decay_cfg = DecayConfig {
        archive_threshold: 0.99,
        ..DecayConfig::default()
    };
    let res = store.archive_low_importance(&archive, &decay_cfg).await;
    assert!(res.archived_ids.is_empty());

    // Reloading active store must still contain the entry.
    let reloaded = MemoryStore::load_with_path(active_path);
    assert!(reloaded.list().await.iter().any(|e| e.id == id));
}

#[cfg(unix)]
#[test]
fn memory_store_unreadable_file_returns_error() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempdir().unwrap();
    let path = dir.path().join("memory.jsonl");
    std::fs::write(&path, "").unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o000)).unwrap();

    let res = MemoryStore::try_load_with_path(path.clone());
    // Restore permissions so tempdir cleanup succeeds.
    let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
    assert!(
        res.is_err(),
        "unreadable memory file must return Err, not empty store"
    );
}

#[tokio::test]
async fn evolution_retire_skill_rejects_path_traversal_and_absolute_names() {
    let dir = tempdir().unwrap();
    let evo = EvolutionEngine::with_base_dir(dir.path().join("evo"));
    assert!(evo.retire_skill("../escape", "bad").await.is_err());
    assert!(evo.retire_skill("/etc/passwd", "bad").await.is_err());
}

#[test]
fn gitignore_covers_project_memory_jsonl() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap();
    let status = std::process::Command::new("git")
        .args(["check-ignore", "-q", ".kervan/memory.jsonl"])
        .current_dir(root)
        .status()
        .unwrap();
    assert!(status.success(), ".kervan/memory.jsonl must be gitignored");
}
