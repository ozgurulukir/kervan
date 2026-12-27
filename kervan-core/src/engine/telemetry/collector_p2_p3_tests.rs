use rusqlite::Connection;
use tempfile::tempdir;

use super::collector::TelemetryCollector;
use super::retention::TelemetryRetentionPolicy;
use super::types::{ToolCallRecord, TurnOrigin, TurnOutcome};
use crate::engine::tool_health::{ToolHealthTracker, ToolStatus};
use crate::tools::execution_result::ToolExecutionKind;

const PLANTED_KEY: &str = "sk-abcdefghij0123456789ABCDEF";

#[test]
fn pre_migration_db_migrates_cleanly_and_preserves_legacy_rows() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("legacy_telemetry.db");
    {
        let conn = Connection::open(&db_path).unwrap();
        conn.execute_batch(
            "CREATE TABLE turns (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                session_id TEXT NOT NULL,
                timestamp INTEGER NOT NULL,
                tokens_in INTEGER NOT NULL DEFAULT 0,
                tokens_out INTEGER NOT NULL DEFAULT 0,
                cost_usd REAL NOT NULL DEFAULT 0.0,
                response_time_ms INTEGER NOT NULL DEFAULT 0,
                tools_used TEXT NOT NULL DEFAULT '[]'
            );
            INSERT INTO turns (session_id, timestamp, tokens_in, tokens_out, cost_usd, response_time_ms, tools_used)
            VALUES ('old-sess', 1700000000, 10, 5, 0.001, 100, '[\"Bash\"]');",
        )
        .unwrap();
    }

    let collector = TelemetryCollector::with_path(&db_path).unwrap();
    let stats = collector.get_stats().unwrap();
    assert_eq!(stats.total_turns, 1);
    assert_eq!(stats.failed_turns, 0);

    collector
        .record_turn_detailed(
            "new-sess",
            40,
            20,
            0.01,
            250,
            TurnOutcome::Failed,
            Some("provider_error"),
            "claude-sonnet-4-5",
            vec![ToolCallRecord {
                tool_name: "FileWrite".to_string(),
                duration_ms: 12,
                success: false,
                permission_decision: "deny".to_string(),
                timed_out: false,
                kind: ToolExecutionKind::Normal,
            }],
        )
        .unwrap();

    let stats_after = collector.get_stats().unwrap();
    assert_eq!(stats_after.total_turns, 2);
    assert_eq!(stats_after.failed_turns, 1);

    let tool_usage = collector.get_tool_usage().unwrap();
    let fw = tool_usage
        .iter()
        .find(|t| t.tool_name == "FileWrite")
        .unwrap();
    assert_eq!(fw.call_count, 1);
    assert_eq!(fw.error_count, 1);
    assert_eq!(fw.avg_duration_ms, 12.0);
}

#[test]
fn tool_health_persists_across_restarts_and_emits_events() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("health_telemetry.db");

    {
        let collector = TelemetryCollector::with_path(&db_path).unwrap();
        let tracker = ToolHealthTracker::new();
        for _ in 0..3 {
            tracker.record_failure_with_kind("Bash", &format!("timeout using {PLANTED_KEY}"), true);
        }
        collector
            .save_tool_health(&tracker.export_records())
            .unwrap();
    }

    let collector2 = TelemetryCollector::with_path(&db_path).unwrap();
    let tracker2 = ToolHealthTracker::new();
    tracker2.load_records(collector2.load_tool_health().unwrap());

    let snap = tracker2.snapshot();
    assert_eq!(snap.tools.len(), 1);
    let bash = &snap.tools[0];
    assert_eq!(bash.status, ToolStatus::Degraded);
    assert_eq!(bash.timeout_count, 3);
    assert!(!bash.recent_failures[0].contains(PLANTED_KEY));
    assert!(bash.recent_failures[0].contains("[REDACTED_SECRET]"));

    let page = collector2.query_events(Some(10), None, None).unwrap();
    assert_eq!(page.events.len(), 1);
    assert_eq!(page.events[0].kind, "tool_health");
    assert_eq!(page.events[0].tool_status.as_deref(), Some("Degraded"));
    let detail = page.events[0].detail.as_deref().unwrap();
    assert!(!detail.contains(PLANTED_KEY));
}

#[test]
fn historical_bash_row_is_pruned_on_save_and_not_recounted_on_restart() {
    // A pre-canonical DB holds both a `Bash` row and a `Shell` row. The
    // tracker merges them at load; the save must delete the stale `Bash`
    // row, otherwise every restart re-merges (and re-counts) it.
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("alias_merge_telemetry.db");

    {
        // Create the schema, then seed the two legacy rows directly.
        let _collector = TelemetryCollector::with_path(&db_path).unwrap();
        let conn = Connection::open(&db_path).unwrap();
        let now = "2026-12-01T00:00:00+00:00";
        for (name, total, failures, status, consecutive) in [
            ("Bash", 459_i64, 48_i64, "Degraded", 2_i64),
            ("Shell", 10_560_i64, 428_i64, "Healthy", 1_i64),
        ] {
            conn.execute(
                "INSERT INTO tool_health_state (
                    tool_name, total_calls, success_count, failure_count, timeout_count,
                    recent_failures, status, consecutive_failures, last_status_change, updated_at
                 ) VALUES (?1, ?2, ?3, ?4, 0, '[]', ?5, ?6, ?7, 1700000000)",
                rusqlite::params![
                    name,
                    total,
                    total - failures,
                    failures,
                    status,
                    consecutive,
                    now
                ],
            )
            .unwrap();
        }
    }

    let merged_total = 459_u64 + 10_560;
    for restart in 0..2 {
        let collector = TelemetryCollector::with_path(&db_path).unwrap();
        let loaded = collector.load_tool_health().unwrap();
        let tracker = ToolHealthTracker::new();
        tracker.load_records(loaded);
        let records = tracker.export_records();
        assert_eq!(records.len(), 1, "restart {restart}: one merged record");
        assert_eq!(records[0].tool_name, "Shell");
        assert_eq!(
            records[0].total_calls, merged_total,
            "restart {restart}: historical Bash counts must not be re-added"
        );
        assert_eq!(records[0].failure_count, 48 + 428);
        collector.save_tool_health(&records).unwrap();
    }

    let collector = TelemetryCollector::with_path(&db_path).unwrap();
    let loaded = collector.load_tool_health().unwrap();
    assert_eq!(
        loaded.len(),
        1,
        "the stale Bash row must be gone from the DB"
    );
    assert_eq!(loaded[0].tool_name, "Shell");
    assert_eq!(loaded[0].total_calls, merged_total);
}

#[test]
fn retention_prunes_excess_rows_and_events_cursor_survives_malformed_input() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("retention_telemetry.db");
    let collector = TelemetryCollector::with_path(&db_path).unwrap();
    collector.set_retention_policy(TelemetryRetentionPolicy::new(100, 90));

    for i in 0..115 {
        collector
            .record_turn_detailed(
                &format!("sess-{i}"),
                10,
                5,
                0.001,
                50,
                TurnOutcome::Completed,
                None,
                "gpt-4o",
                vec![],
            )
            .unwrap();
    }

    let removed = collector.prune_now().unwrap();
    assert!(removed >= 15);
    assert_eq!(collector.get_stats().unwrap().total_turns, 100);

    // Bounded pagination + malformed cursor survival (no panic, clean Err).
    let page1 = collector.query_events(Some(3), None, None).unwrap();
    assert_eq!(page1.events.len(), 3);
    assert!(page1.has_more);
    let cursor = page1.next_cursor.expect("cursor present");
    let page2 = collector
        .query_events(Some(3), Some(&cursor), None)
        .unwrap();
    assert_eq!(page2.events.len(), 3);
    assert_ne!(page1.events[0].id, page2.events[0].id);

    assert!(collector
        .query_events(Some(5), Some("not-a-valid-cursor"), None)
        .is_err());
    assert!(collector
        .query_events(Some(5), Some("1:9:1"), None)
        .is_err());
    assert!(collector
        .query_events(Some(5), Some("-1:0:1"), None)
        .is_err());

    // Regression (#800): many rows within the exact same 1s timestamp must all
    // be reachable via cursor pagination with `--count 2` (greater than limit*2).
    let same_ts = chrono::Utc::now().timestamp() + 10;
    {
        let conn = rusqlite::Connection::open(collector.db_path()).unwrap();
        for idx in 0..9 {
            conn.execute(
                "INSERT INTO turns (session_id, timestamp, tokens_in, tokens_out, cost_usd, response_time_ms, tools_used, outcome, error_code, model, tool_calls)
                 VALUES ('same-ts', ?1, 1, 1, 0.0, 5, '[]', 'completed', ?2, 'm', '[]')",
                rusqlite::params![same_ts, format!("row-{idx}")],
            )
            .unwrap();
        }
    }
    let mut seen_same_ts = Vec::new();
    let mut cur: Option<String> = None;
    loop {
        let page = collector
            .query_events(Some(2), cur.as_deref(), Some(same_ts))
            .unwrap();
        seen_same_ts.extend(page.events.iter().filter_map(|e| e.error_code.clone()));
        if !page.has_more {
            break;
        }
        cur = page.next_cursor;
    }
    assert_eq!(seen_same_ts.len(), 9);
}

#[test]
fn telemetry_events_scrub_planted_secrets_from_all_fields() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("dlp_telemetry.db");
    let collector = TelemetryCollector::with_path(&db_path).unwrap();
    collector
        .record_turn_detailed(
            &format!("sess-{PLANTED_KEY}"),
            10,
            5,
            0.0,
            10,
            TurnOutcome::Failed,
            Some(&format!("bad-key:{PLANTED_KEY}")),
            "mock-model",
            vec![],
        )
        .unwrap();

    let page = collector.query_events(Some(10), None, None).unwrap();
    let payload = serde_json::to_string(&page).unwrap();
    assert!(!payload.contains(PLANTED_KEY), "secret leaked: {payload}");
    assert!(payload.contains("[REDACTED_SECRET]"));
}

#[test]
fn aborted_blocked_and_refused_are_excluded_from_tool_usage() {
    let dir = tempdir().unwrap();
    let collector = TelemetryCollector::with_path(&dir.path().join("usage.db")).unwrap();
    let call = |kind| ToolCallRecord {
        tool_name: "Shell".into(),
        duration_ms: 10,
        success: false,
        permission_decision: "allow".into(),
        timed_out: false,
        kind,
    };
    collector
        .record_turn_detailed(
            "sess-usage",
            10,
            5,
            0.0,
            30,
            TurnOutcome::Aborted,
            Some("aborted"),
            "mock-model",
            vec![
                call(ToolExecutionKind::Normal),
                call(ToolExecutionKind::Aborted),
                call(ToolExecutionKind::Blocked),
                call(ToolExecutionKind::Refused),
            ],
        )
        .unwrap();

    let usage = collector.get_tool_usage().unwrap();
    let stat = usage
        .iter()
        .find(|s| s.tool_name == "Shell")
        .expect("Shell usage row must exist");
    assert_eq!(stat.call_count, 1);
    assert_eq!(stat.error_count, 1);
    assert_eq!(stat.success_count, 0);
}

/// (#1106) Origin attribution: stats split turns/tokens by origin
/// (NULL-origin ordinary turns excluded), events carry the origin,
/// and a pre-origin DB migrates without backfilling.
#[test]
fn origin_splits_stats_and_events() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("origin_telemetry.db");
    // Pre-#1106 shape: no origin column. Migration must add it NULL.
    {
        let conn = Connection::open(&db_path).unwrap();
        conn.execute_batch(
            "CREATE TABLE turns (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                session_id TEXT NOT NULL,
                timestamp INTEGER NOT NULL,
                tokens_in INTEGER NOT NULL DEFAULT 0,
                tokens_out INTEGER NOT NULL DEFAULT 0,
                cost_usd REAL NOT NULL DEFAULT 0.0,
                response_time_ms INTEGER NOT NULL DEFAULT 0,
                tools_used TEXT NOT NULL DEFAULT '[]'
            );
            INSERT INTO turns (session_id, timestamp, tokens_in, tokens_out, cost_usd, response_time_ms, tools_used)
            VALUES ('legacy', 1700000000, 10, 5, 0.001, 100, '[]');",
        )
        .unwrap();
    }
    let collector = TelemetryCollector::with_path(&db_path).unwrap();

    let record = |session: &str, origin: Option<TurnOrigin>, tin: u64, tout: u64| {
        collector
            .record_turn_detailed_with_nudge(
                session,
                tin,
                tout,
                0.001,
                100,
                TurnOutcome::Completed,
                None,
                "mock-model",
                vec![],
                None,
                origin,
            )
            .unwrap();
    };
    record("cron-a", Some(TurnOrigin::Cron), 100, 50);
    record("cron-b", Some(TurnOrigin::Cron), 10, 5);
    record("wake-a", Some(TurnOrigin::Wake), 20, 10);
    record("home", None, 1000, 500);

    let stats = collector.get_stats().unwrap();
    // 1 legacy + 4 new turns; only the 3 attributed ones split out.
    assert_eq!(stats.total_turns, 5);
    assert_eq!(stats.turns_by_origin.get("cron"), Some(&2));
    assert_eq!(stats.turns_by_origin.get("wake"), Some(&1));
    assert_eq!(stats.tokens_by_origin.get("cron"), Some(&165));
    assert_eq!(stats.tokens_by_origin.get("wake"), Some(&30));
    assert!(!stats.turns_by_origin.contains_key("user"));

    let page = collector.query_events(Some(10), None, None).unwrap();
    let by_session: std::collections::HashMap<&str, Option<&str>> = page
        .events
        .iter()
        .filter(|e| e.kind == "turn")
        .filter_map(|e| e.session_id.as_deref().map(|s| (s, e.origin.as_deref())))
        .collect();
    assert_eq!(by_session.get("cron-a"), Some(&Some("cron")));
    assert_eq!(by_session.get("wake-a"), Some(&Some("wake")));
    assert_eq!(by_session.get("home"), Some(&None));
    assert_eq!(by_session.get("legacy"), Some(&None));
}

/// (#1167) Legacy rows get attempts = 1 and NULL TTFT through the idempotent
/// migration; reopening the DB applies it a second time cleanly.
#[test]
fn ttft_and_attempts_migrate_legacy_rows_and_reopen_cleanly() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("ttft_legacy.db");
    {
        let conn = Connection::open(&db_path).unwrap();
        conn.execute_batch(
            "CREATE TABLE turns (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                session_id TEXT NOT NULL,
                timestamp INTEGER NOT NULL,
                tokens_in INTEGER NOT NULL DEFAULT 0,
                tokens_out INTEGER NOT NULL DEFAULT 0,
                cost_usd REAL NOT NULL DEFAULT 0.0,
                response_time_ms INTEGER NOT NULL DEFAULT 0,
                tools_used TEXT NOT NULL DEFAULT '[]'
            );
            INSERT INTO turns (session_id, timestamp, tokens_in, tokens_out, cost_usd, response_time_ms, tools_used)
            VALUES ('legacy', 1700000000, 10, 5, 0.001, 100, '[]');",
        )
        .unwrap();
    }
    let collector = TelemetryCollector::with_path(&db_path).unwrap();
    let page = collector.query_events(Some(10), None, None).unwrap();
    let legacy = page.events.first().expect("legacy row preserved");
    assert_eq!(legacy.attempts, Some(1), "legacy rows default to 1 attempt");
    assert_eq!(legacy.first_token_ms, None, "legacy rows have no TTFT");
    assert_eq!(legacy.outcome.as_deref(), Some("completed"));
    let stats = collector.get_stats().unwrap();
    assert_eq!(stats.ttft_sample_count, 0);
    assert!(
        stats.ttft_ms_p50.is_none() && stats.ttft_ms_p90.is_none() && stats.ttft_ms_p99.is_none()
    );
    drop(collector);
    // Reopen: migration must be idempotent (columns already exist).
    let reopened = TelemetryCollector::with_path(&db_path).unwrap();
    assert_eq!(
        reopened
            .query_events(Some(10), None, None)
            .unwrap()
            .events
            .len(),
        1
    );
}

/// (#1167) Percentiles aggregate only non-null first_token_ms rows in the
/// requested window via nearest-rank; attempts round-trip on turn rows.
#[test]
fn ttft_percentiles_attempts_and_since_window() {
    use super::types::TurnMetrics;
    let dir = tempdir().unwrap();
    let collector = TelemetryCollector::with_path(&dir.path().join("ttft.db")).unwrap();
    let metrics = |first_token_ms, attempts| TurnMetrics {
        first_token_ms,
        attempts,
    };
    for (session, ft, attempts) in [
        ("old", Some(10), 1),
        ("a", Some(100), 1),
        ("b", Some(200), 2),
        ("c", Some(300), 3),
        ("d", Some(400), 1),
        ("e", Some(500), 1),
        ("no-token", None, 4),
    ] {
        collector
            .record_turn_detailed_with_metrics(
                session,
                10,
                5,
                0.0,
                100,
                TurnOutcome::Completed,
                None,
                "mock-model",
                vec![],
                None,
                None,
                metrics(ft, attempts),
            )
            .unwrap();
    }
    // Move 'old' before the window cutoff (timestamp 2000).
    let conn = Connection::open(dir.path().join("ttft.db")).unwrap();
    conn.execute(
        "UPDATE turns SET timestamp = 1000 WHERE session_id = 'old'",
        [],
    )
    .unwrap();
    drop(conn);

    let stats = collector.get_stats_since(Some(2000)).unwrap();
    assert_eq!(stats.total_turns, 6, "old row excluded by since filter");
    assert_eq!(stats.ttft_sample_count, 5, "NULL first_token_ms excluded");
    assert_eq!(stats.ttft_ms_p50, Some(300));
    assert_eq!(stats.ttft_ms_p90, Some(500));
    assert_eq!(stats.ttft_ms_p99, Some(500));

    let page = collector.query_events(Some(20), None, None).unwrap();
    let attempts: std::collections::HashMap<&str, Option<u64>> = page
        .events
        .iter()
        .filter(|e| e.kind == "turn")
        .filter_map(|e| e.session_id.as_deref().map(|s| (s, e.attempts)))
        .collect();
    assert_eq!(attempts.get("c"), Some(&Some(3)));
    assert_eq!(attempts.get("no-token"), Some(&Some(4)));
    let no_token = page
        .events
        .iter()
        .find(|e| e.session_id.as_deref() == Some("no-token"))
        .unwrap();
    assert_eq!(no_token.first_token_ms, None);
}
