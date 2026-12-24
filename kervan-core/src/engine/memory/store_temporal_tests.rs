//! Bi-temporal validity read-side behavior (#1361), hermetic tempdir tests.

use super::tests::{entry, seed, temp_store};
use super::*;

const PAST: &str = "2020-01-01T00:00:00Z";

fn closed_and_successor() -> (MemoryEntry, MemoryEntry) {
    let mut closed = entry(
        "closed01",
        "deploy target is the old cluster",
        MemoryCategory::Fact,
        0.9,
    );
    closed.source = "deliverable:urn:kervan:artifact:proj:deploy.md:#1".to_string();
    closed.valid_until = Some(PAST.to_string());
    closed.superseded_by = Some("success1".to_string());
    let mut successor = entry(
        "success1",
        "deploy target is the new cluster",
        MemoryCategory::Fact,
        0.9,
    );
    successor.source = "deliverable:urn:kervan:artifact:proj:deploy.md:#1".to_string();
    successor.valid_from = "2020-06-01T00:00:00Z".to_string();
    successor.supersedes = Some("closed01".to_string());
    (closed, successor)
}

#[tokio::test]
async fn old_format_rows_load_with_derived_topics_and_no_rewrite() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("memory.jsonl");
    // Pre-#1361 rows: no temporal fields at all.
    let rows = [
        r#"{"id":"old00001","content":"decision one","category":"decision","created_at":"2024-01-01T00:00:00Z","source":"deliverable:urn:kervan:artifact:p:rfc.md:#2","importance":0.85,"recall_count":0,"last_recalled_at":null,"archived":false}"#,
        r#"{"id":"old00002","content":"incident case","category":"fact","created_at":"2024-01-02T00:00:00Z","source":"incident:trigger:affected:0123abcd","importance":0.85,"recall_count":0,"last_recalled_at":null,"archived":false}"#,
        r#"{"id":"old00003","content":"user fact","category":"fact","created_at":"2024-01-03T00:00:00Z","source":"auto","importance":0.5,"recall_count":0,"last_recalled_at":null,"archived":false}"#,
    ];
    let body = format!("{}\n", rows.join("\n"));
    std::fs::write(&path, &body).unwrap();

    let store = MemoryStore::load_with_path(path.clone());
    let list = store.list().await;
    assert_eq!(list.len(), 3);
    assert_eq!(
        list[0].topic_key.as_deref(),
        Some("deliverable:urn:kervan:artifact:p:rfc.md"),
        "sub-index stripped on load"
    );
    assert_eq!(
        list[1].topic_key.as_deref(),
        Some("incident:trigger:affected:0123abcd")
    );
    assert_eq!(list[2].topic_key, None, "unstructured sources stay None");
    for e in &list {
        assert_eq!(e.valid_from, "", "old rows default valid_from empty");
        assert!(e.valid_until.is_none());
        assert!(e.supersedes.is_none() && e.superseded_by.is_none());
    }
    // Derivation is in-memory only: the file is byte-identical after load.
    assert_eq!(std::fs::read_to_string(&path).unwrap(), body);
}

#[tokio::test]
async fn temporal_fields_round_trip_through_disk() {
    let (closed, successor) = closed_and_successor();
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("memory.jsonl");
    let body = format!(
        "{}\n{}\n",
        serde_json::to_string(&closed).unwrap(),
        serde_json::to_string(&successor).unwrap()
    );
    std::fs::write(&path, body).unwrap();

    let store = MemoryStore::load_with_path(path);
    let list = store.list().await;
    assert_eq!(list[0].valid_until.as_deref(), Some(PAST));
    assert_eq!(list[0].superseded_by.as_deref(), Some("success1"));
    assert_eq!(list[1].supersedes.as_deref(), Some("closed01"));
    assert_eq!(list[1].valid_from, "2020-06-01T00:00:00Z");
}

#[tokio::test]
async fn temporal_enabled_hides_closed_from_fragment_and_search() {
    let (closed, successor) = closed_and_successor();
    let (_dir, store) = temp_store("memory.jsonl");
    seed(&store, vec![closed, successor]).await;

    let enabled = DecayConfig {
        temporal_enabled: true,
        prompt_char_budget: 5000,
        ..DecayConfig::default()
    };
    let frag = store
        .build_prompt_fragment_with(&enabled)
        .await
        .expect("fragment");
    assert!(
        !frag.contains("old cluster"),
        "closed version hidden: {frag}"
    );
    assert!(frag.contains("new cluster"), "successor shown: {frag}");
    assert!(
        frag.contains("[1/1 memories"),
        "closed excluded from counts"
    );

    store.set_decay_config(enabled);
    let hits = store
        .search_scored("deploy target cluster", None, false, 10)
        .await;
    let contents: Vec<&str> = hits.iter().map(|(_, e)| e.content.as_str()).collect();
    assert_eq!(contents, vec!["deploy target is the new cluster"]);
}

#[tokio::test]
async fn temporal_disabled_output_matches_unfiltered_baseline() {
    let (closed, successor) = closed_and_successor();
    let (_dir, store) = temp_store("memory.jsonl");
    seed(&store, vec![closed, successor]).await;

    // Default config (temporal_enabled=false) shows both versions, exactly
    // as before #1361; an explicit false is byte-identical to the default.
    let baseline = store
        .build_prompt_fragment_with(&DecayConfig::default())
        .await
        .expect("fragment");
    let explicit = store
        .build_prompt_fragment_with(&DecayConfig {
            temporal_enabled: false,
            ..DecayConfig::default()
        })
        .await
        .expect("fragment");
    assert_eq!(baseline, explicit);
    assert!(baseline.contains("old cluster"));
    assert!(baseline.contains("new cluster"));

    let hits = store
        .search_scored("deploy target cluster", None, false, 10)
        .await;
    assert_eq!(hits.len(), 2, "disabled search keeps the closed version");
}

#[tokio::test]
async fn archive_and_restore_of_superseded_entry_stays_closed() {
    let (closed, successor) = closed_and_successor();
    let dir = tempfile::tempdir().expect("tempdir");
    let store = MemoryStore::load_with_path(dir.path().join("memory.jsonl"));
    let archive = MemoryArchive::load_with_path(dir.path().join("memory_archive.jsonl"));
    seed(&store, vec![closed, successor]).await;

    store
        .archive_by_id("closed01", &archive)
        .await
        .expect("archive")
        .expect("entry found");
    let archived = archive.list_archived().await;
    assert_eq!(archived.len(), 1);
    assert_eq!(
        archived[0].valid_until.as_deref(),
        Some(PAST),
        "archiving must not clear validity"
    );

    let restored = store
        .restore_from_archive("closed01", &archive)
        .await
        .expect("restore")
        .expect("entry found");
    assert!(!restored.archived);
    assert_eq!(
        restored.valid_until.as_deref(),
        Some(PAST),
        "restore must not resurrect a superseded entry as active"
    );
    assert_eq!(restored.superseded_by.as_deref(), Some("success1"));

    // And the restored-closed entry stays hidden when temporal is on.
    let frag = store
        .build_prompt_fragment_with(&DecayConfig {
            temporal_enabled: true,
            prompt_char_budget: 5000,
            ..DecayConfig::default()
        })
        .await
        .expect("fragment");
    assert!(!frag.contains("old cluster"));
    assert!(frag.contains("new cluster"));
}

#[tokio::test]
async fn add_populates_temporal_defaults_and_persists() {
    let (_dir, store) = temp_store("memory.jsonl");
    let outcome = store
        .add(
            "Use postgres on port 5433".to_string(),
            MemoryCategory::Fact,
            "deliverable:urn:kervan:artifact:p:db.md:#2".to_string(),
        )
        .await
        .expect("add");
    assert_eq!(
        outcome.entry.topic_key.as_deref(),
        Some("deliverable:urn:kervan:artifact:p:db.md")
    );
    assert_eq!(outcome.entry.valid_from, outcome.entry.created_at);
    assert!(outcome.entry.valid_until.is_none());

    let reloaded = MemoryStore::load_with_path(_dir.path().join("memory.jsonl"));
    let list = reloaded.list().await;
    assert_eq!(list[0].topic_key, outcome.entry.topic_key);
    assert_eq!(list[0].valid_from, outcome.entry.valid_from);
}
