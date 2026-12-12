//! Team Manager for sharing team state across clients.
//!
//! This module provides the team store that allows teams to be created,
//! listed, and managed from different client connections. Execution itself
//! builds a fresh [`TeamExecutor`](super::executor::TeamExecutor) per RPC
//! from the daemon's shared resources.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use tokio::sync::{broadcast, watch, RwLock};

use crate::engine::team::checkpoint::CheckpointGate;
use crate::engine::team::events::TeamEvent;
use crate::engine::team::types::AgentTeam;

/// Handle for a currently running team execution.
#[derive(Clone)]
pub struct ActiveTeamHandle {
    pub team_id: String,
    pub event_tx: broadcast::Sender<TeamEvent>,
    pub checkpoint_gate: CheckpointGate,
    pub abort_tx: watch::Sender<bool>,
    /// Monotonic run-generation assigned by [`TeamManager::register_active`]
    /// — identifies ONE run of a team id. Team specs can carry fixed ids, so
    /// the same id can run twice concurrently (cron + operator, #1086
    /// review); the earlier run's epilogue or cancelled cleanup must never
    /// clobber the newer run's handle or snapshot.
    pub generation: u64,
}

/// Manages teams across multiple client connections.
pub struct TeamManager {
    /// Stored teams.
    teams: Arc<RwLock<HashMap<String, AgentTeam>>>,
    /// Active running team handles.
    active_teams: Arc<RwLock<HashMap<String, ActiveTeamHandle>>>,
    /// Monotonic generator for run generations (see `ActiveTeamHandle`).
    run_generation: AtomicU64,
}

impl Default for TeamManager {
    fn default() -> Self {
        Self::new()
    }
}

impl TeamManager {
    /// Create a new TeamManager.
    pub fn new() -> Self {
        Self {
            teams: Arc::new(RwLock::new(HashMap::new())),
            active_teams: Arc::new(RwLock::new(HashMap::new())),
            run_generation: AtomicU64::new(0),
        }
    }

    /// Store a team in the manager with capacity eviction (#516).
    pub async fn store_team(&self, team: AgentTeam) {
        const MAX_STORED_TEAMS: usize = 100;
        let finished_ids: Vec<String> = {
            let teams = self.teams.read().await;
            if teams.len() < MAX_STORED_TEAMS {
                Vec::new()
            } else {
                teams
                    .iter()
                    .filter(|(_, t)| {
                        matches!(
                            t.status,
                            crate::engine::team::types::TeamStatus::Completed
                                | crate::engine::team::types::TeamStatus::Failed
                                | crate::engine::team::types::TeamStatus::Aborted
                        )
                    })
                    .map(|(id, _)| id.clone())
                    .take(20)
                    .collect()
            }
        };
        // Evict through remove_team so there is one removal path for stored
        // teams (#516). The read guard above is dropped before taking the
        // write lock here, avoiding a self-deadlock.
        for id in finished_ids {
            let _ = self.remove_team(&id).await;
        }
        self.teams.write().await.insert(team.id.clone(), team);
    }

    /// Remove a team from the manager (#516).
    pub async fn remove_team(&self, team_id: &str) -> Option<AgentTeam> {
        self.teams.write().await.remove(team_id)
    }

    /// Register an active running team handle. Returns the run generation
    /// stamped onto the stored handle — the token the run's epilogue and
    /// cancelled-cleanup must present to act on this slot later.
    pub async fn register_active(&self, mut handle: ActiveTeamHandle) -> u64 {
        let generation = self.run_generation.fetch_add(1, Ordering::Relaxed) + 1;
        handle.generation = generation;
        self.active_teams
            .write()
            .await
            .insert(handle.team_id.clone(), handle);
        generation
    }

    /// Unregister the live handle only when `generation` still owns the slot
    /// — a stale epilogue (fixed-id re-run of the same team id) must not
    /// drop a newer run's handle.
    pub async fn unregister_active_owned(&self, team_id: &str, generation: u64) {
        let mut active = self.active_teams.write().await;
        if active
            .get(team_id)
            .is_some_and(|h| h.generation == generation)
        {
            active.remove(team_id);
        }
    }

    /// Get an active running team handle.
    pub async fn get_active(&self, team_id: &str) -> Option<ActiveTeamHandle> {
        self.active_teams.read().await.get(team_id).cloned()
    }

    /// Subscribe to events for a specific running team (or subscribe if active).
    pub async fn subscribe(&self, team_id: &str) -> Option<broadcast::Receiver<TeamEvent>> {
        self.active_teams
            .read()
            .await
            .get(team_id)
            .map(|h| h.event_tx.subscribe())
    }

    /// Get a team by ID.
    pub async fn get_team(&self, team_id: &str) -> Option<AgentTeam> {
        self.teams.read().await.get(team_id).cloned()
    }

    /// List all teams.
    pub async fn list_teams(&self) -> Vec<AgentTeam> {
        self.teams.read().await.values().cloned().collect()
    }

    /// List all teams for display surfaces (`teamList`), most recent first.
    ///
    /// Two derivations a raw snapshot cannot give: a team whose registered
    /// snapshot is still `Pending` while a live execution handle exists reads
    /// as `running`, and the order is deterministic — `started_at` desc, then
    /// `created_at` desc, then id — instead of `HashMap` iteration order.
    /// Callers that pick "the" team from this list therefore get the live one
    /// first, else the newest, never an arbitrary entry.
    pub async fn list_teams_with_live_status(&self) -> Vec<AgentTeam> {
        let teams = self.teams.read().await;
        let active = self.active_teams.read().await;
        let mut out: Vec<(bool, AgentTeam)> = teams
            .values()
            .map(|team| {
                let mut team = team.clone();
                let live = active.contains_key(&team.id);
                if team.status == crate::engine::team::types::TeamStatus::Pending && live {
                    team.status = crate::engine::team::types::TeamStatus::Running;
                }
                (live, team)
            })
            .collect();
        drop(teams);
        drop(active);
        // Live runs first (a never-started live run has no `started_at` to
        // sort by), then most recent, then id as the stable tie-break.
        out.sort_by(|a, b| {
            b.0.cmp(&a.0)
                .then_with(|| b.1.started_at.cmp(&a.1.started_at))
                .then_with(|| b.1.created_at.cmp(&a.1.created_at))
                .then_with(|| a.1.id.cmp(&b.1.id))
        });
        out.into_iter().map(|(_, team)| team).collect()
    }

    /// IDs of teams that currently have a live execution handle.
    ///
    /// Callers that need to know whether a run is live must consult this (or
    /// the derived [`TeamManager::list_teams_with_live_status`]) rather than
    /// racing a stored snapshot's status: snapshots are updated at run
    /// boundaries, handles track the live runs themselves.
    pub async fn active_team_ids(&self) -> Vec<String> {
        self.active_teams.read().await.keys().cloned().collect()
    }

    /// Store the terminal snapshot of a run only while its `generation` still
    /// owns the live slot for that id. A fixed-id re-run that registered in
    /// the meantime owns the slot; the earlier run's terminal snapshot must
    /// not overwrite the newer run's live entry (nor will it: the newer run
    /// publishes its own terminal snapshot at its end).
    pub async fn store_team_terminal_owned(&self, team: AgentTeam, generation: u64) {
        {
            let active = self.active_teams.read().await;
            if let Some(handle) = active.get(&team.id) {
                if handle.generation != generation {
                    return;
                }
            }
        }
        self.store_team(team).await;
    }

    /// Cleanup for a run whose epilogue never executed (the executor future
    /// was dropped mid-run): remove the live handle and stamp a still-live
    /// snapshot terminal so no cancelled team lingers as `running`. A
    /// terminal snapshot — already written by a completing run — is left
    /// untouched. `generation` must still own the slot: a fixed-id re-run
    /// that registered in the meantime keeps its handle and snapshot.
    pub async fn cleanup_cancelled_run(&self, team_id: &str, generation: u64) {
        {
            let active = self.active_teams.read().await;
            if let Some(handle) = active.get(team_id) {
                if handle.generation != generation {
                    return;
                }
            }
        }
        self.unregister_active_owned(team_id, generation).await;
        let mut teams = self.teams.write().await;
        if let Some(team) = teams.get_mut(team_id) {
            if !matches!(
                team.status,
                crate::engine::team::types::TeamStatus::Completed
                    | crate::engine::team::types::TeamStatus::Failed
                    | crate::engine::team::types::TeamStatus::Aborted
            ) {
                team.fail("team run cancelled before completion");
            }
        }
    }

    /// Abort a team (signals active abort handle and marks team status).
    pub async fn abort_team(&self, team_id: &str) -> Option<AgentTeam> {
        if let Some(active) = self.active_teams.read().await.get(team_id) {
            let _ = active.abort_tx.send(true);
            active.checkpoint_gate.resume();
        }

        let mut teams = self.teams.write().await;
        if let Some(team) = teams.get_mut(team_id) {
            team.abort("User requested abort".to_string());
            return Some(team.clone());
        }
        None
    }
}

#[cfg(test)]
mod tests {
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

        manager.register_active(handle).await;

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

        manager.unregister_active_owned("team-123", 1).await;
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
}
