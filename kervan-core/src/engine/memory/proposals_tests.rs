//! Hermetic fixtures for idle-time consolidation proposals (#1369).
//! Every test uses a tempdir path seam and a stub model; no real `~/.kervan`
//! is touched and no network call is made.

use super::super::*;
use super::*;
use crate::engine::evolution::distill::ExperienceModel;
use crate::engine::memory::{
    audit::AUDIT_FILE,
    cleanup::{MemoryCleanupScheduler, ProposalRunner},
    DecayConfig, MemoryArchive, MemoryCategory,
};
use async_trait::async_trait;
use std::sync::atomic::{AtomicUsize, Ordering};

const T1: &str = "2026-01-01T00:00:00+00:00";
const T2: &str = "2026-01-02T00:00:00+00:00";

struct StubModel {
    response: String,
    calls: AtomicUsize,
    fail: bool,
}

impl StubModel {
    fn merge(response: &str) -> Arc<Self> {
        Arc::new(Self {
            response: response.to_string(),
            calls: AtomicUsize::new(0),
            fail: false,
        })
    }

    fn failing() -> Arc<Self> {
        Arc::new(Self {
            response: String::new(),
            calls: AtomicUsize::new(0),
            fail: true,
        })
    }

    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

#[async_trait]
impl ExperienceModel for StubModel {
    async fn complete(
        &self,
        _prompt: String,
        _model: String,
        _timeout_secs: u64,
    ) -> Result<String, String> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        if self.fail {
            Err("stubbed model timeout".into())
        } else {
            Ok(self.response.clone())
        }
    }
}

struct Gate(bool);

#[async_trait]
impl IdleGate for Gate {
    async fn is_idle(&self) -> bool {
        self.0
    }
}

fn entry(id: &str, content: &str, category: MemoryCategory, topic: Option<&str>) -> MemoryEntry {
    MemoryEntry {
        id: id.to_string(),
        content: content.to_string(),
        category,
        created_at: T1.to_string(),
        source: "user".to_string(),
        topic_key: topic.map(str::to_string),
        importance: 0.5,
        recall_count: 0,
        last_recalled_at: None,
        archived: false,
        valid_from: T1.to_string(),
        valid_until: None,
        supersedes: None,
        superseded_by: None,
    }
}

/// Two near-duplicate actives with Jaccard >= 0.9 (same category).
fn near_duplicate_fixture() -> Vec<MemoryEntry> {
    vec![
        entry(
            "d1",
            "deploy pipeline uses cargo build then install binary",
            MemoryCategory::Fact,
            Some("topic:deploy"),
        ),
        entry(
            "d2",
            "deploy pipeline uses cargo build then install binaries",
            MemoryCategory::Fact,
            Some("topic:deploy"),
        ),
    ]
}

fn store_with(path: std::path::PathBuf, entries: &[MemoryEntry]) -> Arc<MemoryStore> {
    let body = entries
        .iter()
        .map(|e| serde_json::to_string(e).unwrap())
        .collect::<Vec<_>>()
        .join("\n")
        + "\n";
    std::fs::write(&path, &body).unwrap();
    Arc::new(MemoryStore::load_with_path(path))
}

const MERGE_RESPONSE: &str = r#"{"kind":"merge","proposed_content":"deploy pipeline builds with cargo then installs the binary","rationale":"the two records describe the same pipeline"}"#;

#[test]
fn idle_gate_requires_at_least_one_session_and_all_idle() {
    assert!(!idle_from_busy_flags(&[]));
    assert!(!idle_from_busy_flags(&[false, true]));
    assert!(idle_from_busy_flags(&[false, false]));
}

#[tokio::test]
async fn busy_session_fixture_makes_no_model_call_and_no_queue() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("memory.jsonl");
    let store = store_with(path, &near_duplicate_fixture());
    let model = StubModel::merge(MERGE_RESPONSE);
    let summary = generate_proposals(&[store], model.as_ref(), "cheap", 5, &Gate(false)).await;
    assert_eq!(summary, ProposalGenerationSummary::default());
    assert_eq!(model.calls(), 0);
    assert!(!dir.path().join(PROPOSALS_FILE).exists());
}

#[tokio::test]
async fn zero_sessions_gate_also_skips_generation() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("memory.jsonl");
    let store = store_with(path, &near_duplicate_fixture());
    let registry = Arc::new(crate::engine::shared_session::SessionRegistry::new());
    let gate = SessionRegistryIdleGate::new(registry);
    let model = StubModel::merge(MERGE_RESPONSE);
    let summary = generate_proposals(&[store], model.as_ref(), "cheap", 5, &gate).await;
    assert_eq!(model.calls(), 0);
    assert_eq!(summary.proposals, 0);
}

#[tokio::test]
async fn idle_fixture_generates_one_pending_proposal_surviving_restart() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("memory.jsonl");
    let store = store_with(path.clone(), &near_duplicate_fixture());
    let model = StubModel::merge(MERGE_RESPONSE);
    let summary = generate_proposals(
        std::slice::from_ref(&store),
        model.as_ref(),
        "cheap",
        5,
        &Gate(true),
    )
    .await;
    assert_eq!(summary.proposals, 1);
    assert_eq!(summary.model_calls, 1);
    assert_eq!(model.calls(), 1);

    let queue_path = dir.path().join(PROPOSALS_FILE);
    assert!(queue_path.exists());
    // Simulate a daemon restart: fresh store + fresh queue reading the same file.
    let restarted = MemoryStore::load_with_path(path);
    let pending = restarted.proposal_queue().await.pending().await.unwrap();
    assert_eq!(pending.len(), 1);
    let proposal = &pending[0];
    assert_eq!(proposal.kind, ProposalKind::Merge);
    assert_eq!(proposal.status, ProposalStatus::Pending);
    assert_eq!(proposal.entry_ids.len(), 2);
    assert!(proposal
        .proposed_content
        .as_deref()
        .unwrap()
        .contains("deploy pipeline"));

    // A second idle cadence suppresses the already-pending cluster: no extra model call.
    let again = generate_proposals(
        &[Arc::new(restarted)],
        model.as_ref(),
        "cheap",
        5,
        &Gate(true),
    )
    .await;
    assert_eq!(again.proposals, 0);
    assert_eq!(model.calls(), 1);
}

#[tokio::test]
async fn approve_merge_closes_sources_links_chain_and_audits_with_proposal_id() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("memory.jsonl");
    let store = store_with(path.clone(), &near_duplicate_fixture());
    store.set_decay_config(DecayConfig {
        temporal_enabled: true,
        ..DecayConfig::default()
    });
    let model = StubModel::merge(MERGE_RESPONSE);
    generate_proposals(
        std::slice::from_ref(&store),
        model.as_ref(),
        "cheap",
        5,
        &Gate(true),
    )
    .await;
    let proposal = store
        .proposal_queue()
        .await
        .pending()
        .await
        .unwrap()
        .pop()
        .unwrap();
    let before = std::fs::read_to_string(&path).unwrap();

    store.apply_proposal(&proposal).await.unwrap();
    let mut approved = proposal.clone();
    approved.status = ProposalStatus::Approved;
    store
        .proposal_queue()
        .await
        .append(&approved)
        .await
        .unwrap();

    let entries = store.list().await;
    assert_eq!(entries.len(), 1);
    let merged = &entries[0];
    assert_eq!(
        merged.content,
        "deploy pipeline builds with cargo then installs the binary"
    );
    assert_eq!(merged.topic_key.as_deref(), Some("topic:deploy"));
    assert!(merged.supersedes.is_some());
    assert!(merged.valid_until.is_none());
    assert!(merged.superseded_by.is_none());

    // Sources are closed with chain links on disk, and the merged entry is searchable.
    let raw = std::fs::read_to_string(&path).unwrap();
    assert_ne!(raw, before);
    let all: Vec<MemoryEntry> = raw
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(all.len(), 3);
    for id in &proposal.entry_ids {
        let src = all.iter().find(|e| &e.id == id).unwrap();
        assert!(src.valid_until.is_some());
        assert_eq!(src.superseded_by.as_deref(), Some(merged.id.as_str()));
    }
    let hits = store
        .search_scored("deploy pipeline", None, false, 10)
        .await;
    assert!(hits.iter().any(|(_, e)| e.id == merged.id));

    // Audit lines reference the proposal id.
    let audit = std::fs::read_to_string(dir.path().join(AUDIT_FILE)).unwrap();
    let lines: Vec<serde_json::Value> = audit
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert!(lines.len() >= 3);
    assert!(lines
        .iter()
        .all(|l| l["proposal_id"] == proposal.proposal_id));

    // Double-approve: the proposal is no longer pending, so re-apply is a stale error
    // and does not touch disk.
    let disk_after = std::fs::read_to_string(&path).unwrap();
    let err = store.apply_proposal(&proposal).await.unwrap_err();
    assert!(matches!(err, ProposalApplyError::Stale(_)));
    assert_eq!(std::fs::read_to_string(&path).unwrap(), disk_after);
    assert!(store
        .proposal_queue()
        .await
        .pending()
        .await
        .unwrap()
        .is_empty());
}

#[tokio::test]
async fn reject_leaves_entries_untouched_and_blocks_approval() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("memory.jsonl");
    let store = store_with(path.clone(), &near_duplicate_fixture());
    let model = StubModel::merge(MERGE_RESPONSE);
    generate_proposals(
        std::slice::from_ref(&store),
        model.as_ref(),
        "cheap",
        5,
        &Gate(true),
    )
    .await;
    let proposal = store
        .proposal_queue()
        .await
        .pending()
        .await
        .unwrap()
        .pop()
        .unwrap();
    let before = std::fs::read_to_string(&path).unwrap();

    let mut rejected = proposal.clone();
    rejected.status = ProposalStatus::Rejected;
    store
        .proposal_queue()
        .await
        .append(&rejected)
        .await
        .unwrap();
    store
        .audit_proposal_decision(&rejected, WriteOutcomeKind::Rejected)
        .await;

    assert_eq!(std::fs::read_to_string(&path).unwrap(), before);
    assert!(store
        .proposal_queue()
        .await
        .pending()
        .await
        .unwrap()
        .is_empty());
    let audit = std::fs::read_to_string(dir.path().join(AUDIT_FILE)).unwrap();
    assert!(audit.contains(&proposal.proposal_id));
    assert!(audit.contains("\"outcome\":\"rejected\""));
}

#[tokio::test]
async fn stale_proposal_fails_cleanly_with_no_partial_writes() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("memory.jsonl");
    let mut fixtures = near_duplicate_fixture();
    fixtures.push(entry(
        "d3",
        "unrelated topic",
        MemoryCategory::Preference,
        Some("topic:other"),
    ));
    let store = store_with(path.clone(), &fixtures);
    let model = StubModel::merge(MERGE_RESPONSE);
    generate_proposals(
        std::slice::from_ref(&store),
        model.as_ref(),
        "cheap",
        5,
        &Gate(true),
    )
    .await;
    let proposal = store
        .proposal_queue()
        .await
        .pending()
        .await
        .unwrap()
        .pop()
        .unwrap();

    // Archive one source between proposal and approval.
    {
        let mut entries = store.entries.lock().await;
        entries.iter_mut().find(|e| e.id == "d2").unwrap().archived = true;
    }
    let before = std::fs::read_to_string(&path).unwrap();
    let err = store.apply_proposal(&proposal).await.unwrap_err();
    assert!(matches!(err, ProposalApplyError::Stale(_)));
    assert_eq!(std::fs::read_to_string(&path).unwrap(), before);
    assert_eq!(store.entries.lock().await.len(), 3);

    let mut stale = proposal.clone();
    stale.status = ProposalStatus::Stale;
    stale.note = Some(err.to_string());
    store.proposal_queue().await.append(&stale).await.unwrap();
    assert!(store
        .proposal_queue()
        .await
        .pending()
        .await
        .unwrap()
        .is_empty());
}

#[tokio::test]
async fn model_failure_keeps_queue_valid_and_creates_no_proposals() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("memory.jsonl");
    let store = store_with(path, &near_duplicate_fixture());
    let model = StubModel::failing();
    let summary = generate_proposals(
        std::slice::from_ref(&store),
        model.as_ref(),
        "cheap",
        5,
        &Gate(true),
    )
    .await;
    assert_eq!(summary.model_calls, 1);
    assert_eq!(summary.errors, 1);
    assert_eq!(summary.proposals, 0);
    assert!(store
        .proposal_queue()
        .await
        .pending()
        .await
        .unwrap()
        .is_empty());
}

#[tokio::test]
async fn degraded_store_refuses_apply_without_touching_entries() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("memory.jsonl");
    let store = store_with(path.clone(), &near_duplicate_fixture());
    let proposal = ConsolidationProposal {
        proposal_id: "prop:test".into(),
        kind: ProposalKind::Merge,
        entry_ids: vec!["d1".into(), "d2".into()],
        proposed_content: Some("merged content".into()),
        rationale: "test".into(),
        created_at: T2.into(),
        status: ProposalStatus::Pending,
        note: None,
        store_path: Some(path.display().to_string()),
    };
    let before = std::fs::read_to_string(&path).unwrap();
    store.set_degraded(Some("read failed: simulated".into()));
    let err = store.apply_proposal(&proposal).await.unwrap_err();
    assert!(matches!(err, ProposalApplyError::Rejected(_)));
    assert_eq!(std::fs::read_to_string(&path).unwrap(), before);
}

#[tokio::test]
async fn scheduler_cadence_calls_proposal_stage_only_when_idle() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("memory.jsonl");
    let store = store_with(path, &near_duplicate_fixture());
    let archive = Arc::new(MemoryArchive::load_with_path(
        dir.path().join("memory_archive.jsonl"),
    ));
    let config = DecayConfig {
        consolidation_interval_hours: 6,
        ..DecayConfig::default()
    };
    let model = StubModel::merge(MERGE_RESPONSE);
    let scheduler =
        MemoryCleanupScheduler::new(store, archive, config).with_proposal_runner(Arc::new(
            ProposalRunner::new(model.clone(), "cheap".into(), 5, Arc::new(Gate(false))),
        ));
    assert!(scheduler.is_consolidation_due().await);
    scheduler.run_consolidation().await;
    assert_eq!(model.calls(), 0);
    assert!(!dir.path().join(PROPOSALS_FILE).exists());
}

#[tokio::test]
async fn rejected_proposal_is_terminal_and_never_regenerated() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("memory.jsonl");
    let store = store_with(path, &near_duplicate_fixture());
    let model = StubModel::merge(MERGE_RESPONSE);
    generate_proposals(
        std::slice::from_ref(&store),
        model.as_ref(),
        "cheap",
        5,
        &Gate(true),
    )
    .await;
    let mut rejected = store
        .proposal_queue()
        .await
        .pending()
        .await
        .unwrap()
        .pop()
        .unwrap();
    rejected.status = ProposalStatus::Rejected;
    store
        .proposal_queue()
        .await
        .append(&rejected)
        .await
        .unwrap();

    let again = generate_proposals(
        std::slice::from_ref(&store),
        model.as_ref(),
        "cheap",
        5,
        &Gate(true),
    )
    .await;
    assert_eq!(again.proposals, 0);
    assert_eq!(model.calls(), 1);
    assert!(store
        .proposal_queue()
        .await
        .pending()
        .await
        .unwrap()
        .is_empty());
}

#[tokio::test]
async fn close_and_rewrite_proposals_apply_without_partial_writes() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("memory.jsonl");
    let store = store_with(path.clone(), &near_duplicate_fixture());
    store.set_decay_config(DecayConfig {
        temporal_enabled: true,
        ..DecayConfig::default()
    });
    let close = ConsolidationProposal {
        proposal_id: "prop:close".into(),
        kind: ProposalKind::Close,
        entry_ids: vec!["d1".into(), "d2".into()],
        proposed_content: None,
        rationale: "both stale".into(),
        created_at: T2.into(),
        status: ProposalStatus::Pending,
        note: None,
        store_path: Some(path.display().to_string()),
    };
    store.apply_proposal(&close).await.unwrap();
    assert!(store.list().await.is_empty());
    let all: Vec<MemoryEntry> = std::fs::read_to_string(&path)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(all.len(), 2);
    assert!(all.iter().all(|e| e.valid_until.is_some()));

    // A rewrite on a closed source is stale: no third entry is written.
    let rewrite = ConsolidationProposal {
        proposal_id: "prop:rewrite".into(),
        kind: ProposalKind::Rewrite,
        entry_ids: vec!["d1".into()],
        proposed_content: Some("rewritten fact".into()),
        rationale: "rewrite".into(),
        created_at: T2.into(),
        status: ProposalStatus::Pending,
        note: None,
        store_path: Some(path.display().to_string()),
    };
    assert!(matches!(
        store.apply_proposal(&rewrite).await.unwrap_err(),
        ProposalApplyError::Stale(_)
    ));
    assert_eq!(std::fs::read_to_string(&path).unwrap().lines().count(), 2);
}

/// Two open actives under one topic so deterministic consolidation has work
/// to do even when stage 2 is gated off.
fn multi_active_topic_fixture() -> Vec<MemoryEntry> {
    vec![
        entry(
            "d1",
            "fact version one",
            MemoryCategory::Fact,
            Some("topic:a"),
        ),
        entry(
            "d2",
            "fact version two",
            MemoryCategory::Fact,
            Some("topic:a"),
        ),
    ]
}

#[tokio::test]
async fn proposals_false_skips_only_stage2_and_live_reload_enables_it() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("memory.jsonl");
    let store = store_with(path, &multi_active_topic_fixture());
    let archive = Arc::new(MemoryArchive::load_with_path(
        dir.path().join("memory_archive.jsonl"),
    ));
    let config = DecayConfig {
        consolidation_interval_hours: 6,
        proposals: false,
        ..DecayConfig::default()
    };
    let model = StubModel::merge(MERGE_RESPONSE);
    let scheduler = MemoryCleanupScheduler::new(Arc::clone(&store), archive, config.clone())
        .with_proposal_runner(Arc::new(ProposalRunner::new(
            model.clone(),
            "cheap".into(),
            5,
            Arc::new(Gate(true)),
        )));

    assert!(scheduler.is_consolidation_due().await);
    let summary = scheduler.run_consolidation().await;
    assert_eq!(
        summary.entries_closed, 1,
        "deterministic stage 1 still runs"
    );
    assert_eq!(model.calls(), 0, "stage 2 skipped when proposals is false");
    assert!(!dir.path().join(PROPOSALS_FILE).exists());

    // `/config reload` flips proposals on without recreating the scheduler.
    // Seed fresh near-duplicates with distinct ids so stage 1 leaves them
    // active for stage 2 to propose on.
    // Topicless near-duplicates survive stage 1 (which only compacts
    // same-topic actives) and give stage 2 a cluster to propose on.
    store
        .seed_for_tests(entry(
            "n1",
            "deploy pipeline uses cargo build then install binary",
            MemoryCategory::Fact,
            None,
        ))
        .await;
    store
        .seed_for_tests(entry(
            "n2",
            "deploy pipeline uses cargo build then install binary",
            MemoryCategory::Fact,
            None,
        ))
        .await;
    scheduler.update_config(DecayConfig {
        proposals: true,
        ..config
    });
    scheduler.run_consolidation().await;
    assert_eq!(model.calls(), 1, "stage 2 enabled by live config reload");
    assert!(dir.path().join(PROPOSALS_FILE).exists());
}

#[tokio::test]
async fn consolidation_interval_zero_skips_both_stages() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("memory.jsonl");
    let store = store_with(path.clone(), &multi_active_topic_fixture());
    let archive = Arc::new(MemoryArchive::load_with_path(
        dir.path().join("memory_archive.jsonl"),
    ));
    let config = DecayConfig {
        consolidation_interval_hours: 0,
        proposals: true,
        ..DecayConfig::default()
    };
    let model = StubModel::merge(MERGE_RESPONSE);
    let scheduler =
        MemoryCleanupScheduler::new(store, archive, config).with_proposal_runner(Arc::new(
            ProposalRunner::new(model.clone(), "cheap".into(), 5, Arc::new(Gate(true))),
        ));

    assert!(!scheduler.is_consolidation_due().await);
    scheduler.run_cleanup().await;
    let after = std::fs::read_to_string(&path).unwrap();
    assert!(
        !after.contains("valid_until"),
        "deterministic stage 1 skipped:\n{after}"
    );
    assert_eq!(model.calls(), 0, "stage 2 skipped");
    assert!(!dir.path().join(PROPOSALS_FILE).exists());
}
