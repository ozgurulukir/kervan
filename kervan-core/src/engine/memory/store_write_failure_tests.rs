//! #1189 regressions: incident upserts roll back on failed disk writes.

use super::super::incidents::{EpisodicIncident, IncidentSeverity};
use super::*;

fn incident(title: &str) -> EpisodicIncident {
    EpisodicIncident {
        id: "inc-1".into(),
        title: title.into(),
        severity: IncidentSeverity::Error,
        trigger_urn: "urn:kervan:artifact:test".into(),
        affected_urn: None,
        causal_path: None,
        symptom: "boom".into(),
        mitigation: None,
        timestamp: "2026-01-01T00:00:00Z".into(),
        raw_details: None,
    }
}

#[tokio::test]
async fn failed_incident_upsert_rolls_back_both_branches() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("memory.jsonl");
    let store = MemoryStore::load_with_path(path.clone());

    // Insert branch: make the target a directory before the first write.
    std::fs::remove_file(&path).ok();
    std::fs::create_dir_all(&path).unwrap();
    assert!(store.upsert_incident(&incident("first")).await.is_err());
    assert!(
        store.list().await.is_empty(),
        "no ghost entry after a failed append"
    );

    // Update branch: seed an entry, then fail the whole-file rewrite.
    std::fs::remove_dir(&path).unwrap();
    std::fs::write(&path, "").unwrap();
    let store = MemoryStore::load_with_path(path.clone());
    let stored = store.upsert_incident(&incident("first")).await.unwrap();
    assert!(stored.created);
    let original = store.list().await[0].clone();
    std::fs::remove_file(&path).unwrap();
    std::fs::create_dir_all(&path).unwrap();
    assert!(store.upsert_incident(&incident("second")).await.is_err());
    assert_eq!(
        store.list().await[0].content,
        original.content,
        "update must roll back"
    );
}
