//! Hermetic unit tests for TUI navigator formatting, layout, and memoization.

use std::path::PathBuf;

use crate::engine::catalog::events::types::{EntryRecordedPayload, UncommittedEvent};
use crate::engine::catalog::events::{CatalogEventLog, Precondition};
use crate::engine::catalog::history::{CausalStep, HistoryRecord, WhyExplanation};
use crate::engine::catalog::{IndexCategory, IndexEntry, Provenance};

use super::causal_tree::{build_tree_items, render_causal_tree_slice};
use super::data::NavigatorData;
use super::inspector::render_entry_inspector;
use super::layout::{pad_or_truncate, render_frame, truncate_chars, ActivePane};
use super::timeline::{event_badge, format_timeline_row, render_timeline_slice};

#[test]
fn test_timeline_badge_and_formatting() {
    assert_eq!(event_badge("EntryRecorded"), "[PROD]");
    assert_eq!(event_badge("EntryInvalidated"), "[INVAL]");
    assert_eq!(event_badge("EntryRevalidated"), "[REVAL]");
    assert_eq!(event_badge("EntryRemoved"), "[DEL]");
    assert_eq!(event_badge("Other"), "[EVENT]");

    let rec = HistoryRecord {
        seq: 42,
        stream_id: "test".into(),
        version: 1,
        event_type: "EntryRecorded".into(),
        recorded_at: "2026-10-06T12:00:00Z".into(),
        causation_id: None,
        summary: "Recorded test artifact".into(),
        details: serde_json::Value::Null,
    };

    let row = format_timeline_row(&rec, true, true, 80);
    assert!(row.contains("►*"));
    assert!(row.contains("42"));
    assert!(row.contains("[PROD]"));
    assert!(row.contains("12:00:00"));

    // Width truncation and unicode safety
    let row_trunc = format_timeline_row(&rec, false, false, 20);
    assert!(row_trunc.ends_with("..."));
    assert!(row_trunc.chars().count() <= 20);

    let slice = render_timeline_slice(std::slice::from_ref(&rec), 0, 42, 80, 5);
    assert_eq!(slice.len(), 1);

    let empty = render_timeline_slice(&[], 0, 1, 80, 5);
    assert!(empty[0].contains("(No events recorded)"));
}

#[test]
fn test_causal_tree_and_truncate_chars() {
    let explanation = WhyExplanation {
        target_urn: "urn:baoclaw:artifact:report".into(),
        is_stale: true,
        root_cause: Some("git diff on src/main.rs".into()),
        root_seq: Some(10),
        root_causation_id: None,
        chain: vec![CausalStep {
            seq: Some(10),
            node: "urn:baoclaw:artifact:code".into(),
            relation: "WasInvalidatedBy".into(),
            description: "Source code modified".into(),
            causation_id: None,
        }],
        notes: vec!["Upstream dependency changed".into()],
    };

    let items = build_tree_items(&explanation);
    assert_eq!(items.len(), 4);
    assert!(items[0].display_text.contains("[STALE]"));
    assert!(items[1].is_root_cause);
    assert!(items[2].display_text.contains("WasInvalidatedBy"));

    let slice = render_causal_tree_slice(&items, 0, 80, 10);
    assert_eq!(slice.len(), 4);
    assert!(slice[0].starts_with("► "));

    // Unicode safety across multibyte UTF-8 boundaries
    let unicode_str = "► ⚡ 代码审查 (Turkish: Şğüç)";
    let t_narrow = truncate_chars(unicode_str, 5);
    assert_eq!(t_narrow.chars().count(), 5);
    let padded = pad_or_truncate(unicode_str, 8);
    assert_eq!(padded.chars().count(), 8);
}

#[test]
fn test_inspector_rendering() {
    let entry = IndexEntry {
        urn: "urn:baoclaw:artifact:my_entry".into(),
        relative_path: PathBuf::from("src/test.rs"),
        category: IndexCategory::Artifact,
        name: "test.rs".into(),
        content_hash: "abcdef1234567890".into(),
        size_bytes: 1024,
        created_at: chrono::Utc::now(),
        updated_at: chrono::Utc::now(),
        metadata: serde_json::Value::Object(Default::default()),
        provenance: Provenance {
            project_slug: "test_proj".into(),
            git_commit: Some("1234567".into()),
            git_branch: Some("master".into()),
            git_dirty: false,
            team_id: None,
            agent_id: None,
            generator_model: None,
            run_id: None,
        },
    };

    let lines = render_entry_inspector(&entry, 60);
    let joined = lines.join("\n");
    assert!(joined.contains("urn:baoclaw:artifact:my_entry"));
    assert!(joined.contains("src/test.rs"));
    assert!(joined.contains("artifact"));
    assert!(joined.contains("abcdef1234567890"));
    assert!(joined.contains("1234567"));
    assert!(joined.contains("CLEAN"));
}

#[test]
fn test_navigator_data_and_layout_flow() {
    let log = CatalogEventLog::new_in_memory().expect("in-memory db");
    let urn = "urn:baoclaw:artifact:demo";

    let payload = EntryRecordedPayload {
        entry: IndexEntry {
            urn: urn.into(),
            relative_path: PathBuf::from("demo.txt"),
            category: IndexCategory::Artifact,
            name: "demo.txt".into(),
            content_hash: "demo_hash".into(),
            size_bytes: 10,
            created_at: chrono::Utc::now(),
            updated_at: chrono::Utc::now(),
            metadata: serde_json::Value::Object(Default::default()),
            provenance: Provenance::default(),
        },
        inputs: Vec::new(),
    };

    let ev = UncommittedEvent {
        event_type: "EntryRecorded".into(),
        schema_ver: 1,
        payload: serde_json::to_string(&payload).unwrap(),
        causation_id: None,
        correlation_id: None,
    };
    log.append("stream_demo", Precondition::Unconditional, vec![ev])
        .expect("append event");

    let mut data = NavigatorData::new(log, urn).expect("create NavigatorData");
    assert_eq!(data.active_seq, 1);
    assert_eq!(data.head_seq, 1);

    // Time-travel scrubbing & why refresh
    data.step_forward();
    assert_eq!(data.active_seq, 1);
    data.step_backward();
    assert_eq!(data.active_seq, 1);
    data.set_active_seq(1);
    data.refresh_why();

    // Current state check
    let (state, why) = data.current_state().expect("fetch current state");
    assert!(state.entries.contains_key(urn));
    assert_eq!(why.target_urn, urn);

    // Drill down and backspace pop
    data.drill_into("urn:baoclaw:artifact:other")
        .expect("drill into other");
    assert_eq!(data.target_urn, "urn:baoclaw:artifact:other");
    assert!(data.pop_history());
    assert_eq!(data.target_urn, urn);

    // Pure layout render_frame check with scrolling
    let (frame, _, total_inspector) =
        render_frame(&mut data, ActivePane::Timeline, 0, 0, 0, 80, 24);
    assert_eq!(frame.len(), 24);
    assert!(frame[0].contains("BAOCLAW COCKPIT"));
    assert!(frame[0].contains(urn));
    assert!(total_inspector > 0);

    // Empty catalog resilience check
    let empty_log = CatalogEventLog::new_in_memory().unwrap();
    let mut empty_data = NavigatorData::new(empty_log, "urn:baoclaw:artifact:empty").unwrap();
    assert_eq!(empty_data.head_seq, 0);
    assert_eq!(empty_data.active_seq, 0);
    empty_data.set_active_seq(5);
    assert_eq!(empty_data.active_seq, 0);
}
