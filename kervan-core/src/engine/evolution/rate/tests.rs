use super::super::{
    EvolutionEngine, Trajectory, TrajectoryAction, TrajectoryOutcome, TRAJECTORY_FILE,
};
use super::EvolutionError;
use crate::engine::evolution::TrajectoryRating;

fn test_engine() -> (EvolutionEngine, std::path::PathBuf) {
    let base = std::env::temp_dir().join(format!("kervan-evo-rate-{}", uuid::Uuid::new_v4()));
    (EvolutionEngine::with_base_dir(base.clone()), base)
}

fn rated_traj(prompt: &str, session_id: Option<&str>) -> Trajectory {
    Trajectory {
        id: uuid::Uuid::new_v4().to_string(),
        timestamp: chrono::Utc::now().to_rfc3339(),
        cwd: "/tmp".to_string(),
        user_prompt: prompt.to_string(),
        assistant_actions: vec![TrajectoryAction {
            tool_name: "Bash".to_string(),
            input_summary: "echo hi".to_string(),
            output_summary: "ok".to_string(),
            is_error: false,
        }],
        outcome: TrajectoryOutcome::Aborted,
        tool_count: 1,
        duration_ms: 42,
        user_rating: None,
        schema_version: super::super::TRAJECTORY_SCHEMA_VERSION,
        agent_label: None,
        parent_turn_id: None,
        session_id: session_id.map(str::to_string),
        team_id: None,
        task_id: None,
    }
}

/// (#1052) A scoped rating stamps only the caller's session turn,
/// even when another session wrote later.
#[tokio::test]
async fn rate_scopes_to_caller_session() {
    let (engine, base) = test_engine();

    let a1 = rated_traj("session A turn", Some("session-a"));
    let a1_id = a1.id.clone();
    let b1 = rated_traj("session B turn", Some("session-b"));
    let b1_id = b1.id.clone();
    engine.record_trajectory(a1).await;
    engine.record_trajectory(b1).await;

    let rated = engine
        .rate_last_trajectory(Some("session-a"), TrajectoryRating::Good)
        .await
        .unwrap();
    assert_eq!(rated.id, a1_id);
    assert_eq!(rated.session_id.as_deref(), Some("session-a"));

    let content = std::fs::read_to_string(base.join(TRAJECTORY_FILE)).unwrap();
    let by_id: std::collections::HashMap<String, Trajectory> = content
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| {
            let t: Trajectory = serde_json::from_str(l).unwrap();
            (t.id.clone(), t)
        })
        .collect();
    assert!(matches!(
        by_id[&a1_id].user_rating,
        Some(TrajectoryRating::Good)
    ));
    assert!(by_id[&b1_id].user_rating.is_none());
    let _ = std::fs::remove_dir_all(base);
}

/// (#1052) Scoped rating against an empty store is a typed error
/// naming the session, never a silent success.
#[tokio::test]
async fn rate_scoped_empty_store_errors() {
    let (engine, base) = test_engine();
    let err = engine
        .rate_last_trajectory(Some("session-a"), TrajectoryRating::Good)
        .await
        .unwrap_err();
    assert!(matches!(err, EvolutionError::NoTrajectoryForSession(_)));
    assert!(
        err.to_string()
            .contains("no trajectory to rate in this session"),
        "unexpected error text: {err}"
    );
    let _ = std::fs::remove_dir_all(base);
}

/// (#1052) Unscoped rating against an empty store errors too.
#[tokio::test]
async fn rate_unscoped_empty_store_errors() {
    let (engine, base) = test_engine();
    let err = engine
        .rate_last_trajectory(None, TrajectoryRating::Good)
        .await
        .unwrap_err();
    assert!(matches!(err, EvolutionError::EmptyStore));
    let _ = std::fs::remove_dir_all(base);
}

/// (#1052) A store that cannot be read surfaces as an error, not a
/// logged-and-lost rating. The store path is replaced with a
/// directory so the read fails deterministically.
#[tokio::test]
async fn rate_unreadable_store_surfaces() {
    let (engine, base) = test_engine();
    engine
        .record_trajectory(rated_traj("doomed rating", None))
        .await;
    let traj_path = base.join(TRAJECTORY_FILE);
    std::fs::remove_file(&traj_path).unwrap();
    std::fs::create_dir(&traj_path).unwrap();

    let err = engine
        .rate_last_trajectory(None, TrajectoryRating::Good)
        .await
        .unwrap_err();
    assert!(
        matches!(err, EvolutionError::Io(_)),
        "unexpected error: {err}"
    );
    let _ = std::fs::remove_dir_all(base);
}

/// (#1071) A scoped rating against a store whose lines are all
/// unparseable reports the corrupt store, not "nothing has
/// completed in this session yet".
#[tokio::test]
async fn rate_scoped_corrupt_store_is_unparsable_not_scoped_miss() {
    let (engine, base) = test_engine();
    std::fs::create_dir_all(&base).unwrap();
    std::fs::write(
        base.join(TRAJECTORY_FILE),
        "not json at all\n{\"also\":\"broken\"}\n",
    )
    .unwrap();

    let err = engine
        .rate_last_trajectory(Some("session-a"), TrajectoryRating::Good)
        .await
        .unwrap_err();
    assert!(
        matches!(err, EvolutionError::UnparsableStore),
        "unexpected error: {err}"
    );
    let _ = std::fs::remove_dir_all(base);
}

/// (#1073) A rating racing concurrent appends loses neither side:
/// the rated line keeps its rating and every appended trajectory
/// survives in the store.
#[tokio::test]
async fn rate_concurrent_with_append_loses_no_update() {
    let (engine, base) = test_engine();
    let target = rated_traj("rate me", Some("session-a"));
    let target_id = target.id.clone();
    engine.record_trajectory(target).await;

    let mut appended_ids = Vec::new();
    let mut appends = Vec::new();
    for i in 0..4 {
        let t = rated_traj(&format!("append {i}"), Some("session-b"));
        appended_ids.push(t.id.clone());
        let engine_ref = &engine;
        appends.push(async move { engine_ref.record_trajectory(t).await });
    }
    let (rated, _) = tokio::join!(
        engine.rate_last_trajectory(Some("session-a"), TrajectoryRating::Good),
        futures::future::join_all(appends),
    );
    let rated = rated.unwrap();
    assert_eq!(rated.id, target_id);

    let content = std::fs::read_to_string(base.join(TRAJECTORY_FILE)).unwrap();
    let stored: Vec<Trajectory> = content
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    let target = stored.iter().find(|t| t.id == target_id).unwrap();
    assert!(matches!(target.user_rating, Some(TrajectoryRating::Good)));
    for id in &appended_ids {
        assert!(stored.iter().any(|t| &t.id == id), "lost append {id}");
    }
    let _ = std::fs::remove_dir_all(base);
}
