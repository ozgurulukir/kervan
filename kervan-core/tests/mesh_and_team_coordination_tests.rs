use kervan_core::engine::catalog::event_bus::CatalogEventEnvelope;
use kervan_core::engine::catalog::CatalogEvent;
use kervan_core::engine::team::manager::TeamManager;
use kervan_core::engine::team::types::{AgentTeam, SharedState, SubAgent};
use kervan_core::engine::team::worktree::WorktreeManager;
use kervan_core::mesh::bridge::MeshSubscriptionFilter;
use kervan_core::mesh::peers::{MeshPeer, TrustTier};
use kervan_core::mesh::sync::EventCatchupSync;
use tempfile::tempdir;

#[test]
fn test_team_fail_and_abort_calculate_totals() {
    let mut team = AgentTeam::new("team-calc", "test task");
    let mut agent1 = SubAgent::new("a1", "task 1");
    agent1.tokens_used = 750;
    agent1.cost_usd = 0.05;

    let mut agent2 = SubAgent::new("a2", "task 2");
    agent2.tokens_used = 450;
    agent2.cost_usd = 0.03;

    let _ = team.add_agent(agent1);
    let _ = team.add_agent(agent2);

    // Initial totals are 0
    assert_eq!(team.total_tokens, 0);
    assert_eq!(team.total_cost_usd, 0.0);

    // fail() must compute totals (#516)
    let mut fail_team = team.clone();
    fail_team.fail("agent timeout");
    assert_eq!(fail_team.total_tokens, 1200);
    assert!((fail_team.total_cost_usd - 0.08).abs() < 1e-6);

    // abort() must compute totals (#516)
    let mut abort_team = team;
    abort_team.abort("operator abort");
    assert_eq!(abort_team.total_tokens, 1200);
    assert!((abort_team.total_cost_usd - 0.08).abs() < 1e-6);
}

#[test]
fn test_shared_state_progress_bounded() {
    let mut state = SharedState::new();
    for i in 0..600 {
        state.report_progress("agent-1", format!("step {i}"), (i as f64) / 600.0);
    }
    // Capped at 500 progress reports (#516)
    assert_eq!(state.progress.len(), 500);
    assert_eq!(state.progress[0].message, "step 100");
    assert_eq!(state.progress[499].message, "step 599");
}

#[tokio::test]
async fn test_team_manager_evicts_finished_teams() {
    let mgr = TeamManager::new();
    for i in 0..115 {
        let mut t = AgentTeam::new(format!("team-{i}"), "task");
        if i < 110 {
            t.complete();
        }
        mgr.store_team(t).await;
    }

    // Capacity must not exceed 100 (#516)
    let count = {
        let mut found = 0;
        for i in 0..115 {
            if mgr.get_team(&format!("team-{i}")).await.is_some() {
                found += 1;
            }
        }
        found
    };
    assert!(
        count <= 100,
        "manager must bound stored teams count to <= 100"
    );
}

#[tokio::test]
async fn test_worktree_dirty_residue_archived_on_rerun() {
    let dir = tempdir().unwrap();
    let repo_root = dir.path();

    // Initialize git repo
    let init = tokio::process::Command::new("git")
        .args(["init"])
        .current_dir(repo_root)
        .output()
        .await
        .unwrap();
    assert!(init.status.success());

    // Config user/email
    let _ = tokio::process::Command::new("git")
        .args(["config", "user.name", "Test"])
        .current_dir(repo_root)
        .output()
        .await;
    let _ = tokio::process::Command::new("git")
        .args(["config", "user.email", "test@example.com"])
        .current_dir(repo_root)
        .output()
        .await;

    // Initial commit
    std::fs::write(repo_root.join("README.md"), "# Test\n").unwrap();
    let _ = tokio::process::Command::new("git")
        .args(["add", "README.md"])
        .current_dir(repo_root)
        .output()
        .await;
    let _ = tokio::process::Command::new("git")
        .args(["commit", "-m", "init"])
        .current_dir(repo_root)
        .output()
        .await;

    // First run creates worktree
    let wt1 = WorktreeManager::create_worktree(repo_root, "team-run-1", "agent-x", None)
        .await
        .unwrap();
    assert!(wt1.path.exists());

    // Agent leaves uncommitted/dirty work in the worktree
    let agent_file = wt1.path.join("agent_work.txt");
    std::fs::write(&agent_file, "valuable uncommitted agent progress\n").unwrap();

    // Re-running the team with the same ids MUST NOT destroy the residue (#515)
    let wt2 = WorktreeManager::create_worktree(repo_root, "team-run-1", "agent-x", None)
        .await
        .unwrap();
    assert!(wt2.path.exists());

    // Verify the dirty residue was preserved in .kervan/worktrees/*_archived_*
    let parent = repo_root.join(".kervan").join("worktrees");
    let mut found_archived = false;
    if let Ok(mut entries) = tokio::fs::read_dir(&parent).await {
        while let Ok(Some(entry)) = entries.next_entry().await {
            let p = entry.path();
            if p.is_dir() && p.to_string_lossy().contains("_archived_") {
                let preserved_file = p.join("agent_work.txt");
                if preserved_file.exists() {
                    let content = std::fs::read_to_string(preserved_file).unwrap();
                    if content.contains("valuable uncommitted agent progress") {
                        found_archived = true;
                        break;
                    }
                }
            }
        }
    }
    assert!(
        found_archived,
        "dirty residue must survive in an archived worktree directory"
    );
}

#[test]
fn test_event_catchup_sync_tenant_isolation() {
    let peer_p1 = MeshPeer {
        node_id: "p1".to_string(),
        node_urn: "urn:kervan:node:p1".to_string(),
        alias: "peer-p1".to_string(),
        public_key_base64: "dGVzdA==".to_string(),
        trust_tier: TrustTier::Worker,
        endpoints: vec![],
        first_seen_at: 1,
        last_seen_at: 1,
        pinned_at: 1,
        allowed_projects: vec!["project-alpha".to_string()],
        last_seen_seq: 0,
    };

    let e1 = CatalogEventEnvelope {
        seq: 10,
        timestamp: 100,
        source_project: "project-alpha".to_string(),
        urn: Some("urn:kervan:artifact:p1".to_string()),
        event: CatalogEvent::EntryRemoved {
            urn: "urn:kervan:artifact:p1".to_string(),
        },
        origin_node: None,
        hop_count: 0,
        correlation_id: None,
    };

    let e2 = CatalogEventEnvelope {
        seq: 11,
        timestamp: 101,
        source_project: "project-secret".to_string(),
        urn: Some("urn:kervan:artifact:p2".to_string()),
        event: CatalogEvent::EntryRemoved {
            urn: "urn:kervan:artifact:p2".to_string(),
        },
        origin_node: None,
        hop_count: 0,
        correlation_id: None,
    };

    let history = [e1, e2];
    let request = EventCatchupSync::build_sync_request(
        "urn:kervan:node:other",
        0,
        MeshSubscriptionFilter::all(),
    );

    // Sync for peer with only "project-alpha" grant MUST NOT contain "project-secret" (#520)
    let resp = EventCatchupSync::generate_sync_response_for_peer(
        "urn:kervan:node:self",
        &request,
        history.iter(),
        Some(&peer_p1),
    );

    assert_eq!(resp.events.len(), 1);
    assert_eq!(resp.events[0].source_project, "project-alpha");
}
