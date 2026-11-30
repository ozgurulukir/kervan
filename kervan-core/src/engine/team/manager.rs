//! Team Manager for sharing team state across clients.
//!
//! This module provides the team store that allows teams to be created,
//! listed, and managed from different client connections. Execution itself
//! builds a fresh [`TeamExecutor`](super::executor::TeamExecutor) per RPC
//! from the daemon's shared resources.

use std::collections::HashMap;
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
}

/// Manages teams across multiple client connections.
pub struct TeamManager {
    /// Stored teams.
    teams: Arc<RwLock<HashMap<String, AgentTeam>>>,
    /// Active running team handles.
    active_teams: Arc<RwLock<HashMap<String, ActiveTeamHandle>>>,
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

    /// Register an active running team handle.
    pub async fn register_active(&self, handle: ActiveTeamHandle) {
        self.active_teams
            .write()
            .await
            .insert(handle.team_id.clone(), handle);
    }

    /// Unregister an active running team handle.
    pub async fn unregister_active(&self, team_id: &str) {
        self.active_teams.write().await.remove(team_id);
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

    /// IDs of teams that currently have a live execution handle.
    ///
    /// The stored snapshot keeps the status it was registered with (`Pending`
    /// for the daemon's per-RPC executors), so callers that need to know
    /// whether a run is live must consult this, not `status == Running`.
    pub async fn active_team_ids(&self) -> Vec<String> {
        self.active_teams.read().await.keys().cloned().collect()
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

        manager.unregister_active("team-123").await;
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
}
