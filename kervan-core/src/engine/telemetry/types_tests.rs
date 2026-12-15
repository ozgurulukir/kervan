use super::*;

#[test]
fn test_usage_stats_default() {
    let stats = UsageStats::default();
    assert_eq!(stats.total_turns, 0);
    assert_eq!(stats.total_tokens, 0);
    assert_eq!(stats.total_cost_usd, 0.0);
    assert_eq!(stats.total_tools_called, 0);
    assert_eq!(stats.sessions_count, 0);
    assert_eq!(stats.files_modified, 0);
    assert_eq!(stats.avg_response_time_ms, 0.0);
    assert!(stats.most_used_tool.is_none());
    assert!(stats.first_recorded_at.is_none());
    assert!(stats.last_recorded_at.is_none());
    assert!(stats.ttft_ms_p50.is_none());
    assert_eq!(stats.ttft_sample_count, 0);
}

#[test]
fn test_tool_usage_stat_success_rate() {
    let stat = ToolUsageStat {
        tool_name: "Bash".to_string(),
        call_count: 10,
        success_count: 8,
        error_count: 2,
        avg_duration_ms: 150.0,
    };
    assert!((stat.success_rate() - 0.8).abs() < 0.001);

    let empty = ToolUsageStat::new("Test");
    assert!((empty.success_rate() - 1.0).abs() < 0.001);
}

#[test]
fn test_session_snapshot_duration() {
    let snap = SessionSnapshot {
        session_id: "s1".to_string(),
        start_time: 1000,
        end_time: Some(1500),
        turns: 10,
        tokens: 5000,
        cost: 0.05,
        tools_used: 20,
        files_changed: 3,
    };
    assert_eq!(snap.duration_secs(), Some(500));
}

#[test]
fn test_session_snapshot_no_end() {
    let snap = SessionSnapshot {
        session_id: "s1".to_string(),
        start_time: 1000,
        end_time: None,
        turns: 10,
        tokens: 5000,
        cost: 0.05,
        tools_used: 20,
        files_changed: 3,
    };
    assert_eq!(snap.duration_secs(), None);
}

#[test]
fn test_trend_up() {
    let trend = Trend::new("turns", 150.0, 100.0);
    assert_eq!(trend.direction, TrendDirection::Up);
    assert_eq!(trend.change_pct, Some(50.0));
    assert_eq!(trend.direction_symbol(), "↑");
}

#[test]
fn test_trend_down() {
    let trend = Trend::new("cost", 5.0, 10.0);
    assert_eq!(trend.direction, TrendDirection::Down);
    assert_eq!(trend.change_pct, Some(-50.0));
    assert_eq!(trend.direction_symbol(), "↓");
}

#[test]
fn test_trend_flat() {
    let trend = Trend::new("tools", 100.0, 98.0);
    assert_eq!(trend.direction, TrendDirection::Flat);
    assert_eq!(trend.direction_symbol(), "→");
}

#[test]
fn test_trend_from_zero_previous() {
    let trend = Trend::new("tokens", 50.0, 0.0);
    assert_eq!(trend.direction, TrendDirection::Up);
    assert_eq!(trend.change_pct, None);
}

#[test]
fn test_trend_from_zero_both() {
    let trend = Trend::new("cost", 0.0, 0.0);
    assert_eq!(trend.direction, TrendDirection::Flat);
    assert_eq!(trend.change_pct, None);
}

#[test]
fn test_trend_direction_display() {
    assert_eq!(TrendDirection::Up.to_string(), "↑");
    assert_eq!(TrendDirection::Down.to_string(), "↓");
    assert_eq!(TrendDirection::Flat.to_string(), "→");
}

#[test]
fn test_usage_stats_serialization() {
    let stats = UsageStats {
        total_turns: 42,
        total_tokens: 10000,
        total_cost_usd: 1.5,
        total_tools_called: 200,
        sessions_count: 5,
        files_modified: 15,
        avg_response_time_ms: 3200.5,
        most_used_tool: Some("Bash".to_string()),
        first_recorded_at: Some(1700000000),
        last_recorded_at: Some(1700086400),
        failed_turns: 0,
        aborted_turns: 0,
        promise_nudges_by_trigger: Default::default(),
        promise_nudge_retry_tool_calls: 0,
        turns_by_origin: Default::default(),
        tokens_by_origin: Default::default(),
        ttft_ms_p50: Some(120),
        ttft_ms_p90: Some(240),
        ttft_ms_p99: Some(300),
        ttft_sample_count: 5,
    };
    let json = serde_json::to_string(&stats).unwrap();
    let deserialized: UsageStats = serde_json::from_str(&json).unwrap();
    assert_eq!(deserialized.total_turns, 42);
    assert_eq!(deserialized.most_used_tool, Some("Bash".to_string()));
    assert_eq!(deserialized.ttft_ms_p50, Some(120));
    assert_eq!(deserialized.ttft_ms_p99, Some(300));
    assert_eq!(deserialized.ttft_sample_count, 5);
}

#[test]
fn test_daily_stats_serialization() {
    let stats = DailyStats {
        date: "2026-01-15".to_string(),
        turns: 20,
        tokens: 5000,
        cost: 0.75,
        tools: 80,
        sessions: 2,
    };
    let json = serde_json::to_string(&stats).unwrap();
    let deserialized: DailyStats = serde_json::from_str(&json).unwrap();
    assert_eq!(deserialized.date, "2026-01-15");
    assert_eq!(deserialized.turns, 20);
}
