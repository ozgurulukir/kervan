use super::collector::TelemetryCollector;
use std::path::PathBuf;
use tempfile::tempdir;

fn test_collector() -> (TelemetryCollector, tempfile::TempDir) {
    let dir = tempdir().unwrap();
    let path = dir.path().join("test_telemetry.db");
    (TelemetryCollector::with_path(&path).unwrap(), dir)
}

#[test]
fn test_new_collector_and_schema() {
    let (collector, _dir) = test_collector();
    let stats = collector.get_stats().unwrap();
    assert_eq!(stats.total_turns, 0);
    assert_eq!(stats.total_tokens, 0);
}

#[test]
fn test_record_turn() {
    let (collector, _dir) = test_collector();
    collector
        .record_turn(
            "session-1",
            100,
            50,
            0.002,
            1200,
            vec!["Bash".to_string(), "FileRead".to_string()],
        )
        .unwrap();

    let stats = collector.get_stats().unwrap();
    assert_eq!(stats.total_turns, 1);
    assert_eq!(stats.total_tokens, 150);
    assert_eq!(stats.total_cost_usd, 0.002);
    assert_eq!(stats.total_tools_called, 2);
}

#[test]
fn test_record_multiple_turns() {
    let (collector, _dir) = test_collector();
    collector
        .record_turn("s1", 100, 50, 0.001, 1000, vec!["Bash".to_string()])
        .unwrap();
    collector
        .record_turn("s1", 200, 100, 0.002, 1500, vec!["FileRead".to_string()])
        .unwrap();
    collector
        .record_turn(
            "s2",
            300,
            150,
            0.003,
            2000,
            vec!["Bash".to_string(), "Grep".to_string()],
        )
        .unwrap();

    let stats = collector.get_stats().unwrap();
    assert_eq!(stats.total_turns, 3);
    assert_eq!(stats.total_tokens, 900);
    assert_eq!(stats.total_tools_called, 4);
}

#[test]
fn test_disabled_by_default_is_on() {
    let (collector, _dir) = test_collector();
    assert!(collector.is_enabled(), "collectors start enabled");
}

#[test]
fn test_disabled_collector_drops_events() {
    let (collector, _dir) = test_collector();
    collector.set_enabled(false);
    assert!(!collector.is_enabled());

    collector
        .record_turn("s1", 100, 50, 0.001, 1000, vec!["Bash".to_string()])
        .unwrap();
    collector
        .record_session("s1", 0, 10, 1, 150, 0.001, 1, 0)
        .unwrap();

    let stats = collector.get_stats().unwrap();
    assert_eq!(stats.total_turns, 0, "disabled collector must not record");

    collector.set_enabled(true);
    collector
        .record_turn("s1", 10, 5, 0.0001, 100, vec![])
        .unwrap();
    let stats = collector.get_stats().unwrap();
    assert_eq!(stats.total_turns, 1);
}

#[test]
fn test_record_session() {
    let (collector, _dir) = test_collector();
    collector
        .record_session("session-abc", 1700000000, 1700003600, 10, 5000, 0.05, 20, 5)
        .unwrap();

    let sessions = collector.get_sessions(10).unwrap();
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0].session_id, "session-abc");
    assert_eq!(sessions[0].turns, 10);
    assert_eq!(sessions[0].tokens, 5000);
    assert_eq!(sessions[0].cost, 0.05);
    assert_eq!(sessions[0].tools_used, 20);
    assert_eq!(sessions[0].files_changed, 5);
}

#[test]
fn test_session_upsert() {
    let (collector, _dir) = test_collector();
    collector
        .record_session("s-1", 1000, 2000, 5, 100, 0.01, 10, 2)
        .unwrap();
    collector
        .record_session("s-1", 1000, 3000, 10, 200, 0.02, 20, 4)
        .unwrap();

    let sessions = collector.get_sessions(10).unwrap();
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0].turns, 10);
    assert_eq!(sessions[0].tokens, 200);
    assert_eq!(sessions[0].end_time, Some(3000));
}

#[test]
fn test_get_tool_usage() {
    let (collector, _dir) = test_collector();
    collector
        .record_turn("s1", 10, 5, 0.001, 500, vec!["Bash".to_string()])
        .unwrap();
    collector
        .record_turn(
            "s1",
            10,
            5,
            0.001,
            500,
            vec!["Bash".to_string(), "FileRead".to_string()],
        )
        .unwrap();
    collector
        .record_turn("s2", 10, 5, 0.001, 500, vec!["Grep".to_string()])
        .unwrap();

    let tool_stats = collector.get_tool_usage().unwrap();
    assert_eq!(tool_stats.len(), 3);
    assert_eq!(tool_stats[0].tool_name, "Bash");
    assert_eq!(tool_stats[0].call_count, 2);
}

#[test]
fn test_get_daily_stats() {
    let (collector, _dir) = test_collector();
    collector
        .record_turn("s1", 100, 50, 0.001, 1000, vec!["Bash".to_string()])
        .unwrap();

    let daily = collector.get_daily_stats(30).unwrap();
    assert!(!daily.is_empty());
    let today_stats = daily.last().unwrap();
    let today_str = chrono::Utc::now().format("%Y-%m-%d").to_string();
    assert_eq!(today_stats.date, today_str);
    assert_eq!(today_stats.turns, 1);
    assert_eq!(today_stats.tokens, 150);
    assert_eq!(today_stats.tools, 1);
}

#[test]
fn test_get_sessions_limit() {
    let (collector, _dir) = test_collector();
    for i in 0..5 {
        collector
            .record_session(
                &format!("sess-{}", i),
                1000 + i * 100,
                2000 + i * 100,
                10,
                100,
                0.01,
                5,
                1,
            )
            .unwrap();
    }

    let all = collector.get_sessions(10).unwrap();
    assert_eq!(all.len(), 5);

    let limited = collector.get_sessions(2).unwrap();
    assert_eq!(limited.len(), 2);
}

#[test]
fn test_stats_most_used_tool() {
    let (collector, _dir) = test_collector();
    collector
        .record_turn(
            "s1",
            10,
            5,
            0.001,
            500,
            vec!["FileRead".to_string(), "FileRead".to_string()],
        )
        .unwrap();
    collector
        .record_turn("s1", 10, 5, 0.001, 500, vec!["Bash".to_string()])
        .unwrap();
    collector
        .record_turn("s2", 10, 5, 0.001, 500, vec!["FileRead".to_string()])
        .unwrap();

    let stats = collector.get_stats().unwrap();
    assert_eq!(stats.most_used_tool, Some("FileRead".to_string()));
    assert_eq!(stats.total_tools_called, 4);
}

#[test]
fn test_with_path_rejects_empty_sentinel() {
    let err = TelemetryCollector::with_path(&PathBuf::new())
        .err()
        .expect("empty path must fail closed");
    assert!(err.contains("empty"), "got: {err}");
}

#[test]
fn test_shell_usage_schema_present() {
    let (collector, _dir) = test_collector();
    let conn = rusqlite::Connection::open(collector.db_path()).unwrap();
    let count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='shell_usage'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(count, 1, "shell_usage table must exist after init");
}
