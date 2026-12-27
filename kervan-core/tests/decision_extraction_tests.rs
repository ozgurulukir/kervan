use std::sync::Arc;
use tempfile::tempdir;

use kervan_core::engine::catalog::deliverable::ConflictPolicy;
use kervan_core::engine::catalog::{IndexCategory, IndexEntry, NamingTemplateEngine, Provenance};
use kervan_core::engine::memory::{
    decision_provenance_urn, decision_provenance_urn_from_entry,
    process_and_upsert_deliverable_decisions, DecayConfig, DecisionExtractionConfig,
    MemoryCategory, MemoryStore,
};
use kervan_core::engine::team::deliverables;
use kervan_core::engine::team::SubAgent;

#[tokio::test]
async fn test_full_pipeline_subagent_rfc_deliverable_extracts_decision() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();

    let mem_file = root.join("memory.jsonl");
    let mem_store = Arc::new(MemoryStore::load_with_path(mem_file));

    let mut agent = SubAgent::new("agent-architect".to_string(), "RFC Author".to_string());
    agent.output_file = Some("docs/rfcs/0001-ipc-transport.md".to_string());

    let rfc_content = r#"# RFC 0001: IPC Transport Protocol

## Context
We need single-daemon IPC that works reliably across Linux and macOS.

## Decision
We will use Unix domain sockets with newline-delimited JSON-RPC 2.0 messages.

## Consequences
Simpler streaming, robust multiplexing, and zero network exposure.
"#;

    deliverables::maybe_persist_agent_artifact(
        root,
        &mut agent,
        rfc_content,
        &[],
        &None,
        "team-rfc-1",
        &None,
        ConflictPolicy::KeepBoth,
        &Some(mem_store.clone()),
    )
    .await;

    // Verify file exists on disk
    let file_on_disk = root.join("docs/rfcs/0001-ipc-transport.md");
    assert!(file_on_disk.exists());

    // Verify decision was extracted and persisted into MemoryStore
    let entries = mem_store.list().await;
    assert_eq!(entries.len(), 1, "Expected 1 decision extracted from RFC");

    let entry = &entries[0];
    assert_eq!(entry.category, MemoryCategory::Decision);
    assert!(entry.content.contains("RFC 0001: IPC Transport Protocol"));
    assert!(entry
        .content
        .contains("We will use Unix domain sockets with newline-delimited JSON-RPC 2.0 messages"));
    assert!(entry.source.starts_with("deliverable:urn:kervan:artifact:"));
    assert_eq!(entry.recall_count, 0);
}

#[tokio::test]
async fn test_idempotent_revision_update_updates_decision_without_duplicates() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();

    let mem_file = root.join("memory.jsonl");
    let mem_store = Arc::new(MemoryStore::load_with_path(mem_file));
    // Exercise the legacy in-place update path with temporal filtering off.
    mem_store.set_decay_config(DecayConfig {
        temporal_enabled: false,
        ..DecayConfig::default()
    });

    let mut agent = SubAgent::new("agent-architect".to_string(), "RFC Author".to_string());
    agent.output_file = Some("docs/adr/0002-ipc-framing.md".to_string());

    let v1_content = r#"# ADR 0002: IPC Framing

## Context
We need reliable frame boundaries for socket streaming.

## Decision
We will use newline framing for JSON-RPC messages.

## Consequences
Easy to parse with standard line readers.
"#;

    // Persist Version 1
    deliverables::maybe_persist_agent_artifact(
        root,
        &mut agent,
        v1_content,
        &[],
        &None,
        "team-adr-1",
        &None,
        ConflictPolicy::KeepBoth,
        &Some(mem_store.clone()),
    )
    .await;

    let entries_v1 = mem_store.list().await;
    assert_eq!(entries_v1.len(), 1);
    assert!(entries_v1[0].content.contains("newline framing"));

    // Regression: the decision provenance URN used to embed the versioned
    // artifact's per-persist timestamp (second resolution), so a revision
    // landing in a later wall-clock second minted a new source and inserted
    // a duplicate decision instead of updating in place. Sleep past a
    // second boundary to make that scenario deterministic.
    tokio::time::sleep(std::time::Duration::from_millis(1100)).await;

    // Persist Version 2 (Revised architectural decision)
    let v2_content = r#"# ADR 0002: IPC Framing

## Context
We need reliable frame boundaries for socket streaming.

## Decision
We will use 4-byte length-prefixed binary frames instead of newlines.

## Consequences
Faster parsing, supports raw binary payloads without escaping.
"#;

    deliverables::maybe_persist_agent_artifact(
        root,
        &mut agent,
        v2_content,
        &[],
        &None,
        "team-adr-1",
        &None,
        ConflictPolicy::KeepBoth,
        &Some(mem_store.clone()),
    )
    .await;

    // Verify still exactly 1 entry (no duplicate created) and content was updated
    let entries_v2 = mem_store.list().await;
    assert_eq!(
        entries_v2.len(),
        1,
        "Must update existing decision without duplicates"
    );
    assert!(entries_v2[0]
        .content
        .contains("4-byte length-prefixed binary frames"));
    assert_eq!(
        entries_v2[0].recall_count, 1,
        "Recall count should be bumped on update"
    );
}

#[tokio::test]
async fn test_negative_non_architectural_code_file_skipped() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();

    let mem_file = root.join("memory.jsonl");
    let mem_store = Arc::new(MemoryStore::load_with_path(mem_file));

    let mut agent = SubAgent::new("agent-coder".to_string(), "Code Author".to_string());
    agent.output_file = Some("src/math/calc.rs".to_string());

    let rust_code = r#"pub fn calculate_sum(a: i32, b: i32) -> i32 {
    a + b
}
"#;

    deliverables::maybe_persist_agent_artifact(
        root,
        &mut agent,
        rust_code,
        &[],
        &None,
        "team-code-1",
        &None,
        ConflictPolicy::KeepBoth,
        &Some(mem_store.clone()),
    )
    .await;

    // File was written
    assert!(root.join("src/math/calc.rs").exists());

    // Memory store must be empty
    let entries = mem_store.list().await;
    assert!(
        entries.is_empty(),
        "Non-architectural file must not produce decisions"
    );
}

#[tokio::test]
async fn test_frontmatter_adr_deliverable_extracted() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();

    let mem_file = root.join("memory.jsonl");
    let mem_store = Arc::new(MemoryStore::load_with_path(mem_file));

    let mut agent = SubAgent::new("agent-spec".to_string(), "Spec Author".to_string());
    agent.output_file = Some("specs/system-design.md".to_string());

    let doc_content = r#"---
type: adr
title: "ADR-101: Zero-Copy Serialization"
---
# System Design Overview

## Context
IPC throughput is bottlenecked on JSON parsing in high-frequency streams.

## Decision
Adopt rkyv for internal large payload serialization.

## Consequences
Reduced CPU usage and latency on 10MB+ transfers.
"#;

    deliverables::maybe_persist_agent_artifact(
        root,
        &mut agent,
        doc_content,
        &[],
        &None,
        "team-spec-1",
        &None,
        ConflictPolicy::KeepBoth,
        &Some(mem_store.clone()),
    )
    .await;

    assert!(root.join("specs/system-design.md").exists());

    let entries = mem_store.list().await;
    assert_eq!(entries.len(), 1, "Frontmatter ADR must be extracted");
    assert_eq!(entries[0].category, MemoryCategory::Decision);
    assert!(entries[0].content.contains("Zero-Copy Serialization"));
    assert!(entries[0].content.contains("Adopt rkyv"));
    assert!(entries[0]
        .source
        .starts_with("deliverable:urn:kervan:artifact:"));
}

const RFC_FIXTURE: &str = r#"# RFC 0007: Memory Decay Tuning

## Context
Long-term memories must fade when unused to stay within the prompt budget.

## Decision
We will apply exponential decay with a configurable per-day rate.

## Consequences
Frequently recalled memories stay relevant; stale ones archive automatically.
"#;

async fn extract_fixture(store: &MemoryStore) -> usize {
    let summary = process_and_upsert_deliverable_decisions(
        RFC_FIXTURE,
        "urn:kervan:artifact:rfc-0007",
        Some(std::path::Path::new("docs/rfcs/0007-memory-decay.md")),
        store,
    )
    .await;
    summary.extracted
}

#[tokio::test]
async fn test_default_threshold_persists_decisions_with_0_85_importance() {
    let tmp = tempdir().unwrap();
    let store = MemoryStore::load_with_path(tmp.path().join("memory.jsonl"));

    // No configuration touched: default DecayConfig must keep today's behavior.
    assert_eq!(extract_fixture(&store).await, 1);

    let entries = store.list().await;
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].importance, 0.85);
}

#[tokio::test]
async fn test_configured_min_importance_overrides_default_threshold() {
    for min_importance in [0.5, 0.95] {
        let tmp = tempdir().unwrap();
        let store = MemoryStore::load_with_path(tmp.path().join("memory.jsonl"));

        let cfg = DecayConfig {
            decision_extraction: DecisionExtractionConfig {
                min_importance,
                ..Default::default()
            },
            ..Default::default()
        };
        store.set_decay_config(cfg);

        assert_eq!(extract_fixture(&store).await, 1);
        let entries = store.list().await;
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].importance, min_importance);
    }
}

#[tokio::test]
async fn test_disabled_decision_extraction_persists_nothing() {
    let tmp = tempdir().unwrap();
    let store = MemoryStore::load_with_path(tmp.path().join("memory.jsonl"));

    let cfg = DecayConfig {
        decision_extraction: DecisionExtractionConfig {
            enabled: false,
            min_importance: 0.85,
        },
        ..Default::default()
    };
    store.set_decay_config(cfg);

    // Architectural fixture, but extraction is switched off: nothing persisted.
    assert_eq!(extract_fixture(&store).await, 0);
    let entries = store.list().await;
    assert!(
        entries.is_empty(),
        "Disabled extraction must not persist decisions"
    );
}

#[tokio::test]
async fn test_out_of_range_min_importance_is_clamped() {
    for (configured, expected) in [(1.5, 1.0), (-0.2, 0.0)] {
        let tmp = tempdir().unwrap();
        let store = MemoryStore::load_with_path(tmp.path().join("memory.jsonl"));

        let cfg = DecayConfig {
            decision_extraction: DecisionExtractionConfig {
                min_importance: configured,
                ..Default::default()
            },
            ..Default::default()
        };
        store.set_decay_config(cfg);

        assert_eq!(extract_fixture(&store).await, 1);
        let entries = store.list().await;
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].importance, expected);
    }
}

#[tokio::test]
async fn test_fresh_persist_summary_reports_created_and_extracted_counts() {
    let tmp = tempdir().unwrap();
    let store = MemoryStore::load_with_path(tmp.path().join("memory.jsonl"));

    let summary = process_and_upsert_deliverable_decisions(
        RFC_FIXTURE,
        "urn:kervan:artifact:rfc-summary-fresh",
        Some(std::path::Path::new("docs/rfcs/0007-memory-decay.md")),
        &store,
    )
    .await;

    assert_eq!(summary.extracted, 1, "fixture yields exactly one decision");
    assert_eq!(summary.created, 1, "first persist must count as created");
    assert_eq!(summary.updated, 0);
    assert_eq!(summary.rejected, 0);
    assert_eq!(summary.failed, 0);
    assert_eq!(summary.skipped, 0);
    let entries = store.list().await;
    assert_eq!(entries.len(), 1);
}

#[tokio::test]
async fn test_identical_rerun_summary_counts_noop_as_updated_not_created() {
    let tmp = tempdir().unwrap();
    let store = MemoryStore::load_with_path(tmp.path().join("memory.jsonl"));

    process_and_upsert_deliverable_decisions(
        RFC_FIXTURE,
        "urn:kervan:artifact:rfc-summary-rerun",
        Some(std::path::Path::new("docs/rfcs/0007-memory-decay.md")),
        &store,
    )
    .await;

    let summary = process_and_upsert_deliverable_decisions(
        RFC_FIXTURE,
        "urn:kervan:artifact:rfc-summary-rerun",
        Some(std::path::Path::new("docs/rfcs/0007-memory-decay.md")),
        &store,
    )
    .await;

    assert_eq!(summary.extracted, 1);
    assert_eq!(
        summary.created, 0,
        "identical re-run must not report a new entry"
    );
    assert_eq!(
        summary.updated, 1,
        "identical no-op is an idempotent 'already up to date' update"
    );
    assert_eq!(summary.rejected, 0);
    assert_eq!(summary.failed, 0);
    assert_eq!(summary.skipped, 0);
    assert_eq!(store.list().await.len(), 1);
}

#[tokio::test]
async fn test_credential_content_is_counted_as_rejected_and_persists_nothing() {
    let tmp = tempdir().unwrap();
    let store = MemoryStore::load_with_path(tmp.path().join("memory.jsonl"));

    let poisoned = RFC_FIXTURE.replace(
        "We will apply exponential decay with a configurable per-day rate.",
        "We will hardcode the key sk-abcdef1234567890abcdef12 in the config.",
    );
    let summary = process_and_upsert_deliverable_decisions(
        &poisoned,
        "urn:kervan:artifact:rfc-summary-poisoned",
        Some(std::path::Path::new("docs/rfcs/0007-memory-decay.md")),
        &store,
    )
    .await;

    assert_eq!(summary.extracted, 1);
    assert_eq!(
        summary.rejected, 1,
        "credential-bearing content must be counted as rejected"
    );
    assert_eq!(summary.created + summary.updated, 0);
    assert_eq!(summary.failed, 0);
    let entries = store.list().await;
    assert!(
        entries.is_empty(),
        "rejected decisions must never reach the store"
    );
}

/// The extractor no longer pre-validates: the store is the single
/// security gate, so its audited `rejected` line is the production
/// deliverable path's rejection record (#1362 review, B3).
#[tokio::test]
async fn test_extractor_rejection_lands_in_audit_trail() {
    let tmp = tempdir().unwrap();
    let store = MemoryStore::load_with_path(tmp.path().join("memory.jsonl"));

    let poisoned = RFC_FIXTURE.replace(
        "We will apply exponential decay with a configurable per-day rate.",
        "We will hardcode the key sk-abcdef1234567890abcdef12 in the config.",
    );
    let summary = process_and_upsert_deliverable_decisions(
        &poisoned,
        "urn:kervan:artifact:rfc-summary-poisoned",
        Some(std::path::Path::new("docs/rfcs/0007-memory-decay.md")),
        &store,
    )
    .await;
    assert_eq!(summary.rejected, 1);
    assert_eq!(summary.failed, 0);

    let body = std::fs::read_to_string(tmp.path().join("memory_audit.jsonl"))
        .expect("the rejection must be audited");
    let lines: Vec<serde_json::Value> = body
        .lines()
        .map(|l| serde_json::from_str(l).expect("audit line is JSON"))
        .collect();
    assert_eq!(lines.len(), 1);
    assert_eq!(lines[0]["outcome"], "rejected");
    assert_eq!(
        lines[0]["topic_key"],
        "deliverable:urn:kervan:artifact:rfc-summary-poisoned"
    );
    assert!(lines[0].get("entry_id").is_none());
    assert!(
        !body.contains("sk-abcdef"),
        "the audit trail never carries content or secrets"
    );
}

/// Regression (grilled follow-up to the #287 provenance fix): the
/// `kervan-team catalog extract-decisions` CLI used to mint a different
/// provenance key than the harvest pipeline (raw catalog URN / bare
/// file name), so manually re-extracting a pipeline-recorded deliverable
/// inserted a duplicate decision instead of updating the existing one.
/// The CLI now rebuilds the key through the same
/// `decision_provenance_urn` the pipeline uses — this test pins the
/// byte-identity of both keying paths and the resulting dedup.
#[tokio::test]
async fn test_cli_rebuilt_provenance_updates_pipeline_decision_without_duplicates() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();

    let mem_file = root.join("memory.jsonl");
    let mem_store = Arc::new(MemoryStore::load_with_path(mem_file));
    // Exercise the legacy in-place update path with temporal filtering off.
    mem_store.set_decay_config(DecayConfig {
        temporal_enabled: false,
        ..DecayConfig::default()
    });

    let mut agent = SubAgent::new("agent-architect".to_string(), "RFC Author".to_string());
    agent.output_file = Some("docs/rfcs/0001-ipc-transport.md".to_string());

    let rfc_content = r#"# RFC 0001: IPC Transport Protocol

## Context
We need single-daemon IPC that works reliably across Linux and macOS.

## Decision
We will use Unix domain sockets with newline-delimited JSON-RPC 2.0 messages.

## Consequences
Simpler streaming, robust multiplexing, and zero network exposure.
"#;

    // 1. Pipeline harvest persists the decision under the pointer-keyed URN.
    deliverables::maybe_persist_agent_artifact(
        root,
        &mut agent,
        rfc_content,
        &[],
        &None,
        "team-rfc-1",
        &None,
        ConflictPolicy::KeepBoth,
        &Some(mem_store.clone()),
    )
    .await;
    let entries = mem_store.list().await;
    assert_eq!(entries.len(), 1);
    let pipeline_source = entries[0].source.clone();

    // 2. Rebuild the key the way the CLI does — same inputs the pipeline
    //    fed in, pointer string verbatim from the entry metadata.
    let pointer_rel = "docs/rfcs/0001-ipc-transport.md";
    let project_slug = NamingTemplateEngine::detect_project_slug(root).await;
    let direct_urn = decision_provenance_urn(&project_slug, "agent-architect", pointer_rel);
    assert_eq!(
        pipeline_source,
        format!("deliverable:{direct_urn}"),
        "shared key fn must byte-match the pipeline's inline format"
    );

    let catalog_entry = IndexEntry {
        urn: direct_urn.clone(),
        category: IndexCategory::Artifact,
        name: "agent-architect artifact".to_string(),
        relative_path: root.join("artifacts/0001-ipc-transport.md"),
        content_hash: "deadbeef".to_string(),
        size_bytes: 128,
        created_at: chrono::Utc::now(),
        updated_at: chrono::Utc::now(),
        provenance: Provenance {
            project_slug: project_slug.clone(),
            git_commit: None,
            git_branch: None,
            git_dirty: false,
            team_id: Some("team-rfc-1".to_string()),
            agent_id: Some("agent-architect".to_string()),
            generator_model: None,
            run_id: None,
        },
        metadata: serde_json::json!({
            "pointer_path": pointer_rel,
            "version": 1,
        }),
    };
    let rebuilt = decision_provenance_urn_from_entry(&catalog_entry)
        .expect("entry with pointer provenance must rebuild");
    assert_eq!(
        rebuilt, direct_urn,
        "CLI rebuild from stored metadata must equal the pipeline's key"
    );

    // 3. Manual re-extraction with the rebuilt key must hit the pipeline's
    //    record: identical content is an idempotent no-op, and a revised
    //    document updates in place — never a duplicate.
    let file_path = root.join(pointer_rel);
    process_and_upsert_deliverable_decisions(rfc_content, &rebuilt, Some(&file_path), &mem_store)
        .await;
    assert_eq!(
        mem_store.list().await.len(),
        1,
        "identical re-extraction must not duplicate a pipeline decision"
    );

    let revised = rfc_content.replace(
        "newline-delimited JSON-RPC 2.0 messages",
        "4-byte length-prefixed binary frames",
    );
    process_and_upsert_deliverable_decisions(&revised, &rebuilt, Some(&file_path), &mem_store)
        .await;
    let entries_after = mem_store.list().await;
    assert_eq!(
        entries_after.len(),
        1,
        "revised re-extraction must update in place, not duplicate"
    );
    assert!(entries_after[0]
        .content
        .contains("length-prefixed binary frames"));
    assert_eq!(entries_after[0].recall_count, 1);

    // 4. Entries without pointer provenance (mesh CAS publications, layer
    //    scans, legacy imports) yield no rebuilt key: callers fall back to
    //    the raw catalog URN.
    let mut bare = catalog_entry.clone();
    bare.metadata = serde_json::json!({ "content_sha256": "deadbeef" });
    assert!(decision_provenance_urn_from_entry(&bare).is_none());
    let mut no_agent = catalog_entry.clone();
    no_agent.provenance.agent_id = None;
    assert!(decision_provenance_urn_from_entry(&no_agent).is_none());
}

/// The stored `pointer_path` must feed through
/// [`decision_provenance_urn_from_entry`] verbatim (extractor contract):
/// re-deriving it via `PathBuf` (or falling back to the entry's
/// `relative_path`) could rewrite the string into a different URN than the
/// pipeline minted, duplicating the decision on manual re-extraction.
///
/// Note `sanitize_urn_part` maps both `/` and `\` to `-`, so a pure
/// separator flip is absorbed by the sanitizer — the discriminating case is
/// a pointer that differs from every other field on the entry.
#[test]
fn test_pointer_path_backslash_stays_verbatim_in_provenance_key() {
    let pointer = "docs\\rfcs\\0001-ipc-transport.md";
    let entry = IndexEntry {
        urn: "urn:kervan:artifact:proj:placeholder".to_string(),
        category: IndexCategory::Artifact,
        name: "agent-architect artifact".to_string(),
        relative_path: std::path::PathBuf::from("artifacts/completely-different.md"),
        content_hash: "deadbeef".to_string(),
        size_bytes: 128,
        created_at: chrono::Utc::now(),
        updated_at: chrono::Utc::now(),
        provenance: Provenance {
            project_slug: "proj".to_string(),
            git_commit: None,
            git_branch: None,
            git_dirty: false,
            team_id: None,
            agent_id: Some("agent-architect".to_string()),
            generator_model: None,
            run_id: None,
        },
        metadata: serde_json::json!({
            "pointer_path": pointer,
            "version": 1,
        }),
    };

    let rebuilt = decision_provenance_urn_from_entry(&entry)
        .expect("entry with pointer provenance must rebuild");

    // Rebuild keys on the stored pointer string — not on `relative_path`,
    // not on a separator-normalized re-derivation of it.
    assert_eq!(
        rebuilt,
        decision_provenance_urn("proj", "agent-architect", pointer),
        "rebuild must byte-match the direct key built from the same raw pointer"
    );
    assert_ne!(
        rebuilt,
        decision_provenance_urn(
            "proj",
            "agent-architect",
            "artifacts/completely-different.md"
        ),
        "rebuild must not fall back to the entry's relative_path"
    );
}

#[tokio::test]
async fn test_temporal_rerun_is_noop_and_changed_decision_supersedes() {
    // #1362: with temporal filtering on, re-processing an unchanged
    // deliverable is all no-ops, and a changed decision closes the old
    // version instead of overwriting it — exactly one active version
    // stays visible, and the summary always reconciles.
    let tmp = tempdir().unwrap();
    let store = MemoryStore::load_with_path(tmp.path().join("memory.jsonl"));
    store.set_decay_config(DecayConfig {
        temporal_enabled: true,
        ..DecayConfig::default()
    });
    let urn = "urn:kervan:artifact:rfc-summary-temporal";
    let path = Some(std::path::Path::new("docs/rfcs/0007-memory-decay.md"));

    let first = process_and_upsert_deliverable_decisions(RFC_FIXTURE, urn, path, &store).await;
    assert_eq!(first.extracted, 1);
    assert_eq!(first.created, 1);
    let first_id = store.list().await[0].id.clone();

    let rerun = process_and_upsert_deliverable_decisions(RFC_FIXTURE, urn, path, &store).await;
    assert_eq!(rerun.extracted, 1);
    assert_eq!(rerun.created, 0, "unchanged re-processing creates nothing");
    assert_eq!(rerun.updated, 1, "the no-op counts as already-up-to-date");
    assert_eq!(
        rerun.extracted,
        rerun.created + rerun.updated + rerun.rejected + rerun.failed + rerun.skipped,
        "the summary reconciles on a no-op run"
    );
    assert_eq!(store.list().await.len(), 1);
    assert_eq!(store.list().await[0].id, first_id);

    let changed = RFC_FIXTURE.replace(
        "We will apply exponential decay with a configurable per-day rate.",
        "We will apply linear decay with a configurable per-day rate.",
    );
    let revised = process_and_upsert_deliverable_decisions(&changed, urn, path, &store).await;
    assert_eq!(revised.extracted, 1);
    assert_eq!(
        revised.extracted,
        revised.created + revised.updated + revised.rejected + revised.failed + revised.skipped,
        "the summary reconciles on a superseding run"
    );

    let listed = store.list().await;
    assert_eq!(listed.len(), 1, "exactly one active version is visible");
    assert_ne!(listed[0].id, first_id, "the successor is a new entry");
    assert_eq!(listed[0].supersedes.as_deref(), Some(first_id.as_str()));
    assert!(listed[0].content.contains("linear decay"));

    let frag = store.build_prompt_fragment().await.expect("fragment");
    assert!(frag.contains("linear decay"), "successor shown:\n{frag}");
    assert!(
        !frag.contains("exponential decay"),
        "closed version hidden from the fragment:\n{frag}"
    );

    // History survives on disk: the closed predecessor is still there.
    let reloaded = MemoryStore::load_with_path(tmp.path().join("memory.jsonl"));
    reloaded.set_decay_config(DecayConfig {
        temporal_enabled: false,
        ..DecayConfig::default()
    });
    let all = reloaded.list().await;
    assert_eq!(all.len(), 2);
    let old = all
        .iter()
        .find(|e| e.id == first_id)
        .expect("predecessor kept");
    assert!(
        old.valid_until.is_some(),
        "predecessor closed, not overwritten"
    );
    assert_eq!(old.superseded_by.as_deref(), Some(listed[0].id.as_str()));
}
