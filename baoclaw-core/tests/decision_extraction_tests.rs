use std::sync::Arc;
use tempfile::tempdir;

use baoclaw_core::engine::catalog::deliverable::ConflictPolicy;
use baoclaw_core::engine::memory::{MemoryCategory, MemoryStore};
use baoclaw_core::engine::team::executor::TeamExecutor;
use baoclaw_core::engine::team::SubAgent;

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

    TeamExecutor::maybe_persist_agent_artifact(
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
    assert!(entry
        .source
        .starts_with("deliverable:urn:baoclaw:artifact:"));
    assert_eq!(entry.recall_count, 0);
}

#[tokio::test]
async fn test_idempotent_revision_update_updates_decision_without_duplicates() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();

    let mem_file = root.join("memory.jsonl");
    let mem_store = Arc::new(MemoryStore::load_with_path(mem_file));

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
    TeamExecutor::maybe_persist_agent_artifact(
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

    // Persist Version 2 (Revised architectural decision)
    let v2_content = r#"# ADR 0002: IPC Framing

## Context
We need reliable frame boundaries for socket streaming.

## Decision
We will use 4-byte length-prefixed binary frames instead of newlines.

## Consequences
Faster parsing, supports raw binary payloads without escaping.
"#;

    TeamExecutor::maybe_persist_agent_artifact(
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

    TeamExecutor::maybe_persist_agent_artifact(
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

    TeamExecutor::maybe_persist_agent_artifact(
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
        .starts_with("deliverable:urn:baoclaw:artifact:"));
}
