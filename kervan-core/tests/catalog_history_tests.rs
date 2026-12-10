use std::path::PathBuf;
use std::time::Instant;
use tempfile::tempdir;

use kervan_core::engine::catalog::entry::{IndexCategory, IndexEntry, Provenance};
use kervan_core::engine::catalog::events::types::InputRef;
use kervan_core::engine::catalog::events::{CatalogEventLog, Precondition, UncommittedEvent};
use kervan_core::engine::catalog::history::{
    state_at, state_at_seq, CausalityGraph, ProvEdge, ProvNode,
};
use kervan_core::engine::catalog::CatalogStore;

fn make_test_entry(urn: &str, name: &str) -> IndexEntry {
    IndexEntry {
        urn: urn.to_string(),
        category: IndexCategory::Artifact,
        name: name.to_string(),
        relative_path: PathBuf::from(format!("artifacts/{}.txt", name)),
        content_hash: format!("hash_{}", name),
        size_bytes: 128,
        created_at: chrono::Utc::now(),
        updated_at: chrono::Utc::now(),
        provenance: Provenance::default(),
        metadata: serde_json::json!({}),
    }
}

fn is_entry_dirty(entry: &IndexEntry) -> bool {
    entry
        .metadata
        .get("is_dirty")
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
}

// ── Acceptance Criterion 1 ──────────────────────────────────────────────────
// Given any event log, when state_at(head) runs, then it equals the live store state.
#[tokio::test]
async fn state_at_head_matches_live_store_state() {
    let tmp = tempdir().unwrap();
    let jsonl_path = tmp.path().join("catalog.jsonl");
    let store = CatalogStore::open(&jsonl_path).await.unwrap();

    let entry_a = make_test_entry("urn:kervan:artifact:proj:item_a", "item_a");
    let entry_b = make_test_entry("urn:kervan:artifact:proj:item_b", "item_b");

    store.insert(entry_a.clone()).await.unwrap();
    store.insert(entry_b.clone()).await.unwrap();
    store
        .invalidate_recursive("urn:kervan:artifact:proj:item_b")
        .await;

    let db_path = tmp.path().join("catalog-events.db");
    let log = CatalogEventLog::open_read_only(&db_path).unwrap();
    let head_seq = log.last_seq().unwrap();

    let replay = state_at_seq(&log, head_seq).unwrap();
    let live_guard = store.state().read().await;

    // Compare reconstructed entries count and contents
    assert_eq!(replay.state.entries.len(), live_guard.entries.len());
    for (urn, entry) in &live_guard.entries {
        let replayed_entry = replay.state.entries.get(urn).expect("entry must exist");
        assert_eq!(replayed_entry.urn, entry.urn);
        assert_eq!(replayed_entry.content_hash, entry.content_hash);
        assert_eq!(replayed_entry.metadata, entry.metadata);
    }

    // Verify dirty status
    let replayed_b = replay
        .state
        .entries
        .get("urn:kervan:artifact:proj:item_b")
        .unwrap();
    let live_b = live_guard
        .entries
        .get("urn:kervan:artifact:proj:item_b")
        .unwrap();
    assert_eq!(is_entry_dirty(replayed_b), is_entry_dirty(live_b));

    let replayed_a = replay
        .state
        .entries
        .get("urn:kervan:artifact:proj:item_a")
        .unwrap();
    let live_a = live_guard
        .entries
        .get("urn:kervan:artifact:proj:item_a")
        .unwrap();
    assert_eq!(is_entry_dirty(replayed_a), is_entry_dirty(live_a));
}

// ── Acceptance Criterion 2 ──────────────────────────────────────────────────
// Given a three-level dependency chain (A -> B -> C) with an upstream change,
// when why runs on the leaf, then it prints the chain leaf -> root with sequence
// numbers and causation ids.
#[tokio::test]
async fn causal_why_traces_three_level_dependency_chain() {
    let tmp = tempdir().unwrap();
    let db_path = tmp.path().join("catalog-events.db");
    let log = CatalogEventLog::open(&db_path).unwrap();

    let urn_a = "urn:kervan:artifact:proj:spec";
    let urn_b = "urn:kervan:artifact:proj:impl";
    let urn_c = "urn:kervan:artifact:proj:binary";

    // 1. Record A
    let ev_a = UncommittedEvent::entry_recorded(
        make_test_entry(urn_a, "spec"),
        vec![],
        Some("act-init-spec".to_string()),
        None,
    )
    .unwrap();
    log.append(
        &format!("entry/{}", urn_a),
        Precondition::Absent,
        vec![ev_a],
    )
    .unwrap();

    // 2. Record B (depends on A)
    let ev_b = UncommittedEvent::entry_recorded(
        make_test_entry(urn_b, "impl"),
        vec![InputRef {
            urn: urn_a.to_string(),
            version: 1,
            content_hash: "hash_spec".to_string(),
        }],
        Some("act-init-impl".to_string()),
        None,
    )
    .unwrap();
    log.append(
        &format!("entry/{}", urn_b),
        Precondition::Absent,
        vec![ev_b],
    )
    .unwrap();

    // 3. Record C (depends on B)
    let ev_c = UncommittedEvent::entry_recorded(
        make_test_entry(urn_c, "binary"),
        vec![InputRef {
            urn: urn_b.to_string(),
            version: 1,
            content_hash: "hash_impl".to_string(),
        }],
        Some("act-init-bin".to_string()),
        None,
    )
    .unwrap();
    log.append(
        &format!("entry/{}", urn_c),
        Precondition::Absent,
        vec![ev_c],
    )
    .unwrap();

    // 4. Invalidate A due to upstream edit
    let cause_id = "run-mod-spec-42";
    let inv_a = UncommittedEvent::entry_invalidated(
        "Spec file modified on disk".to_string(),
        None,
        Some(cause_id.to_string()),
        None,
    )
    .unwrap();
    log.append(
        &format!("entry/{}", urn_a),
        Precondition::Present,
        vec![inv_a],
    )
    .unwrap();

    // 5. Invalidate B (upstream is A)
    let inv_b = UncommittedEvent::entry_invalidated(
        "Upstream spec changed".to_string(),
        Some(urn_a.to_string()),
        Some(cause_id.to_string()),
        None,
    )
    .unwrap();
    log.append(
        &format!("entry/{}", urn_b),
        Precondition::Present,
        vec![inv_b],
    )
    .unwrap();

    // 6. Invalidate C (upstream is B)
    let inv_c = UncommittedEvent::entry_invalidated(
        "Upstream impl changed".to_string(),
        Some(urn_b.to_string()),
        Some(cause_id.to_string()),
        None,
    )
    .unwrap();
    log.append(
        &format!("entry/{}", urn_c),
        Precondition::Present,
        vec![inv_c],
    )
    .unwrap();

    // Replay state and build causality graph
    let ro_log = CatalogEventLog::open_read_only(&db_path).unwrap();
    let replay = state_at_seq(&ro_log, ro_log.last_seq().unwrap()).unwrap();
    let events = ro_log.read_all(None, None).unwrap();
    let graph = CausalityGraph::build_from_events(&events).unwrap();

    // Explain why C is stale
    let explanation = graph.why(urn_c, Some(&replay.state)).unwrap();
    assert!(explanation.is_stale);
    assert!(explanation.root_cause.is_some());

    // Trace: C was invalidated by B, which was invalidated by A, which was caused by cause_id
    assert!(!explanation.chain.is_empty());
    let nodes_in_chain: Vec<&str> = explanation.chain.iter().map(|s| s.node.as_str()).collect();
    assert!(
        nodes_in_chain.contains(&urn_b),
        "Chain must contain upstream B: {:?}",
        nodes_in_chain
    );
    assert!(
        nodes_in_chain.contains(&urn_a),
        "Chain must contain upstream A: {:?}",
        nodes_in_chain
    );
    assert!(
        explanation
            .chain
            .iter()
            .any(|s| s.causation_id.as_deref() == Some(cause_id)),
        "Chain steps must preserve causation ID '{}'",
        cause_id
    );
    assert_eq!(
        explanation.root_causation_id.as_deref(),
        Some(cause_id),
        "Root causation ID must match"
    );
}

// ── Acceptance Criterion 3 ──────────────────────────────────────────────────
// Given --at <seq>, when the command runs, then output matches the state recorded
// at that sequence and the database is unchanged (checked via PRAGMA data_version).
#[tokio::test]
async fn time_travel_replays_past_state_without_mutating_db() {
    let tmp = tempdir().unwrap();
    let db_path = tmp.path().join("catalog-events.db");
    let log = CatalogEventLog::open(&db_path).unwrap();

    let urn_1 = "urn:kervan:artifact:proj:doc1";
    let urn_2 = "urn:kervan:artifact:proj:doc2";

    // Seq 1: Record doc1
    log.append(
        &format!("entry/{}", urn_1),
        Precondition::Absent,
        vec![
            UncommittedEvent::entry_recorded(make_test_entry(urn_1, "doc1"), vec![], None, None)
                .unwrap(),
        ],
    )
    .unwrap();

    // Seq 2: Record doc2
    log.append(
        &format!("entry/{}", urn_2),
        Precondition::Absent,
        vec![
            UncommittedEvent::entry_recorded(make_test_entry(urn_2, "doc2"), vec![], None, None)
                .unwrap(),
        ],
    )
    .unwrap();

    // Seq 3: Invalidate doc1
    log.append(
        &format!("entry/{}", urn_1),
        Precondition::Present,
        vec![
            UncommittedEvent::entry_invalidated("hash changed".to_string(), None, None, None)
                .unwrap(),
        ],
    )
    .unwrap();

    // Open read-only log
    let ro_log = CatalogEventLog::open_read_only(&db_path).unwrap();

    // Check PRAGMA data_version
    let conn = rusqlite::Connection::open(&db_path).unwrap();
    let data_version_before: i64 = conn
        .query_row("PRAGMA data_version;", [], |row| row.get(0))
        .unwrap();

    // Time-travel replay at seq 1: only doc1 exists, and it is fresh!
    let rep_seq1 = state_at_seq(&ro_log, 1).unwrap();
    assert!(rep_seq1.state.entries.contains_key(urn_1));
    assert!(!rep_seq1.state.entries.contains_key(urn_2));
    assert!(!is_entry_dirty(rep_seq1.state.entries.get(urn_1).unwrap()));

    // Time-travel replay at seq 2: doc1 and doc2 exist, both fresh
    let rep_seq2 = state_at_seq(&ro_log, 2).unwrap();
    assert!(rep_seq2.state.entries.contains_key(urn_1));
    assert!(rep_seq2.state.entries.contains_key(urn_2));
    assert!(!is_entry_dirty(rep_seq2.state.entries.get(urn_1).unwrap()));

    // Time-travel replay at seq 3: doc1 is now dirty
    let rep_seq3 = state_at_seq(&ro_log, 3).unwrap();
    assert!(is_entry_dirty(rep_seq3.state.entries.get(urn_1).unwrap()));

    let data_version_after: i64 = conn
        .query_row("PRAGMA data_version;", [], |row| row.get(0))
        .unwrap();

    // Assert zero mutations occurred to SQLite database during time-travel
    assert_eq!(
        data_version_before, data_version_after,
        "PRAGMA data_version must not change on time-travel read-only queries"
    );

    // Assert read-only connection rejects write attempts
    let write_err = ro_log.append(
        &format!("entry/{}", urn_1),
        Precondition::Unconditional,
        vec![UncommittedEvent::entry_removed(None, None, None).unwrap()],
    );
    assert!(
        write_err.is_err(),
        "Write on read-only event log must be rejected"
    );
}

// ── Acceptance Criterion 4 ──────────────────────────────────────────────────
// Given a corrupt cyclic causation, when why runs, then it terminates with
// a reported cycle error.
#[test]
fn corrupt_cyclic_causation_reports_cycle_error() {
    let mut graph = CausalityGraph::new();

    let node_a = ProvNode::Entity {
        urn: "urn:kervan:artifact:proj:cycle_a".to_string(),
    };
    let node_b = ProvNode::Entity {
        urn: "urn:kervan:artifact:proj:cycle_b".to_string(),
    };

    // A was invalidated by B
    graph
        .add_edge(
            node_b.clone(),
            node_a.clone(),
            ProvEdge::WasInvalidatedBy {
                reason: "B changed".to_string(),
                seq: 1,
                causation_id: None,
            },
        )
        .unwrap();

    // Attempting to add B was invalidated by A should be rejected with DependencyCycle
    let cycle_err = graph.add_edge(
        node_a,
        node_b,
        ProvEdge::WasInvalidatedBy {
            reason: "A changed".to_string(),
            seq: 2,
            causation_id: None,
        },
    );

    assert!(cycle_err.is_err(), "Cycle addition must be rejected");
    match cycle_err.unwrap_err() {
        kervan_core::engine::catalog::CatalogError::DependencyCycle(msg) => {
            assert!(msg.contains("Cycle detected"));
        }
        other => panic!("Expected DependencyCycle, got: {:?}", other),
    }
}

// ── Acceptance Criterion 5 ──────────────────────────────────────────────────
// Given 100k events, when history runs for one URN, then it completes in under 500 ms.
#[test]
fn history_query_on_100k_events_completes_under_budget() {
    let tmp = tempdir().unwrap();
    let db_path = tmp.path().join("catalog-events.db");
    let _log = CatalogEventLog::open(&db_path).unwrap();

    let target_urn = "urn:kervan:artifact:proj:benchmark_target";
    let other_urn_prefix = "urn:kervan:artifact:proj:noise_";

    // Fast-batch insert 100,000 events directly into SQLite using a transaction
    {
        let mut conn = rusqlite::Connection::open(&db_path).unwrap();
        let tx = conn.transaction().unwrap();

        let mut stmt = tx
            .prepare(
                "INSERT INTO events (stream_id, version, event_type, schema_ver, payload, causation_id, recorded_at)
                 VALUES (?1, ?2, ?3, 1, ?4, ?5, ?6);",
            )
            .unwrap();

        let now_str = chrono::Utc::now().to_rfc3339();

        let mut target_ver = 0;
        for i in 1..=100_000 {
            let (stream, ver, causation) = if i % 1000 == 0 {
                target_ver += 1;
                (
                    format!("entry/{}", target_urn),
                    target_ver,
                    Some(format!("cause-{}", i)),
                )
            } else {
                (format!("entry/{}{}", other_urn_prefix, i), 1, None)
            };

            let payload = format!(r#"{{"iteration":{}}}"#, i);
            stmt.execute(rusqlite::params![
                stream,
                ver,
                "EntryRecorded",
                payload,
                causation,
                now_str
            ])
            .unwrap();
        }

        drop(stmt);
        tx.commit().unwrap();
    }

    let ro_log = CatalogEventLog::open_read_only(&db_path).unwrap();

    let start = Instant::now();
    let history = ro_log.read_history_for_urn(target_urn, None).unwrap();
    let elapsed = start.elapsed();

    assert_eq!(
        history.len(),
        100,
        "Target URN should have 100 events among the 100k events"
    );
    assert!(
        elapsed.as_millis() < 500,
        "Query took {} ms, exceeding 500 ms budget!",
        elapsed.as_millis()
    );
}

// ── Boundary Tests ──────────────────────────────────────────────────────────
#[test]
fn time_travel_boundary_conditions() {
    let tmp = tempdir().unwrap();
    let db_path = tmp.path().join("catalog-events.db");
    let log = CatalogEventLog::open(&db_path).unwrap();

    let urn = "urn:kervan:artifact:proj:boundary_doc";
    let ev =
        UncommittedEvent::entry_recorded(make_test_entry(urn, "boundary_doc"), vec![], None, None)
            .unwrap();
    log.append(&format!("entry/{}", urn), Precondition::Absent, vec![ev])
        .unwrap();

    // 1. Seq 0 (before first event) -> empty state with notice
    let res_zero = state_at_seq(&log, 0).unwrap();
    assert_eq!(res_zero.state.entries.len(), 0);
    assert!(res_zero.info.notice.is_some());
    assert!(res_zero.info.notice.unwrap().contains("before the first"));

    // 2. Seq 99999 (beyond head) -> clamped to head with notice
    let res_beyond = state_at_seq(&log, 99999).unwrap();
    assert_eq!(res_beyond.state.entries.len(), 1);
    assert_eq!(res_beyond.info.effective_seq, 1);
    assert!(res_beyond.info.notice.is_some());
    assert!(res_beyond.info.notice.unwrap().contains("exceeds head"));

    // 3. Timestamp parsing dispatch via state_at
    let res_ts_early = state_at(&log, "2000-01-01T00:00:00Z").unwrap();
    assert_eq!(res_ts_early.state.entries.len(), 0);
    assert!(res_ts_early.info.notice.is_some());
}

// ── Failure Mode: Unknown URN Error Test ────────────────────────────────────
#[tokio::test]
async fn unknown_urn_returns_actionable_error() {
    let tmp = tempdir().unwrap();
    let db_path = tmp.path().join("catalog-events.db");
    let log = CatalogEventLog::open(&db_path).unwrap();

    let replay = state_at_seq(&log, 0).unwrap();
    let graph = CausalityGraph::new();

    let unknown_urn = "urn:kervan:artifact:proj:does_not_exist";
    let res = graph.why(unknown_urn, Some(&replay.state));

    assert!(res.is_err(), "Unknown URN must return an error");
    match res.unwrap_err() {
        kervan_core::engine::catalog::CatalogError::NotFound(msg) => {
            assert!(
                msg.contains(unknown_urn),
                "Error message must name the unknown URN: {}",
                msg
            );
            assert!(
                msg.contains("catalog list"),
                "Error message must provide actionable fix: {}",
                msg
            );
        }
        other => panic!("Expected CatalogError::NotFound, got: {:?}", other),
    }
}

// ── Failure Mode: Missing Upstream Event (Gap Test) ─────────────────────────
#[tokio::test]
async fn missing_upstream_event_stops_with_pruned_marker() {
    let tmp = tempdir().unwrap();
    let db_path = tmp.path().join("catalog-events.db");
    let log = CatalogEventLog::open(&db_path).unwrap();

    let child_urn = "urn:kervan:artifact:proj:surviving_child";
    let pruned_upstream_urn = "urn:kervan:artifact:proj:pruned_parent";

    // Record child
    let ev_rec =
        UncommittedEvent::entry_recorded(make_test_entry(child_urn, "child"), vec![], None, None)
            .unwrap();
    log.append(
        &format!("entry/{}", child_urn),
        Precondition::Absent,
        vec![ev_rec],
    )
    .unwrap();

    // Invalidate child referencing an upstream that has no recorded events (pruned)
    let ev_inv = UncommittedEvent::entry_invalidated(
        "Upstream parent was removed".to_string(),
        Some(pruned_upstream_urn.to_string()),
        Some("act-prune-1".to_string()),
        None,
    )
    .unwrap();
    log.append(
        &format!("entry/{}", child_urn),
        Precondition::Present,
        vec![ev_inv],
    )
    .unwrap();

    let ro_log = CatalogEventLog::open_read_only(&db_path).unwrap();
    let replay = state_at_seq(&ro_log, ro_log.last_seq().unwrap()).unwrap();
    let events = ro_log.read_all(None, None).unwrap();
    let graph = CausalityGraph::build_from_events(&events).unwrap();

    let explanation = graph.why(child_urn, Some(&replay.state)).unwrap();
    assert!(explanation.is_stale);
    assert!(
        explanation
            .root_cause
            .as_deref()
            .unwrap_or("")
            .contains("pruned"),
        "Root cause must indicate pruned upstream: {:?}",
        explanation.root_cause
    );
    assert!(
        explanation
            .notes
            .iter()
            .any(|n| n.contains("pruned") || n.contains("missing")),
        "Notes must contain a pruned marker: {:?}",
        explanation.notes
    );
}

// ── Failure Mode: Corrupt Cyclic Event Log Fails At Build ────────────────────
#[tokio::test]
async fn corrupt_cyclic_event_log_fails_at_build() {
    let tmp = tempdir().unwrap();
    let db_path = tmp.path().join("catalog-events.db");
    let log = CatalogEventLog::open(&db_path).unwrap();

    let urn_a = "urn:kervan:artifact:proj:cycle_a";
    let urn_b = "urn:kervan:artifact:proj:cycle_b";

    // 1. Record A and B
    let ev_a =
        UncommittedEvent::entry_recorded(make_test_entry(urn_a, "a"), vec![], None, None).unwrap();
    log.append(
        &format!("entry/{}", urn_a),
        Precondition::Absent,
        vec![ev_a],
    )
    .unwrap();

    let ev_b =
        UncommittedEvent::entry_recorded(make_test_entry(urn_b, "b"), vec![], None, None).unwrap();
    log.append(
        &format!("entry/{}", urn_b),
        Precondition::Absent,
        vec![ev_b],
    )
    .unwrap();

    // 2. Invalidate A due to B
    let inv_a = UncommittedEvent::entry_invalidated(
        "B changed".to_string(),
        Some(urn_b.to_string()),
        None,
        None,
    )
    .unwrap();
    log.append(
        &format!("entry/{}", urn_a),
        Precondition::Present,
        vec![inv_a],
    )
    .unwrap();

    // 3. Invalidate B due to A (creating a causal cycle in the event stream)
    let inv_b = UncommittedEvent::entry_invalidated(
        "A changed".to_string(),
        Some(urn_a.to_string()),
        None,
        None,
    )
    .unwrap();
    log.append(
        &format!("entry/{}", urn_b),
        Precondition::Present,
        vec![inv_b],
    )
    .unwrap();

    // 4. Attempting to build CausalityGraph must reject the cycle
    let events = log.read_all(None, None).unwrap();
    let build_res = CausalityGraph::build_from_events(&events);

    assert!(build_res.is_err(), "Cyclic event stream must be rejected");
    match build_res.unwrap_err() {
        kervan_core::engine::catalog::CatalogError::DependencyCycle(msg) => {
            assert!(msg.contains("Cycle detected"));
        }
        other => panic!("Expected DependencyCycle, got: {:?}", other),
    }
}

// ── Plan 10 Remote Surface Contract Test ────────────────────────────────────
#[tokio::test]
async fn test_remote_surface_history_and_why_contract() {
    let tmp = tempdir().unwrap();
    let jsonl_path = tmp.path().join("catalog.jsonl");
    let store = CatalogStore::open(&jsonl_path).await.unwrap();

    let spec_urn = "urn:kervan:artifact:proj:spec";
    let target_urn = "urn:kervan:artifact:proj:target";

    let mut spec_entry = make_test_entry(spec_urn, "spec");
    spec_entry.relative_path = PathBuf::from("docs/spec.md");
    store.insert(spec_entry).await.unwrap();

    let mut target_entry = make_test_entry(target_urn, "target");
    target_entry.relative_path = PathBuf::from("docs/target.md");
    target_entry.metadata = serde_json::json!({
        "dependencies": [spec_urn]
    });
    store.insert(target_entry).await.unwrap();

    // Verify time-travel: at seq 2 (before invalidation), target is fresh
    let why_before = store.why(target_urn, Some("2")).await.unwrap();
    assert!(!why_before.is_stale);
    assert_eq!(why_before.target_urn, target_urn);

    // Now invalidate spec recursively
    store.invalidate_recursive(spec_urn).await;

    // Verify live why: target is now stale with causal root cause
    let why_after = store.why(target_urn, None).await.unwrap();
    assert!(why_after.is_stale);
    assert_eq!(why_after.target_urn, target_urn);
    assert!(why_after.root_cause.is_some());
    assert!(!why_after.chain.is_empty());

    // Verify serialization matches TypeScript CatalogWhyResult schema
    let why_json = serde_json::to_value(&why_after).unwrap();
    assert_eq!(why_json["target_urn"], target_urn);
    assert_eq!(why_json["is_stale"], true);
    assert!(why_json["chain"].is_array());

    // Verify history returns chronological records matching CatalogHistoryResult schema
    let history = store.history(target_urn, None).await.unwrap();
    assert!(history.len() >= 2);
    let hist_json = serde_json::json!({
        "urn": target_urn,
        "count": history.len(),
        "events": history,
    });
    assert_eq!(hist_json["urn"], target_urn);
    assert!(hist_json["events"][0]["seq"].is_i64());
    assert!(hist_json["events"][0]["summary"].is_string());

    // Verify non-existent URN returns NotFound
    let err = store
        .why("urn:kervan:artifact:proj:unknown", None)
        .await
        .unwrap_err();
    match err {
        kervan_core::engine::catalog::CatalogError::NotFound(msg) => {
            assert!(msg.contains("Cannot explain URN"));
        }
        other => panic!("Expected NotFound, got: {:?}", other),
    }
}

// ── #965: the derivation-lineage half of the graph had no direct tests ───────
// The invalidation half (why() chains, cycles, pruned upstreams) is covered
// above; these pin the WasDerivedFrom edges that build_from_events derives
// from `inputs`, including the orphan-input case (an input URN that has no
// recorded event of its own) and the stitched trace from a derived entry back
// to an invalidated input.

#[tokio::test]
async fn derived_lineage_builds_edges_for_chained_and_orphan_inputs() {
    let tmp = tempdir().unwrap();
    let db_path = tmp.path().join("catalog-events.db");
    let log = CatalogEventLog::open(&db_path).unwrap();

    let urn_a = "urn:kervan:artifact:proj:lin_a";
    let urn_b = "urn:kervan:artifact:proj:lin_b";
    let urn_c = "urn:kervan:artifact:proj:lin_c";
    let orphan_urn = "urn:kervan:artifact:proj:never_recorded";

    let append = |log: &CatalogEventLog, urn: &str, inputs: Vec<InputRef>| {
        let ev = UncommittedEvent::entry_recorded(
            make_test_entry(urn, urn.rsplit(':').next().unwrap()),
            inputs,
            None,
            None,
        )
        .unwrap();
        log.append(&format!("entry/{}", urn), Precondition::Absent, vec![ev])
            .unwrap();
    };

    append(&log, urn_a, vec![]);
    append(
        &log,
        urn_b,
        vec![InputRef {
            urn: urn_a.to_string(),
            version: 1,
            content_hash: "hash_lin_a".to_string(),
        }],
    );
    // C carries BOTH a recorded input (B) and an orphan input the log has no
    // event for; the build must create the orphan as an Entity node, not fail.
    append(
        &log,
        urn_c,
        vec![
            InputRef {
                urn: urn_b.to_string(),
                version: 1,
                content_hash: "hash_lin_b".to_string(),
            },
            InputRef {
                urn: orphan_urn.to_string(),
                version: 0,
                content_hash: "hash_orphan".to_string(),
            },
        ],
    );

    let ro_log = CatalogEventLog::open_read_only(&db_path).unwrap();
    let events = ro_log.read_all(None, None).unwrap();
    let graph = CausalityGraph::build_from_events(&events).unwrap();

    // A, B, C and the orphan input exist; A->B, B->C and orphan->C are edges.
    assert_eq!(graph.node_count(), 4);
    assert_eq!(graph.edge_count(), 3);

    // Pin kind and direction (#991): counts alone would stay green if an
    // input edge became a different ProvEdge kind or reversed.
    let edges = graph.edges();
    assert_eq!(edges.len(), 3);
    let derived = |from: &str, to: &str| {
        (
            ProvNode::Entity {
                urn: from.to_string(),
            },
            ProvNode::Entity {
                urn: to.to_string(),
            },
            ProvEdge::WasDerivedFrom,
        )
    };
    assert!(edges.contains(&derived(urn_a, urn_b)), "{edges:?}");
    assert!(edges.contains(&derived(urn_b, urn_c)), "{edges:?}");
    assert!(edges.contains(&derived(orphan_urn, urn_c)), "{edges:?}");
}

#[tokio::test]
async fn why_traces_stitched_lineage_from_derived_entry_to_invalidated_input() {
    let tmp = tempdir().unwrap();
    let db_path = tmp.path().join("catalog-events.db");
    let log = CatalogEventLog::open(&db_path).unwrap();

    let urn_a = "urn:kervan:artifact:proj:stitch_a";
    let urn_b = "urn:kervan:artifact:proj:stitch_b";

    let ev_a =
        UncommittedEvent::entry_recorded(make_test_entry(urn_a, "stitch_a"), vec![], None, None)
            .unwrap();
    log.append(
        &format!("entry/{}", urn_a),
        Precondition::Absent,
        vec![ev_a],
    )
    .unwrap();

    let ev_b = UncommittedEvent::entry_recorded(
        make_test_entry(urn_b, "stitch_b"),
        vec![InputRef {
            urn: urn_a.to_string(),
            version: 1,
            content_hash: "hash_stitch_a".to_string(),
        }],
        None,
        None,
    )
    .unwrap();
    log.append(
        &format!("entry/{}", urn_b),
        Precondition::Absent,
        vec![ev_b],
    )
    .unwrap();

    // Invalidate the input A, and B itself. A clean derived entry answers
    // fresh without walking lineage (why()'s early return), so the stitched
    // wasDerivedFrom trace only fires for an entry that is already stale.
    let inv_a =
        UncommittedEvent::entry_invalidated("upstream hash changed".to_string(), None, None, None)
            .unwrap();
    log.append(
        &format!("entry/{}", urn_a),
        Precondition::Present,
        vec![inv_a],
    )
    .unwrap();
    let inv_b = UncommittedEvent::entry_invalidated("rebuild failed".to_string(), None, None, None)
        .unwrap();
    log.append(
        &format!("entry/{}", urn_b),
        Precondition::Present,
        vec![inv_b],
    )
    .unwrap();

    let ro_log = CatalogEventLog::open_read_only(&db_path).unwrap();
    let replay = state_at_seq(&ro_log, ro_log.last_seq().unwrap()).unwrap();
    let events = ro_log.read_all(None, None).unwrap();
    let graph = CausalityGraph::build_from_events(&events).unwrap();

    let explanation = graph.why(urn_b, Some(&replay.state)).unwrap();
    assert!(explanation.is_stale, "B must be stale via its dirty input");
    let nodes: Vec<&str> = explanation.chain.iter().map(|s| s.node.as_str()).collect();
    assert!(
        nodes.contains(&urn_a),
        "chain must reach the invalidated input A: {:?}",
        nodes
    );
    assert!(
        explanation
            .root_cause
            .as_deref()
            .unwrap_or("")
            .contains("upstream hash changed"),
        "root cause is A's invalidation: {:?}",
        explanation.root_cause
    );

    // The renderer prints the walked chain root -> leaf: the invalidated
    // input's cause, the input itself, then the target entry.
    let path = graph.describe_breakage_path(&explanation);
    assert!(path.contains(urn_a), "path: {}", path);
    assert!(path.ends_with(urn_b), "path: {}", path);
    assert!(path.contains("upstream hash changed"), "path: {}", path);

    // A third entry that was recorded and never invalidated renders as fresh.
    let urn_d = "urn:kervan:artifact:proj:stitch_fresh";
    let ev_d = UncommittedEvent::entry_recorded(
        make_test_entry(urn_d, "stitch_fresh"),
        vec![],
        None,
        None,
    )
    .unwrap();
    log.append(
        &format!("entry/{}", urn_d),
        Precondition::Absent,
        vec![ev_d],
    )
    .unwrap();

    let ro_log2 = CatalogEventLog::open_read_only(&db_path).unwrap();
    let replay2 = state_at_seq(&ro_log2, ro_log2.last_seq().unwrap()).unwrap();
    let events2 = ro_log2.read_all(None, None).unwrap();
    let graph2 = CausalityGraph::build_from_events(&events2).unwrap();

    let fresh = graph2.why(urn_d, Some(&replay2.state)).unwrap();
    assert!(!fresh.is_stale);
    assert!(fresh.chain.is_empty());
    assert_eq!(
        graph2.describe_breakage_path(&fresh),
        format!("{} (fresh)", urn_d)
    );
}
