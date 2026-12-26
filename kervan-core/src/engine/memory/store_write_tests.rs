//! Topic-keyed write dedup, supersede-on-change and the audit trail
//! (#1362): the noop / supersede / append / degraded matrix across
//! model writes (manual vs assist), structured deliverable and
//! incident upserts, and `memory_audit.jsonl`. Hermetic: tempdir
//! stores only, never the real `~/.kervan`.

use super::super::incidents::{EpisodicIncident, IncidentSeverity};
use super::super::write::{MemoryWritePolicy, WriteOutcomeKind};
use super::tests::temp_store;
use super::*;

fn config(temporal_enabled: bool, write_policy: MemoryWritePolicy) -> DecayConfig {
    DecayConfig {
        temporal_enabled,
        write_policy,
        ..DecayConfig::default()
    }
}

fn audit_lines(dir: &tempfile::TempDir) -> Vec<serde_json::Value> {
    let path = dir.path().join("memory_audit.jsonl");
    let body = std::fs::read_to_string(&path).expect("audit file exists");
    body.lines()
        .map(|l| serde_json::from_str(l).expect("audit line is JSON"))
        .collect()
}

fn sample_incident(symptom: &str) -> EpisodicIncident {
    EpisodicIncident {
        id: "inc-write-test".to_string(),
        title: "build broke".to_string(),
        severity: IncidentSeverity::Error,
        trigger_urn: "urn:kervan:catalog:write-test".to_string(),
        affected_urn: None,
        causal_path: None,
        symptom: symptom.to_string(),
        mitigation: None,
        timestamp: "2026-01-01T00:00:00+00:00".to_string(),
        raw_details: None,
    }
}

/// Same symptom (hence same dedup key/source) with a mitigation
/// appended — the rendered content changes under one incident topic.
fn sample_incident_with_mitigation() -> EpisodicIncident {
    let mut incident = sample_incident("compile failed on main");
    incident.mitigation = Some("pin the toolchain".to_string());
    incident
}

#[tokio::test]
async fn topic_identical_content_is_noop() {
    let (_dir, store) = temp_store("memory.jsonl");
    store.set_decay_config(config(true, MemoryWritePolicy::Assist));

    let first = store
        .add_with_topic(
            "db port is 5433".to_string(),
            MemoryCategory::Fact,
            "auto".to_string(),
            0.5,
            Some("user:db-port".to_string()),
        )
        .await
        .unwrap();
    assert!(first.created);
    assert_eq!(first.kind, WriteOutcomeKind::Created);
    assert_eq!(first.entry.topic_key.as_deref(), Some("user:db-port"));

    let second = store
        .add_with_topic(
            "db port is 5433".to_string(),
            MemoryCategory::Fact,
            "auto".to_string(),
            0.5,
            Some("user:db-port".to_string()),
        )
        .await
        .unwrap();
    assert!(!second.created);
    assert_eq!(second.kind, WriteOutcomeKind::Noop);
    assert_eq!(second.entry.id, first.entry.id);
    assert_eq!(store.list().await.len(), 1);
}

#[tokio::test]
async fn topic_assist_supersedes_previous_version() {
    let (dir, store) = temp_store("memory.jsonl");
    store.set_decay_config(config(true, MemoryWritePolicy::Assist));

    let first = store
        .add_with_topic(
            "db port is 5433".to_string(),
            MemoryCategory::Fact,
            "auto".to_string(),
            0.5,
            Some("user:db-port".to_string()),
        )
        .await
        .unwrap();
    let second = store
        .add_with_topic(
            "db port is 5434".to_string(),
            MemoryCategory::Fact,
            "auto".to_string(),
            0.6,
            Some("user:db-port".to_string()),
        )
        .await
        .unwrap();
    assert!(second.created);
    assert_eq!(second.kind, WriteOutcomeKind::Superseded);
    assert_eq!(
        second.entry.supersedes.as_deref(),
        Some(first.entry.id.as_str())
    );
    assert!(
        !second.entry.valid_from.is_empty(),
        "successor carries valid_from"
    );

    // Temporal reads show exactly the successor.
    let listed = store.list().await;
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].id, second.entry.id);
    let frag = store.build_prompt_fragment().await.expect("fragment");
    assert!(frag.contains("5434"), "successor in fragment:\n{frag}");
    assert!(!frag.contains("5433"), "closed version hidden:\n{frag}");
    let hits = store.search_scored("db port", None, false, 10).await;
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].1.id, second.entry.id);

    // The closed predecessor persists on disk with its chain links.
    let reloaded = MemoryStore::load_with_path(dir.path().join("memory.jsonl"));
    reloaded.set_decay_config(config(false, MemoryWritePolicy::Assist));
    let all = reloaded.list().await;
    assert_eq!(all.len(), 2, "history is kept, not overwritten");
    let old = all.iter().find(|e| e.id == first.entry.id).unwrap();
    assert!(old.valid_until.is_some(), "predecessor closed at supersede");
    assert_eq!(old.superseded_by.as_deref(), Some(second.entry.id.as_str()));
}

#[tokio::test]
async fn topic_manual_appends_without_closing() {
    let (_dir, store) = temp_store("memory.jsonl");
    store.set_decay_config(config(true, MemoryWritePolicy::Manual));

    let first = store
        .add_with_topic(
            "db port is 5433".to_string(),
            MemoryCategory::Fact,
            "auto".to_string(),
            0.5,
            Some("user:db-port".to_string()),
        )
        .await
        .unwrap();
    let second = store
        .add_with_topic(
            "db port is 5434".to_string(),
            MemoryCategory::Fact,
            "auto".to_string(),
            0.5,
            Some("user:db-port".to_string()),
        )
        .await
        .unwrap();
    assert!(second.created);
    assert_eq!(second.kind, WriteOutcomeKind::Created);
    assert_eq!(second.entry.supersedes, None);
    assert_eq!(
        second.entry.topic_key.as_deref(),
        Some("user:db-port"),
        "manual still stores the topic"
    );

    let listed = store.list().await;
    assert_eq!(listed.len(), 2, "manual appends alongside, both active");
    assert!(
        listed.iter().all(|e| e.valid_until.is_none()),
        "manual never closes the previous version"
    );
    assert!(listed.iter().any(|e| e.id == first.entry.id));
}

#[tokio::test]
async fn topic_assist_without_temporal_degrades_to_manual() {
    let (_dir, store) = temp_store("memory.jsonl");
    store.set_decay_config(config(false, MemoryWritePolicy::Assist));

    store
        .add_with_topic(
            "db port is 5433".to_string(),
            MemoryCategory::Fact,
            "auto".to_string(),
            0.5,
            Some("user:db-port".to_string()),
        )
        .await
        .unwrap();
    let second = store
        .add_with_topic(
            "db port is 5434".to_string(),
            MemoryCategory::Fact,
            "auto".to_string(),
            0.5,
            Some("user:db-port".to_string()),
        )
        .await
        .unwrap();
    assert_eq!(second.kind, WriteOutcomeKind::Created);
    let listed = store.list().await;
    assert_eq!(listed.len(), 2, "degraded assist appends like manual");
    assert!(listed.iter().all(|e| e.valid_until.is_none()));
}

#[tokio::test]
async fn no_topic_write_keeps_legacy_append_and_dedup() {
    let (_dir, store) = temp_store("memory.jsonl");
    store.set_decay_config(config(true, MemoryWritePolicy::Assist));

    let first = store
        .add_with_topic(
            "user runs NixOS".to_string(),
            MemoryCategory::Fact,
            "auto".to_string(),
            0.5,
            None,
        )
        .await
        .unwrap();
    assert!(first.created);
    assert_eq!(first.entry.topic_key, None);

    let dup = store
        .add_with_topic(
            "user runs NixOS".to_string(),
            MemoryCategory::Fact,
            "auto".to_string(),
            0.5,
            None,
        )
        .await
        .unwrap();
    assert!(!dup.created, "exact-content dedup still applies");
    assert_eq!(dup.entry.id, first.entry.id);

    let other = store
        .add_with_topic(
            "user runs Debian".to_string(),
            MemoryCategory::Fact,
            "auto".to_string(),
            0.5,
            None,
        )
        .await
        .unwrap();
    assert!(other.created, "different content appends without a topic");
    assert_eq!(store.list().await.len(), 2);
}

#[tokio::test]
async fn topic_write_refuses_on_degraded_store_but_topicless_append_works() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("memory.jsonl");
    // EISDIR seam: a directory at the memory path degrades the load.
    std::fs::create_dir_all(&path).unwrap();
    let store = MemoryStore::load_with_path(path.clone());
    assert!(store.degraded_reason().await.is_some());
    std::fs::remove_dir(&path).unwrap();
    let seeded = "{\"id\":\"seed0001\",\"content\":\"seeded fact\",\"category\":\"fact\",\"created_at\":\"2026-01-01T00:00:00+00:00\",\"source\":\"user\",\"importance\":0.5,\"recall_count\":0,\"last_recalled_at\":null,\"archived\":false}\n";
    std::fs::write(&path, seeded).unwrap();
    store.set_decay_config(config(true, MemoryWritePolicy::Assist));

    let err = store
        .add_with_topic(
            "db port is 5433".to_string(),
            MemoryCategory::Fact,
            "auto".to_string(),
            0.5,
            Some("user:db-port".to_string()),
        )
        .await
        .expect_err("a topic write must refuse while degraded");
    assert!(matches!(err, MemoryError::Degraded { .. }), "got {err:?}");
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        seeded,
        "the refused write leaves the operator's file untouched"
    );
    let audit = audit_lines(&dir);
    assert_eq!(audit.last().unwrap()["outcome"], "rejected");

    // The legacy exemption survives: a topicless blind append still
    // lands a line without republishing the unreadable snapshot.
    let appended = store
        .add_with_topic(
            "topicless while degraded".to_string(),
            MemoryCategory::Fact,
            "auto".to_string(),
            0.5,
            None,
        )
        .await
        .unwrap();
    assert!(appended.created);
    let body = std::fs::read_to_string(&path).unwrap();
    assert!(body.starts_with(seeded), "seeded line preserved");
    assert!(body.contains("topicless while degraded"));
}

#[tokio::test]
async fn deliverable_decision_supersedes_and_siblings_stay_distinct() {
    let (_dir, store) = temp_store("memory.jsonl");
    store.set_decay_config(config(true, MemoryWritePolicy::Manual));
    let source1 = "deliverable:artifact:local:proj-rfc.md:#1";
    let source2 = "deliverable:artifact:local:proj-rfc.md:#2";

    let first = store
        .upsert_deliverable_decision(source1, "Adopt SQLite log.".to_string(), 0.85)
        .await
        .unwrap();
    assert!(first.created);
    assert_eq!(
        first.entry.topic_key.as_deref(),
        Some(source1),
        "the decision's full source is its write topic"
    );

    // Unchanged re-processing is a no-op under either policy.
    let again = store
        .upsert_deliverable_decision(source1, "Adopt SQLite log.".to_string(), 0.85)
        .await
        .unwrap();
    assert!(!again.created);
    assert_eq!(again.kind, WriteOutcomeKind::Noop);
    assert_eq!(again.entry.id, first.entry.id);

    // The sibling decision must not supersede #1.
    let sibling = store
        .upsert_deliverable_decision(source2, "Use WAL mode.".to_string(), 0.85)
        .await
        .unwrap();
    assert!(sibling.created);
    assert_eq!(sibling.entry.supersedes, None);
    assert_eq!(store.list().await.len(), 2);

    // A changed #1 supersedes only #1's previous version.
    let changed = store
        .upsert_deliverable_decision(source1, "Adopt SQLite in WAL mode.".to_string(), 0.9)
        .await
        .unwrap();
    assert_eq!(changed.kind, WriteOutcomeKind::Superseded);
    assert_eq!(
        changed.entry.supersedes.as_deref(),
        Some(first.entry.id.as_str())
    );

    let listed = store.list().await;
    assert_eq!(listed.len(), 2, "exactly one active version per decision");
    let frag = store.build_prompt_fragment().await.expect("fragment");
    assert!(frag.contains("Adopt SQLite in WAL mode."));
    assert!(frag.contains("Use WAL mode."));
    assert!(
        !frag.contains("Adopt SQLite log."),
        "closed version hidden:\n{frag}"
    );
}

#[tokio::test]
async fn deliverable_decision_temporal_off_keeps_legacy_in_place() {
    let (_dir, store) = temp_store("memory.jsonl");
    // Opt out of the new defaults to exercise the legacy in-place path.
    store.set_decay_config(config(false, MemoryWritePolicy::Manual));
    let source = "deliverable:artifact:local:proj-rfc.md";

    let first = store
        .upsert_deliverable_decision(source, "Adopt SQLite log.".to_string(), 0.85)
        .await
        .unwrap();
    let changed = store
        .upsert_deliverable_decision(source, "Adopt SQLite in WAL mode.".to_string(), 0.9)
        .await
        .unwrap();
    assert!(!changed.created);
    assert_eq!(changed.kind, WriteOutcomeKind::Updated);
    assert_eq!(
        changed.entry.id, first.entry.id,
        "in-place keeps the entry id"
    );
    assert_eq!(changed.entry.recall_count, 1);
    assert_eq!(changed.entry.importance, 0.9);
    assert_eq!(store.list().await.len(), 1);
}

#[tokio::test]
async fn incident_upsert_supersedes_on_change() {
    let (_dir, store) = temp_store("memory.jsonl");
    store.set_decay_config(config(true, MemoryWritePolicy::Manual));

    let first = store
        .upsert_incident(&sample_incident("compile failed on main"))
        .await
        .unwrap();
    assert!(first.created);
    assert_eq!(
        first.entry.topic_key.as_deref(),
        Some(first.entry.source.as_str())
    );

    let again = store
        .upsert_incident(&sample_incident("compile failed on main"))
        .await
        .unwrap();
    assert!(!again.created);
    assert_eq!(again.kind, WriteOutcomeKind::Noop);
    assert_eq!(again.entry.id, first.entry.id);

    let changed = store
        .upsert_incident(&sample_incident_with_mitigation())
        .await
        .unwrap();
    assert_eq!(changed.kind, WriteOutcomeKind::Superseded);
    assert_eq!(
        changed.entry.supersedes.as_deref(),
        Some(first.entry.id.as_str())
    );
    assert_eq!(store.list().await.len(), 1, "one active incident version");
}

#[tokio::test]
async fn failed_supersede_rewrite_rolls_back_to_old_active() {
    let (dir, store) = temp_store("memory.jsonl");
    store.set_decay_config(config(true, MemoryWritePolicy::Assist));
    let first = store
        .add_with_topic(
            "db port is 5433".to_string(),
            MemoryCategory::Fact,
            "auto".to_string(),
            0.5,
            Some("user:db-port".to_string()),
        )
        .await
        .unwrap();

    // Block the memory path with a directory so the rewrite fails.
    let path = dir.path().join("memory.jsonl");
    std::fs::remove_file(&path).unwrap();
    std::fs::create_dir_all(&path).unwrap();

    let err = store
        .add_with_topic(
            "db port is 5434".to_string(),
            MemoryCategory::Fact,
            "auto".to_string(),
            0.5,
            Some("user:db-port".to_string()),
        )
        .await
        .expect_err("a failed supersede rewrite must fail loudly");
    assert!(matches!(err, MemoryError::Io(_)), "got {err:?}");

    let listed = store.list().await;
    assert_eq!(listed.len(), 1, "no ghost successor may remain");
    assert_eq!(listed[0].id, first.entry.id);
    assert_eq!(listed[0].content, "db port is 5433");
    assert!(
        listed[0].valid_until.is_none(),
        "the old version stays active — never both-closed"
    );
}

#[tokio::test]
async fn audit_trail_records_each_outcome_without_content() {
    let (dir, store) = temp_store("memory.jsonl");
    store.set_decay_config(config(true, MemoryWritePolicy::Assist));

    let created = store
        .add_with_topic(
            "db port is 5433".to_string(),
            MemoryCategory::Fact,
            "auto".to_string(),
            0.5,
            Some("user:db-port".to_string()),
        )
        .await
        .unwrap();
    store
        .add_with_topic(
            "db port is 5433".to_string(),
            MemoryCategory::Fact,
            "auto".to_string(),
            0.5,
            Some("user:db-port".to_string()),
        )
        .await
        .unwrap();
    let superseded = store
        .add_with_topic(
            "db port is 5434".to_string(),
            MemoryCategory::Fact,
            "auto".to_string(),
            0.5,
            Some("user:db-port".to_string()),
        )
        .await
        .unwrap();
    let rejected = store
        .add_with_topic(
            "sk-123456789012345678901234567890".to_string(),
            MemoryCategory::Fact,
            "auto".to_string(),
            0.5,
            Some("user:db-port".to_string()),
        )
        .await;
    assert!(matches!(rejected, Err(MemoryError::Rejected(_))));

    let audit = audit_lines(&dir);
    let outcomes: Vec<&str> = audit
        .iter()
        .map(|l| l["outcome"].as_str().unwrap())
        .collect();
    assert_eq!(outcomes, vec!["created", "noop", "superseded", "rejected"]);
    assert_eq!(audit[0]["entry_id"], created.entry.id);
    assert_eq!(audit[1]["entry_id"], created.entry.id);
    assert_eq!(audit[2]["entry_id"], superseded.entry.id);
    assert!(
        audit[3].get("entry_id").is_none(),
        "a refusal names no entry"
    );
    for line in &audit {
        assert_eq!(line["topic_key"], "user:db-port");
        assert_eq!(line["category"], "fact");
        assert_eq!(line["source"], "auto");
        assert!(line["timestamp"].as_str().unwrap().contains('T'));
    }

    // Ids/topics/outcomes only — raw content never enters the trail.
    let body = std::fs::read_to_string(dir.path().join("memory_audit.jsonl")).unwrap();
    assert!(!body.contains("5433") && !body.contains("5434") && !body.contains("sk-1234"));

    // The audit file survives a store reload untouched.
    let before = body.clone();
    let reloaded = MemoryStore::load_with_path(dir.path().join("memory.jsonl"));
    reloaded.set_decay_config(config(true, MemoryWritePolicy::Assist));
    assert_eq!(
        reloaded.list().await.len(),
        1,
        "only the successor is active"
    );
    assert_eq!(
        std::fs::read_to_string(dir.path().join("memory_audit.jsonl")).unwrap(),
        before
    );
}

#[tokio::test]
async fn topic_revert_to_previous_content_survives_reload() {
    // A→B→A on one topic: the revert successor carries the first
    // version's content. Load-time dedup must not drop it as a
    // duplicate of the closed first version (#1362 review, B1).
    let (dir, store) = temp_store("memory.jsonl");
    store.set_decay_config(config(true, MemoryWritePolicy::Assist));

    let first = store
        .add_with_topic(
            "db port is 5433".to_string(),
            MemoryCategory::Fact,
            "auto".to_string(),
            0.5,
            Some("user:db-port".to_string()),
        )
        .await
        .unwrap();
    store
        .add_with_topic(
            "db port is 5434".to_string(),
            MemoryCategory::Fact,
            "auto".to_string(),
            0.5,
            Some("user:db-port".to_string()),
        )
        .await
        .unwrap();
    let reverted = store
        .add_with_topic(
            "db port is 5433".to_string(),
            MemoryCategory::Fact,
            "auto".to_string(),
            0.5,
            Some("user:db-port".to_string()),
        )
        .await
        .unwrap();
    assert_eq!(reverted.kind, WriteOutcomeKind::Superseded);
    assert_ne!(reverted.entry.id, first.entry.id);

    let reloaded = MemoryStore::load_with_path(dir.path().join("memory.jsonl"));
    // With temporal filtering off, the full kept history is listed.
    reloaded.set_decay_config(config(false, MemoryWritePolicy::Assist));
    let all = reloaded.list().await;
    assert_eq!(all.len(), 3, "closed predecessors and the revert all load");
    assert!(all.iter().any(|e| e.id == reverted.entry.id));

    reloaded.set_decay_config(config(true, MemoryWritePolicy::Assist));
    let listed = reloaded.list().await;
    assert_eq!(listed.len(), 1, "exactly one active version after reload");
    assert_eq!(listed[0].id, reverted.entry.id);
    assert_eq!(listed[0].content, "db port is 5433");
}

#[tokio::test]
async fn topic_key_failing_security_scan_is_rejected_and_not_audited_verbatim() {
    let (dir, store) = temp_store("memory.jsonl");
    store.set_decay_config(config(true, MemoryWritePolicy::Assist));

    // Credential-shaped topic: refused before persistence, and the
    // audit line must not record the secret-shaped topic either.
    let secret_topic = "sk-123456789012345678901234567890";
    let err = store
        .add_with_topic(
            "perfectly benign content".to_string(),
            MemoryCategory::Fact,
            "auto".to_string(),
            0.5,
            Some(secret_topic.to_string()),
        )
        .await
        .expect_err("a credential-shaped topic_key must be rejected");
    assert!(matches!(err, MemoryError::Rejected(_)), "got {err:?}");
    assert_eq!(store.list().await.len(), 0, "nothing persisted");

    // Invisible-Unicode and overlong topics refuse the same way.
    for bad in ["user:db\u{200b}port".to_string(), "t".repeat(513)] {
        let err = store
            .add_with_topic(
                "perfectly benign content".to_string(),
                MemoryCategory::Fact,
                "auto".to_string(),
                0.5,
                Some(bad),
            )
            .await
            .expect_err("an invalid topic_key must be rejected");
        assert!(matches!(err, MemoryError::Rejected(_)), "got {err:?}");
    }
    assert_eq!(store.list().await.len(), 0);

    let audit = audit_lines(&dir);
    assert_eq!(audit.len(), 3);
    for line in &audit {
        assert_eq!(line["outcome"], "rejected");
        assert!(
            line.get("topic_key").is_none(),
            "a rejected topic is never recorded: {line}"
        );
    }
    let body = std::fs::read_to_string(dir.path().join("memory_audit.jsonl")).unwrap();
    assert!(!body.contains("sk-1234"), "audit must not carry the secret");

    // Structured writes take the same gate via their source-as-topic.
    let err = store
        .upsert_deliverable_decision(
            "deliverable:sk-123456789012345678901234567890",
            "Adopt the thing.".to_string(),
            0.85,
        )
        .await
        .expect_err("a credential-shaped structured topic must be rejected");
    assert!(matches!(err, MemoryError::Rejected(_)), "got {err:?}");
    assert_eq!(store.list().await.len(), 0);
}

#[tokio::test]
async fn topic_noop_matches_closed_row_when_temporal_off() {
    // With temporal filtering off, a closed row is still visible to
    // reads, so rewriting its content under its topic no-ops instead
    // of appending a duplicate (#1362 review, B4).
    let (_dir, store) = temp_store("memory.jsonl");
    store.set_decay_config(config(true, MemoryWritePolicy::Assist));
    let first = store
        .add_with_topic(
            "db port is 5433".to_string(),
            MemoryCategory::Fact,
            "auto".to_string(),
            0.5,
            Some("user:db-port".to_string()),
        )
        .await
        .unwrap();
    store
        .add_with_topic(
            "db port is 5434".to_string(),
            MemoryCategory::Fact,
            "auto".to_string(),
            0.5,
            Some("user:db-port".to_string()),
        )
        .await
        .unwrap();

    store.set_decay_config(config(false, MemoryWritePolicy::Assist));
    let again = store
        .add_with_topic(
            "db port is 5433".to_string(),
            MemoryCategory::Fact,
            "auto".to_string(),
            0.5,
            Some("user:db-port".to_string()),
        )
        .await
        .unwrap();
    assert!(!again.created, "identical to the closed-but-visible row");
    assert_eq!(again.kind, WriteOutcomeKind::Noop);
    assert_eq!(again.entry.id, first.entry.id);
    assert_eq!(
        store.list().await.len(),
        2,
        "temporal-off listing shows both rows, no duplicate appended"
    );
}
