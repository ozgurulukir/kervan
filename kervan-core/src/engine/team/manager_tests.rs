//! Tests extracted from `team/manager.rs` (#1105 file-length ratchet):
//! test lines leave the production cap; production code is unchanged.

use super::*;
use crate::engine::team::types::TeamStatus;

#[tokio::test]
async fn test_manager_active_handle_and_subscribe() {
    let manager = TeamManager::new();
    let (event_tx, _rx) = broadcast::channel(16);
    let gate = CheckpointGate::new(false);
    let (abort_tx, _abort_rx) = watch::channel(false);

    let handle = ActiveTeamHandle {
        team_id: "team-123".to_string(),
        event_tx: event_tx.clone(),
        checkpoint_gate: gate,
        abort_tx,
        generation: 0, // re-stamped by register_active
    };

    let generation = manager.register_active(handle).await;

    let active = manager.get_active("team-123").await;
    assert!(active.is_some());
    assert_eq!(active.unwrap().team_id, "team-123");

    let mut sub_rx = manager
        .subscribe("team-123")
        .await
        .expect("should subscribe");
    let ev = TeamEvent::Started {
        team_id: "team-123".to_string(),
        mode: "parallel".to_string(),
        agent_count: 2,
        wave_count: 1,
    };
    event_tx.send(ev.clone()).unwrap();

    let received = sub_rx.recv().await.unwrap();
    assert_eq!(received, ev);

    manager
        .unregister_active_owned("team-123", generation)
        .await;
    assert!(manager.get_active("team-123").await.is_none());
    assert!(manager.subscribe("team-123").await.is_none());
}

#[tokio::test]
async fn test_manager_abort_signals_active_team() {
    let manager = TeamManager::new();
    let (event_tx, _rx) = broadcast::channel(16);
    let gate = CheckpointGate::new(true);
    gate.enter_pause();
    assert!(gate.is_paused());

    let (abort_tx, abort_rx) = watch::channel(false);

    let handle = ActiveTeamHandle {
        team_id: "team-abort-test".to_string(),
        event_tx,
        checkpoint_gate: gate.clone(),
        abort_tx,
        generation: 0, // re-stamped by register_active
    };

    manager.register_active(handle).await;

    // Also store the team so abort_team returns it
    let mut team = AgentTeam::new("team-abort-test", "Abort task");
    team.start();
    manager.store_team(team).await;

    let aborted = manager.abort_team("team-abort-test").await;
    assert!(aborted.is_some());
    assert_eq!(aborted.unwrap().status, TeamStatus::Aborted);

    // Verify abort_rx received true
    assert!(*abort_rx.borrow());

    // Verify checkpoint gate was resumed from pause
    assert!(!gate.is_paused());
}

/// A registered `Pending` snapshot reads as `running` in the display list,
/// the newest run sorts first, and a cancelled run (live handle dropped
/// without an epilogue) is stamped terminal instead of lingering.
#[tokio::test]
async fn test_manager_live_status_ordering_and_cancelled_cleanup() {
    use std::time::Duration;

    let manager = TeamManager::new();

    let mut older = AgentTeam::new("team-old", "older task");
    older.start();
    tokio::time::sleep(Duration::from_millis(5)).await;
    let mut newer = AgentTeam::new("team-new", "newer task");
    newer.start();
    manager.store_team(older).await;
    manager.store_team(newer).await;

    let (event_tx, _rx) = broadcast::channel(16);
    let (abort_tx, _abort_rx) = watch::channel(false);
    let live_generation = manager
        .register_active(ActiveTeamHandle {
            team_id: "team-pending".to_string(),
            event_tx,
            checkpoint_gate: CheckpointGate::new(false),
            abort_tx,
            generation: 0, // re-stamped by register_active
        })
        .await;
    let pending = AgentTeam::new("team-pending", "registered pending");
    manager.store_team(pending).await;

    let listed = manager.list_teams_with_live_status().await;
    assert_eq!(listed.len(), 3);
    assert_eq!(listed[0].id, "team-pending"); // live team first
    assert_eq!(listed[0].status, TeamStatus::Running);
    assert_eq!(listed[1].id, "team-new"); // then newest started
    assert_eq!(listed[2].id, "team-old");

    // Cancelled-run cleanup: still-pending snapshot becomes terminal.
    manager
        .cleanup_cancelled_run("team-pending", live_generation)
        .await;
    assert!(manager.get_active("team-pending").await.is_none());
    let team = manager.get_team("team-pending").await.expect("stored");
    assert_eq!(team.status, TeamStatus::Failed);

    // A terminal snapshot is never overwritten by the cleanup.
    let mut done = AgentTeam::new("team-new", "newer task");
    done.complete();
    manager.store_team(done).await;
    manager.cleanup_cancelled_run("team-new", u64::MAX).await;
    let team = manager.get_team("team-new").await.expect("stored");
    assert_eq!(team.status, TeamStatus::Completed);
}

/// Run generations fence the destructive paths: a stale epilogue /
/// cancelled cleanup from run 1 must not drop run 2's handle (fixed-id
/// re-run, #1086 review) nor overwrite its snapshot.
#[tokio::test]
async fn test_manager_generation_guard_blocks_stale_run() {
    let manager = TeamManager::new();
    let make = |id: &str| {
        let (event_tx, _rx) = broadcast::channel(16);
        let (abort_tx, _abort_rx) = watch::channel(false);
        ActiveTeamHandle {
            team_id: id.to_string(),
            event_tx,
            checkpoint_gate: CheckpointGate::new(false),
            abort_tx,
            generation: 0, // re-stamped by register_active
        }
    };

    let mut running = AgentTeam::new("team-fixed", "fixed-id run");
    running.start();
    manager.store_team(running).await;
    let gen1 = manager.register_active(make("team-fixed")).await;
    // The re-run took over the id before run 1 finished.
    let gen2 = manager.register_active(make("team-fixed")).await;
    assert_ne!(gen1, gen2);

    // Run 1's terminal store and stale cleanup are both refused.
    let mut done = AgentTeam::new("team-fixed", "fixed-id run");
    done.complete();
    manager.store_team_terminal_owned(done, gen1).await;
    manager.cleanup_cancelled_run("team-fixed", gen1).await;
    assert!(
        manager.get_active("team-fixed").await.is_some(),
        "run 2 keeps its handle"
    );
    let stored = manager.get_team("team-fixed").await.expect("stored");
    assert_eq!(stored.status, TeamStatus::Running, "run 2 snapshot kept");

    // Run 2's own cleanup still acts.
    manager.cleanup_cancelled_run("team-fixed", gen2).await;
    assert!(manager.get_active("team-fixed").await.is_none());
    let stored = manager.get_team("team-fixed").await.expect("stored");
    assert_eq!(stored.status, TeamStatus::Failed);
}

/// The absent-handle fence: run 2 finished and unregistered before run
/// 1's epilogue arrives — the retained high-water generation still
/// refuses run 1's terminal store and cleanup, so the newer run's
/// terminal snapshot survives.
#[tokio::test]
async fn test_manager_generation_guard_blocks_stale_after_newer_finished() {
    let manager = TeamManager::new();
    let make = |id: &str| {
        let (event_tx, _rx) = broadcast::channel(16);
        let (abort_tx, _abort_rx) = watch::channel(false);
        ActiveTeamHandle {
            team_id: id.to_string(),
            event_tx,
            checkpoint_gate: CheckpointGate::new(false),
            abort_tx,
            generation: 0, // re-stamped by register_active
        }
    };

    let gen1 = manager.register_active(make("team-fixed")).await;
    let gen2 = manager.register_active(make("team-fixed")).await;

    // Run 2 completes first: terminal snapshot stored, handle dropped.
    let mut done2 = AgentTeam::new("team-fixed", "fixed-id run");
    done2.complete();
    manager.store_team_terminal_owned(done2, gen2).await;
    manager.unregister_active_owned("team-fixed", gen2).await;
    assert!(manager.get_active("team-fixed").await.is_none());

    // Run 1's late epilogue and cleanup are both refused.
    let mut done1 = AgentTeam::new("team-fixed", "fixed-id run");
    done1.complete();
    manager.store_team_terminal_owned(done1, gen1).await;
    manager.cleanup_cancelled_run("team-fixed", gen1).await;
    let stored = manager.get_team("team-fixed").await.expect("stored");
    assert_eq!(
        stored.status,
        TeamStatus::Completed,
        "run 2's terminal snapshot survives run 1's late writes"
    );
}
#[tokio::test]
async fn running_health_counts_live_handles_and_running_agents() {
    use crate::engine::team::types::{AgentTeam, SubAgent};
    let manager = TeamManager::new();
    assert_eq!(manager.running_health().await, (0, 0));

    let mut team = AgentTeam::new("team-health", "health probe");
    let mut running_agent = SubAgent::new("a0", "working");
    running_agent.start();
    team.agents = vec![running_agent, SubAgent::new("a1", "queued")];
    team.start();
    manager.store_team(team).await;

    let (event_tx, _rx) = broadcast::channel(16);
    let (abort_tx, _abort_rx) = watch::channel(false);
    manager
        .register_active(ActiveTeamHandle {
            team_id: "team-health".to_string(),
            event_tx,
            checkpoint_gate: CheckpointGate::new(false),
            abort_tx,
            generation: 0,
        })
        .await;

    assert_eq!(manager.running_health().await, (1, 1));
}
