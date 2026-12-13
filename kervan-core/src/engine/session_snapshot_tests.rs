use super::*;

fn row(id: &str, clients: usize) -> SessionSnapshot {
    SessionSnapshot {
        session_id: id.to_string(),
        kind: session_kind(id).to_string(),
        cwd: "/tmp/ws".to_string(),
        model: "test-model".to_string(),
        attached_clients: clients,
        turn_busy: id == "abc-web",
        last_active_at: "2026-11-30T00:00:00Z".to_string(),
        turn_started_at: None,
        last_progress_at: None,
        turn_stalled: false,
        tokens_in: Some(120),
        tokens_out: Some(45),
        cost_usd: Some(0.002),
        recent_tools: Vec::new(),
        current_tool: None,
        current_tool_elapsed_ms: None,
        tool_overdue: false,
    }
}

#[test]
fn session_kind_uses_the_id_the_daemon_constructs() {
    assert_eq!(session_kind("home"), "home");
    assert_eq!(session_kind("abc-web"), "web");
    assert_eq!(session_kind("abc-tui"), "tui");
    assert_eq!(session_kind("abc-mesh-cli"), "mesh-cli");
    assert_eq!(session_kind("team-t1-a0"), "team_agent");
    assert_eq!(session_kind("fixture-7"), "fixture");
    assert_eq!(session_kind("cron-abc123"), "cron");
    assert_eq!(session_kind("wake-abc123"), "wake");
    assert_eq!(session_kind("abc-cli"), "user");
}

#[test]
fn build_snapshot_aggregates_one_sample_of_each_row() {
    let started = Instant::now();
    let snapshot = build_snapshot(
        vec![row("abc-web", 2), row("home", 1)],
        2,
        3,
        PruneStats::default(),
        started,
    );
    assert_eq!(snapshot.live_sessions, 2);
    assert_eq!(snapshot.attached_clients, 3);
    assert_eq!(snapshot.sessions.len(), 2);
    assert_eq!(snapshot.sessions[0].kind, "web");
    assert!(snapshot.sessions[0].turn_busy);
    assert!(!snapshot.sessions[1].turn_busy);
    assert_eq!(snapshot.version, env!("CARGO_PKG_VERSION"));
}

#[test]
fn health_payload_never_carries_session_workspace_details() {
    let snapshot = build_snapshot(
        vec![row("abc-web", 2)],
        1,
        2,
        PruneStats::default(),
        Instant::now(),
    );
    let payload = health_payload(&snapshot);
    assert_eq!(payload["live_sessions"], serde_json::json!(1));
    assert_eq!(payload["attached_clients"], serde_json::json!(2));
    assert!(payload.get("sessions").is_none());
    assert!(payload.get("cwd").is_none());
    assert!(payload["version"].is_string());
    assert!(payload["uptime_s"].is_number());
    assert!(payload["process"].is_object());
    assert!(payload["recent_stalls"].is_array());
}

#[test]
fn merge_persisted_is_bounded_and_skips_live_sessions() {
    let live: HashSet<String> = ["abc-web".to_string()].into_iter().collect();
    let persisted: Vec<(String, String)> = (0..MAX_PERSISTED_SESSIONS + 5)
        .map(|i| (format!("old-{i}"), format!("/tmp/ws-{i}")))
        .chain(std::iter::once((
            "abc-web".to_string(),
            "/tmp/live".to_string(),
        )))
        .collect();
    let mut rows = vec![row("abc-web", 1)];
    let merge = merge_persisted(&mut rows, persisted, &live);
    assert_eq!(merge.total, MAX_PERSISTED_SESSIONS + 6);
    assert_eq!(merge.hidden, 6);
    assert_eq!(rows.len(), MAX_PERSISTED_SESSIONS);
    assert_eq!(rows[0].session_id, "abc-web");
    assert_eq!(rows[0].cwd, "/tmp/ws");
    assert_eq!(rows[1].session_id, "old-6");
    assert_eq!(rows.last().unwrap().session_id, "old-104");
    assert_eq!(rows[1].attached_clients, 0);
    assert!(rows[1].tokens_in.is_none());
}

#[test]
fn sessions_payload_reports_the_bound_and_new_fields() {
    let snapshot = build_snapshot(
        vec![row("home", 1)],
        1,
        1,
        PruneStats::default(),
        Instant::now(),
    );
    let payload = sessions_payload(&snapshot, MAX_PERSISTED_SESSIONS + 1, 1);
    assert_eq!(payload["truncated"], serde_json::json!(true));
    assert_eq!(payload["persisted_total"], serde_json::json!(101));
    assert_eq!(payload["persisted_hidden"], serde_json::json!(1));
    assert_eq!(
        payload["sessions"][0]["session_id"],
        serde_json::json!("home")
    );
    assert_eq!(payload["sessions"][0]["tokens_in"], serde_json::json!(120));
    assert_eq!(
        payload["sessions"][0]["turn_stalled"],
        serde_json::json!(false)
    );
}

#[test]
fn sessions_payload_names_the_tool_without_carrying_its_arguments() {
    let mut snapshot = build_snapshot(
        vec![row("abc-web", 1)],
        1,
        1,
        PruneStats::default(),
        Instant::now(),
    );
    let session = &mut snapshot.sessions[0];
    session.current_tool = Some("Bash".to_string());
    session.current_tool_elapsed_ms = Some(42_000);
    session.tool_overdue = true;
    session.recent_tools = vec!["Bash".to_string(), "Read".to_string()];

    let payload = sessions_payload(&snapshot, 1, 0);
    assert_eq!(
        payload["sessions"][0]["current_tool"],
        serde_json::json!("Bash")
    );
    assert_eq!(
        payload["sessions"][0]["current_tool_elapsed_ms"],
        serde_json::json!(42_000)
    );
    assert_eq!(
        payload["sessions"][0]["tool_overdue"],
        serde_json::json!(true)
    );
    assert_eq!(
        payload["sessions"][0]["recent_tools"][0],
        serde_json::json!("Bash")
    );
    assert!(!payload.to_string().contains("secret"));
}

#[test]
fn both_payloads_report_the_retention_counters() {
    let pruning = PruneStats {
        pruned_total: 3,
        last_batch: 1,
        last_prune_at: Some("2026-11-30T00:00:00+00:00".to_string()),
    };
    let snapshot = build_snapshot(vec![row("home", 1)], 1, 1, pruning, Instant::now());
    for payload in [health_payload(&snapshot), sessions_payload(&snapshot, 1, 0)] {
        assert_eq!(payload["pruned_total"], serde_json::json!(3));
        assert_eq!(
            payload["last_prune_at"],
            serde_json::json!("2026-11-30T00:00:00+00:00")
        );
    }
}

#[test]
fn a_never_run_retention_pass_reports_null_not_a_fake_zero() {
    let snapshot = build_snapshot(
        vec![row("home", 1)],
        1,
        1,
        PruneStats::default(),
        Instant::now(),
    );
    let payload = sessions_payload(&snapshot, 1, 0);
    assert_eq!(payload["pruned_total"], serde_json::json!(0));
    assert_eq!(payload["last_prune_at"], serde_json::Value::Null);
}

#[test]
fn sessions_payload_is_not_truncated_when_only_live_duplicates_were_dropped() {
    let snapshot = build_snapshot(
        vec![row("home", 1)],
        1,
        1,
        PruneStats::default(),
        Instant::now(),
    );
    let payload = sessions_payload(&snapshot, MAX_PERSISTED_SESSIONS + 1, 0);
    assert_eq!(payload["truncated"], serde_json::json!(false));
    assert_eq!(payload["persisted_hidden"], serde_json::json!(0));
}

#[tokio::test]
async fn health_sample_records_the_model_of_a_newly_stalled_session() {
    use chrono::Utc;
    use std::time::Duration;

    let dir = tempfile::tempdir().expect("tempdir");
    let registry = SessionRegistry::with_persistence_dir(dir.path().join("sessions"));
    registry.set_stall_threshold_secs(5);
    let (session, _) = registry
        .get_or_create("s-stalled", || {
            crate::engine::shared_session::tests::make_engine(dir.path().to_path_buf(), "s-stalled")
        })
        .await;
    {
        let mut engine = session.engine_write().await;
        engine.update_model("health-stall-model".to_string());
    }
    assert!(session.try_acquire_submitter(1).await);
    {
        // Seed a silence window in the past so the next sample crosses the
        // threshold without waiting on wall-clock time.
        let mut progress = session.progress.lock().unwrap_or_else(|e| e.into_inner());
        progress.begin_turn(Instant::now() - Duration::from_secs(30), Utc::now());
    }

    // `health` takes the include_sessions=false branch; `kervan diag` renders
    // the stall ring from this payload, so the model must survive it.
    let snapshot = sample(&registry, Instant::now(), false).await;
    assert_eq!(snapshot.stalled_sessions, 1);
    assert_eq!(snapshot.recent_stalls.len(), 1);
    assert_eq!(snapshot.recent_stalls[0].session_id, "s-stalled");
    assert_eq!(snapshot.recent_stalls[0].model, "health-stall-model");
    let payload = health_payload(&snapshot);
    assert_eq!(
        payload["recent_stalls"][0]["model"],
        serde_json::json!("health-stall-model")
    );
}

#[test]
fn both_payloads_carry_the_schedulers_block_for_an_empty_kit() {
    let snapshot = build_snapshot(
        vec![row("home", 1)],
        1,
        1,
        PruneStats::default(),
        Instant::now(),
    );
    for payload in [health_payload(&snapshot), sessions_payload(&snapshot, 1, 0)] {
        assert_eq!(
            payload["schedulers"],
            serde_json::json!({
                "cron": {
                    "jobs": 0,
                    "enabled": 0,
                    "in_flight": 0,
                    "last_fire_age_secs": null,
                },
                "wake": {
                    "fired_total": 0,
                    "skipped_total": 0,
                },
                "tasks": {
                    "running": 0,
                    "oldest_running_age_secs": null,
                },
                "teams": {
                    "running": 0,
                    "running_agents": 0,
                },
            })
        );
    }
}

#[test]
fn build_snapshot_with_carries_the_sampled_schedulers_block() {
    let snapshot = build_snapshot_with(
        vec![row("home", 1)],
        1,
        1,
        PruneStats::default(),
        Instant::now(),
        0,
        Vec::new(),
        sample_process_stats(),
        SchedulersSnapshot {
            cron: CronHealth {
                jobs: 3,
                enabled: 2,
                in_flight: 1,
                last_fire_age_secs: Some(120),
            },
            wake: WakeHealth {
                fired_total: 5,
                skipped_total: 2,
            },
            tasks: TaskHealth {
                running: 4,
                oldest_running_age_secs: Some(3600),
            },
            teams: TeamHealth {
                running: 1,
                running_agents: 3,
            },
        },
    );
    let payload = health_payload(&snapshot);
    assert_eq!(payload["schedulers"]["cron"]["jobs"], serde_json::json!(3));
    assert_eq!(
        payload["schedulers"]["cron"]["last_fire_age_secs"],
        serde_json::json!(120)
    );
    assert_eq!(
        payload["schedulers"]["wake"]["fired_total"],
        serde_json::json!(5)
    );
    assert_eq!(
        payload["schedulers"]["tasks"]["oldest_running_age_secs"],
        serde_json::json!(3600)
    );
    assert_eq!(
        payload["schedulers"]["teams"]["running_agents"],
        serde_json::json!(3)
    );
    assert_eq!(snapshot.schedulers.tasks.running, 4);
}
