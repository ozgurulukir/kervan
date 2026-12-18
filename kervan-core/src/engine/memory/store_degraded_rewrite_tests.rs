//! One test per guarded rewrite path: a degraded store must leave the file on
//! disk byte-identical (#667 review, B2). Each test is falsifiable by deleting
//! the `refuse_degraded_rewrite` call in the path it names.
//!
//! The read failure is injected with the EISDIR seam — a DIRECTORY at the
//! `memory.jsonl` path — not `chmod 000`, which is not deterministic.

use super::super::incidents::{EpisodicIncident, IncidentSeverity};
use super::tests::entry;
use super::*;

/// A degraded store over a tempdir whose `memory.jsonl` now holds `seeded`.
///
/// The load sees a directory at the path (EISDIR), the directory is then replaced
/// by a regular file carrying the operator's bytes. So the in-memory snapshot is
/// a failed read's emptiness while the file on disk is real data — the exact
/// shape that must never be rewritten.
async fn degraded_over(
    seeded: &str,
) -> (tempfile::TempDir, MemoryStore, std::path::PathBuf, String) {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("memory.jsonl");
    std::fs::create_dir_all(&path).expect("dir at memory path");
    let store = MemoryStore::load_with_path(path.clone());
    assert!(
        store.degraded_reason().await.is_some(),
        "the injected read failure must degrade the store"
    );
    std::fs::remove_dir(&path).unwrap();
    std::fs::write(&path, seeded).unwrap();
    (dir, store, path, seeded.to_string())
}

fn line_of(e: &MemoryEntry) -> String {
    serde_json::to_string(e).unwrap() + "\n"
}

fn assert_bytes_unchanged(path: &std::path::Path, before: &str) {
    assert_eq!(
        std::fs::read_to_string(path).unwrap(),
        before,
        "a refused rewrite must leave the operator's file byte-identical"
    );
}

#[tokio::test]
async fn degraded_store_refuses_decision_upsert_rewrite() {
    let mut live = entry(
        "aaaa0001",
        "old decision text",
        MemoryCategory::Decision,
        0.9,
    );
    live.source = "catalog:artifact:1".to_string();
    let (_dir, store, path, before) = degraded_over(&line_of(&live)).await;
    store.seed_for_tests(live).await; // the entry the update branch would rewrite

    let err = store
        .upsert_deliverable_decision("catalog:artifact:1", "new decision text".into(), 0.9)
        .await
        .expect_err("a degraded store must refuse the decision upsert");
    assert!(matches!(err, MemoryError::Degraded { .. }), "got {err:?}");
    assert_eq!(
        store.list().await[0].content,
        "old decision text",
        "a refused upsert must not update the blind snapshot either"
    );
    assert_bytes_unchanged(&path, &before);
}

#[tokio::test]
async fn degraded_store_refuses_incident_upsert_rewrite() {
    let incident = EpisodicIncident {
        id: "inc-1".to_string(),
        title: "catalog build broke".to_string(),
        severity: IncidentSeverity::Error,
        trigger_urn: "urn:kervan:catalog:abc".to_string(),
        affected_urn: None,
        causal_path: None,
        symptom: "compile failed".to_string(),
        mitigation: None,
        timestamp: "2026-01-01T00:00:00+00:00".to_string(),
        raw_details: None,
    };
    let mut live = entry(
        "bbbb0002",
        "stale incident text",
        MemoryCategory::Fact,
        0.85,
    );
    live.source = format!("incident:{}", incident.dedup_key());
    let (_dir, store, path, before) = degraded_over(&line_of(&live)).await;
    store.seed_for_tests(live).await;

    let err = store
        .upsert_incident(&incident)
        .await
        .expect_err("a degraded store must refuse the incident upsert");
    assert!(matches!(err, MemoryError::Degraded { .. }), "got {err:?}");
    assert_eq!(
        store.list().await[0].content,
        "stale incident text",
        "a refused incident upsert must not update the blind snapshot either"
    );
    assert_bytes_unchanged(&path, &before);
}

#[tokio::test]
async fn degraded_store_drops_recall_instead_of_rewriting() {
    let fact = entry("cccc0003", "recalled fact", MemoryCategory::Fact, 0.5);
    let (_dir, store, path, before) = degraded_over(&line_of(&fact)).await;
    store.seed_for_tests(fact).await;

    store
        .record_recall(&["cccc0003".to_string()], &DecayConfig::default())
        .await;

    let after = store.list().await;
    assert_eq!(
        after[0].recall_count, 0,
        "a degraded store drops the recall: the boost never reaches the entry"
    );
    assert_eq!(after[0].importance, 0.5, "no importance bump either");
    assert_bytes_unchanged(&path, &before);
}

#[tokio::test]
async fn degraded_store_refuses_low_importance_archive() {
    let old = entry("dddd0004", "fragile old fact", MemoryCategory::Fact, 0.01);
    let (dir, store, path, before) = degraded_over(&line_of(&old)).await;
    store.seed_for_tests(old).await;
    let archive = MemoryArchive::load_with_path(dir.path().join("memory_archive.jsonl"));
    let config = DecayConfig {
        archive_threshold: 0.5,
        ..DecayConfig::default()
    };

    let result = store.archive_low_importance(&archive, &config).await;

    assert!(
        result.archived_ids.is_empty() && result.deleted_count == 0,
        "a degraded store reports nothing archived"
    );
    assert_eq!(
        store.list().await.len(),
        1,
        "the active entry must not be removed from the blind snapshot"
    );
    assert!(
        archive.list_archived().await.is_empty(),
        "nothing may be moved into the archive"
    );
    assert_bytes_unchanged(&path, &before);
}

#[tokio::test]
async fn degraded_store_refuses_archive_by_id_rewrite() {
    let target = entry("eeee0005", "manual target", MemoryCategory::Fact, 0.5);
    let (dir, store, path, before) = degraded_over(&line_of(&target)).await;
    store.seed_for_tests(target).await;
    let archive = MemoryArchive::load_with_path(dir.path().join("memory_archive.jsonl"));

    let err = store
        .archive_by_id("eeee0005", &archive)
        .await
        .expect_err("a degraded store reports the refusal, not a missing id");

    assert!(matches!(err, MemoryError::Degraded { .. }), "got {err:?}");
    assert_eq!(store.list().await.len(), 1, "the entry must stay active");
    assert!(archive.list_archived().await.is_empty());
    assert_bytes_unchanged(&path, &before);
}

/// The B1 contract: a degraded refusal and an absent id are two different
/// answers, not one `None`.
#[tokio::test]
async fn archive_by_id_distinguishes_degraded_from_absent() {
    let target = entry("eeee0005", "still on disk", MemoryCategory::Fact, 0.5);
    let seeded = line_of(&target);
    let (dir, store, path, _before) = degraded_over(&seeded).await;
    let archive = MemoryArchive::load_with_path(dir.path().join("memory_archive.jsonl"));

    let err = store
        .archive_by_id("eeee0005", &archive)
        .await
        .expect_err("degraded is not absent");
    let msg = err.to_string();
    assert!(matches!(err, MemoryError::Degraded { .. }), "got {err:?}");
    assert!(
        msg.contains("degraded") && msg.contains("memory.jsonl"),
        "the refusal must name the degraded store, got {msg:?}"
    );

    let clean = MemoryStore::load_with_path(path.clone());
    assert!(clean.degraded_reason().await.is_none());
    assert!(
        clean
            .archive_by_id("ffff9999", &archive)
            .await
            .expect("an absent id is not an error")
            .is_none(),
        "an absent id keeps the not-found outcome"
    );
    assert_bytes_unchanged(&path, &seeded);
}

/// The deliberately allowed path: an append never republishes what it cannot see.
#[tokio::test]
async fn degraded_store_allows_plain_append() {
    let seeded = line_of(&entry(
        "1111aaaa",
        "operator fact",
        MemoryCategory::Fact,
        0.5,
    ));
    let (_dir, store, path, before) = degraded_over(&seeded).await;

    let outcome = store
        .add_with_importance(
            "appended while degraded".to_string(),
            MemoryCategory::Preference,
            "user".to_string(),
            0.7,
        )
        .await
        .expect("an append is allowed on a degraded store");

    assert!(outcome.created);
    let after = std::fs::read_to_string(&path).unwrap();
    assert!(
        after.starts_with(&before),
        "the append must keep every previous line verbatim"
    );
    assert_eq!(
        after.lines().count(),
        before.lines().count() + 1,
        "an append gains exactly one line"
    );
    let last: MemoryEntry = serde_json::from_str(after.lines().last().unwrap()).unwrap();
    assert_eq!(last.content, "appended while degraded");
}

// --- #1189 write-failure rollback regressions ------------------------------
//
// Load clean first, then put a directory at the target path: the unique-temp
// rename (or a blind append) fails deterministically on Unix and Windows.

fn block_path(path: &std::path::Path) {
    if path.exists() {
        std::fs::remove_file(path).expect("replace file with a directory");
    }
    std::fs::create_dir_all(path).expect("dir at blocked path");
}

fn sample_incident() -> EpisodicIncident {
    EpisodicIncident {
        id: "inc-write-failure".to_string(),
        title: "build broke".to_string(),
        severity: IncidentSeverity::Error,
        trigger_urn: "urn:kervan:catalog:write-failure".to_string(),
        affected_urn: None,
        causal_path: None,
        symptom: "compile failed on write failure test".to_string(),
        mitigation: None,
        timestamp: "2026-01-01T00:00:00+00:00".to_string(),
        raw_details: None,
    }
}

#[tokio::test]
async fn failed_incident_upsert_update_rolls_back() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("memory.jsonl");
    let store = MemoryStore::load_with_path(path.clone());
    let incident = sample_incident();
    let mut existing = entry(
        "bbbb0002",
        "stale incident text",
        MemoryCategory::Fact,
        0.85,
    );
    existing.source = format!("incident:{}", incident.dedup_key());
    store.seed_for_tests(existing).await;
    block_path(&path);

    let err = store
        .upsert_incident(&incident)
        .await
        .expect_err("a failed rewrite must fail loudly");
    assert!(matches!(err, MemoryError::Io(_)), "got {err:?}");
    let after = store.list().await;
    assert_eq!(after.len(), 1, "no ghost entry may be added");
    assert_eq!(after[0].content, "stale incident text");
    assert_eq!(after[0].importance, 0.85);
}

#[tokio::test]
async fn failed_incident_upsert_insert_leaves_no_ghost() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("memory.jsonl");
    let store = MemoryStore::load_with_path(path.clone());
    block_path(&path);

    let err = store
        .upsert_incident(&sample_incident())
        .await
        .expect_err("a failed append must fail loudly");
    assert!(matches!(err, MemoryError::Io(_)), "got {err:?}");
    assert!(store.list().await.is_empty(), "no ghost entry may remain");
}

#[tokio::test]
async fn archive_by_id_archive_failure_keeps_entry_active() {
    let dir = tempfile::tempdir().unwrap();
    let archive_path = dir.path().join("memory_archive.jsonl");
    let archive = MemoryArchive::load_with_path(archive_path.clone());
    block_path(&archive_path);
    let store = MemoryStore::load_with_path(dir.path().join("memory.jsonl"));
    store
        .seed_for_tests(entry("abcd1234", "still active", MemoryCategory::Fact, 0.5))
        .await;

    let err = store
        .archive_by_id("abcd1234", &archive)
        .await
        .expect_err("a failed archive write must fail loudly");
    assert!(matches!(err, MemoryError::Io(_)), "got {err:?}");
    let active = store.list().await;
    assert_eq!(active.len(), 1, "the entry must stay active");
    assert_eq!(active[0].content, "still active");
    assert!(archive.list_archived().await.is_empty());
}

#[tokio::test]
async fn archive_by_id_active_failure_rolls_back_both_halves() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("memory.jsonl");
    let store = MemoryStore::load_with_path(path.clone());
    let archive = MemoryArchive::load_with_path(dir.path().join("memory_archive.jsonl"));
    store
        .seed_for_tests(entry("efgh5678", "still active", MemoryCategory::Fact, 0.5))
        .await;
    block_path(&path);

    let err = store
        .archive_by_id("efgh5678", &archive)
        .await
        .expect_err("a failed active rewrite must fail loudly");
    assert!(matches!(err, MemoryError::Io(_)), "got {err:?}");
    let active = store.list().await;
    assert_eq!(active.len(), 1, "the active entry must be restored");
    assert_eq!(active[0].content, "still active");
    assert!(
        archive.list_archived().await.is_empty(),
        "the already-persisted archive entry must be undone"
    );
}

#[tokio::test]
async fn empty_archive_result_restores_in_memory_decay() {
    let dir = tempfile::tempdir().unwrap();
    let store = MemoryStore::load_with_path(dir.path().join("memory.jsonl"));
    let mut old = entry("ijkl9012", "old but kept", MemoryCategory::Fact, 1.0);
    old.created_at = "2020-01-01T00:00:00Z".to_string();
    store.seed_for_tests(old).await;
    let archive = MemoryArchive::load_with_path(dir.path().join("memory_archive.jsonl"));
    let config = DecayConfig {
        decay_rate: 0.5,
        archive_threshold: 0.0, // nothing can fall below this → empty to_archive
        ..DecayConfig::default()
    };

    let result = store.archive_low_importance(&archive, &config).await;

    assert!(
        result.archived_ids.is_empty(),
        "nothing should be archived (threshold 0)"
    );
    let after = store.list().await;
    assert_eq!(after.len(), 1);
    assert_eq!(
        after[0].importance, 1.0,
        "decay must not survive in memory when nothing was archived"
    );
    assert!(after[0].last_recalled_at.is_none());
}
