//! #1186 terminal-state regression pins (companion to `executor.rs`).

use super::*;
use crate::api::protocol::ApiClientConfig;
use crate::engine::team::scheduler::{DagScheduler, NodeStatus};

fn make_executor() -> TeamExecutor {
    TeamExecutor::new(
        Arc::new(UnifiedClient::new_anthropic(ApiClientConfig {
            api_key: "test-key".to_string(),
            base_url: None,
            max_retries: None,
            api_path: None,
        })),
        vec![],
        std::env::temp_dir(),
        "test-model".to_string(),
        crate::engine::kit::HeadlessEngineKit::for_test(),
    )
    .with_telemetry_emit(false)
}

fn dag_team() -> AgentTeam {
    let mut team = AgentTeam::new("panicking-dag", "panic regression").with_mode(TeamMode::Dag);
    team.agents.push(SubAgent::new("root", "root"));
    team.agents
        .push(SubAgent::new("child", "child").with_dependency("root"));
    team
}

#[tokio::test]
async fn join_error_marks_node_and_agent_failed_and_skips_dependents() {
    // A real JoinError id from a panicking JoinSet task — the same id the
    // live DAG loop keys its task→agent map on (#1226 review).
    let mut joinset = tokio::task::JoinSet::new();
    let task_id = joinset.spawn(async { panic!("boom") }).id().to_string();
    let err = joinset
        .join_next()
        .await
        .expect("one task")
        .expect_err("panicked task");
    assert!(err.is_panic());
    let mut task_agents = std::collections::HashMap::new();
    task_agents.insert(task_id, "root".to_string());
    let failed_id = failed_agent_for(&mut task_agents, &err);
    assert_eq!(failed_id, "root");
    assert!(task_agents.is_empty(), "the failed slot must be released");

    let reason = format!("DAG task panicked: {err}");
    let (event_tx, mut event_rx) = tokio::sync::broadcast::channel(16);
    let executor = make_executor().with_event_sender(event_tx);
    let mut team = dag_team();
    let mut scheduler = DagScheduler::from_team(&team).expect("valid dag");
    scheduler.build().expect("build");
    mark_dag_join_failed(
        &executor,
        "team-x",
        &mut team,
        &mut scheduler,
        &failed_id,
        &reason,
    );
    assert!(
        matches!(
            event_rx.try_recv(),
            Ok(TeamEvent::AgentCompleted { agent_id, success: false, .. })
                if agent_id == "root"
        ),
        "the panicked agent must emit a terminal event"
    );

    assert_eq!(
        scheduler.get_node("root").map(|n| n.status.clone()),
        Some(NodeStatus::Failed)
    );
    assert_eq!(
        scheduler.get_node("child").map(|n| n.status.clone()),
        Some(NodeStatus::Skipped)
    );
    assert!(team
        .agents
        .iter()
        .any(|a| a.id == "root" && a.status == SubAgentStatus::Failed));
    assert!(team
        .agents
        .iter()
        .any(|a| a.id == "child" && a.status == SubAgentStatus::Skipped));
    assert!(scheduler.is_complete(), "no parallel slot may leak");
}

#[tokio::test]
async fn terminal_close_evicts_oldest_terminal_snapshot() {
    let executor = make_executor();
    let mut stored = Vec::new();
    for i in 0..super::MAX_RETAINED_TERMINAL_TEAMS {
        let mut team = AgentTeam::new(format!("team-{i:03}"), "seed");
        team.status = TeamStatus::Completed;
        team.created_at = format!("2026-01-01T00:{i:02}:00Z");
        executor.persist_team_snapshot(&team).await;
        stored.push(team);
    }
    let mut newest = stored.pop().expect("seed");
    newest.id = "team-new".to_string();
    newest.created_at = "2026-02-01T00:00:00Z".to_string();
    executor.close_team(&mut newest, None).await;

    assert!(
        executor.get_team_status("team-000").await.is_none(),
        "oldest terminal entry must be evicted through remove_team"
    );
    assert!(executor.get_team_status("team-new").await.is_some());
    assert_eq!(
        executor.list_teams().await.len(),
        super::MAX_RETAINED_TERMINAL_TEAMS
    );
}
