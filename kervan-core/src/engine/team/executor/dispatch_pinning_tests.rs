//! Dispatch-seam pinning tests for `TeamExecutor` (#958): per-mode
//! preamble-failure close behavior and DAG pool-before-preamble
//! ordering. Split into a submodule companion so the allowlist-pinned
//! `executor.rs` grows only by the module decl below (file-length
//! ratchet); the inline `team_budget_tests` module keeps the
//! budget-skip pins.

use super::*;
use crate::api::protocol::ApiClientConfig;

fn make_api_client() -> Arc<UnifiedClient> {
    Arc::new(UnifiedClient::new_anthropic(ApiClientConfig {
        api_key: "test-key".to_string(),
        base_url: None,
        max_retries: None,
        api_path: None,
    }))
}

/// #958 dispatch-seam pinning: a preamble failure (worktree
/// isolation on a non-git cwd) must close the team identically in
/// every mode — `close_team` + early return, agents still
/// `Pending`, registry terminal `Failed`. The
/// parallel arm was pinned by
/// `preflight_failure_persists_terminal_status_to_registry` (#642);
/// sequence/DAG kept their own close arms through the #1045
/// preamble extraction, so pin all three here before the
/// `dispatch_agent` seam lands. The empty capability pool is
/// injected so the DAG arm never reads the on-disk peers registry.
#[tokio::test]
async fn preamble_failure_closes_team_in_every_mode() {
    for mode in [TeamMode::Parallel, TeamMode::Sequence, TeamMode::Dag] {
        let gitless = tempfile::tempdir().unwrap();
        // Hermetic: `for_test()` leaves `sessions_dir` unset, and
        // `execute()`'s tail would otherwise fall back to the real
        // state root and upsert registry entries there.
        let mut kit = crate::engine::kit::HeadlessEngineKit::for_test();
        kit.sessions_dir = Some(gitless.path().join("sessions"));
        let executor = TeamExecutor::new(
            make_api_client(),
            vec![],
            gitless.path().to_path_buf(),
            "test-model".to_string(),
            kit,
        )
        .with_node_capability_pool(vec![]);
        assert!(
            !crate::engine::team::worktree::WorktreeManager::is_git_repo(gitless.path()).await,
            "{mode}: tempdir must not be a git repository"
        );

        let mut team = executor
            .create_team(
                "Preamble failure".to_string(),
                TeamConfig {
                    mode: mode.clone(),
                    ..Default::default()
                }
                .with_worktree_isolation(true),
            )
            .await
            .unwrap();
        executor
            .add_agent(&mut team, SubAgent::new("a1", "Task 1"))
            .await
            .unwrap();
        let team_id = team.id.clone();

        let result =
            tokio::time::timeout(std::time::Duration::from_secs(10), executor.execute(team))
                .await
                .expect("preamble failure must return promptly, not hang");
        assert!(!result.success, "{mode}: preamble failure must fail");
        assert!(
            matches!(result.team.status, TeamStatus::Failed),
            "{mode}: returned team must show the terminal status, got {:?}",
            result.team.status
        );
        let error = result.error.clone().expect("preamble error surfaced");
        assert!(
            error.contains("is not a git repository"),
            "{mode}: got: {error}"
        );
        // No duration pin: `execute()` stamps elapsed wall time over
        // the mode's own 0, so the value is timing, not semantics.
        // Agents still `Pending` below is the no-agent-ran proof.
        for agent in &result.team.agents {
            assert_eq!(
                agent.status,
                SubAgentStatus::Pending,
                "{mode}: agent {} never started",
                agent.id
            );
        }

        let stored = executor.get_team_status(&team_id).await.unwrap();
        assert!(
            matches!(stored.status, TeamStatus::Failed),
            "{mode}: registry must show the terminal status, got {:?}",
            stored.status
        );
    }
}

/// #958 dispatch-seam pinning: DAG builds the capability pool
/// (reading the peers registry) *before* preamble target-branch
/// resolution, while parallel builds it after (sequence ordering
/// stays unpinned — only its close behavior is pinned above).
/// Parking the registry write lock therefore stops a DAG run from
/// finishing, but a parallel run on a gitless isolated team still
/// fails fast in the preamble without ever touching the registry.
/// The park assertion proves only "did not finish while the lock
/// was held" — the safe direction (no false-fail for correct
/// code); a preamble-first regression whose git spawn outlasts
/// the window would false-pass until the `dispatch_agent` seam
/// gives a deterministic pool-build hook. The slug-before-
/// preamble half has no observable side effect and stays unpinned.
#[tokio::test]
async fn dag_pool_build_precedes_preamble_parallel_does_not() {
    async fn gitless_executor(
        registry: std::sync::Arc<tokio::sync::RwLock<crate::mesh::PeerRegistry>>,
    ) -> (std::sync::Arc<TeamExecutor>, tempfile::TempDir) {
        let gitless = tempfile::tempdir().unwrap();
        assert!(
            !crate::engine::team::worktree::WorktreeManager::is_git_repo(gitless.path()).await,
            "tempdir must not be a git repository"
        );
        // Hermetic sessions dir, as in the preamble-failure test.
        let mut kit = crate::engine::kit::HeadlessEngineKit::for_test();
        kit.sessions_dir = Some(gitless.path().join("sessions"));
        // No capability-pool injection: that short-circuits the
        // registry read this test parks on.
        let executor = TeamExecutor::new(
            make_api_client(),
            vec![],
            gitless.path().to_path_buf(),
            "test-model".to_string(),
            kit,
        )
        .with_mesh_peers(registry);
        (std::sync::Arc::new(executor), gitless)
    }

    async fn gitless_team(executor: &TeamExecutor, mode: TeamMode) -> (AgentTeam, String) {
        let mut team = executor
            .create_team(
                "Ordering probe".to_string(),
                TeamConfig {
                    mode,
                    ..Default::default()
                }
                .with_worktree_isolation(true),
            )
            .await
            .unwrap();
        executor
            .add_agent(&mut team, SubAgent::new("a1", "Task 1"))
            .await
            .unwrap();
        let team_id = team.id.clone();
        (team, team_id)
    }

    fn empty_registry(
        dir: &tempfile::TempDir,
    ) -> std::sync::Arc<tokio::sync::RwLock<crate::mesh::PeerRegistry>> {
        let registry =
            crate::mesh::PeerRegistry::load_or_create(dir.path().join("mesh_peers.json"))
                .expect("fixture registry");
        std::sync::Arc::new(tokio::sync::RwLock::new(registry))
    }

    // DAG: parks in the pool builder while the write lock is held.
    let reg_dir = tempfile::tempdir().unwrap();
    let registry = empty_registry(&reg_dir);
    let (executor, _gitless) = gitless_executor(std::sync::Arc::clone(&registry)).await;
    let (team, team_id) = gitless_team(&executor, TeamMode::Dag).await;
    let guard = registry.write().await;
    let mut handle = {
        let executor = std::sync::Arc::clone(&executor);
        tokio::spawn(async move { executor.execute(team).await })
    };
    let parked = tokio::time::timeout(std::time::Duration::from_millis(300), &mut handle)
        .await
        .is_err();
    assert!(
        parked,
        "DAG execution must not finish while the registry write lock is held (pool build parks on it)"
    );
    drop(guard);
    let result = handle.await.expect("DAG task panicked");
    assert!(!result.success);
    assert!(
        result
            .error
            .unwrap_or_default()
            .contains("is not a git repository"),
        "after the pool build the preamble fails as usual"
    );
    let stored = executor.get_team_status(&team_id).await.unwrap();
    assert!(matches!(stored.status, TeamStatus::Failed));

    // Parallel control: same held lock, preamble fails immediately.
    let reg_dir = tempfile::tempdir().unwrap();
    let registry = empty_registry(&reg_dir);
    let (executor, _gitless) = gitless_executor(std::sync::Arc::clone(&registry)).await;
    let (team, _team_id) = gitless_team(&executor, TeamMode::Parallel).await;
    let _guard = registry.write().await;
    let result = tokio::time::timeout(std::time::Duration::from_secs(10), executor.execute(team))
        .await
        .expect("parallel preamble must not park on the peers registry");
    assert!(!result.success);
    assert!(result
        .error
        .unwrap_or_default()
        .contains("is not a git repository"));
}
