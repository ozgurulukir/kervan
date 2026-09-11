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

    /// Store a team in the manager.
    pub async fn store_team(&self, team: AgentTeam) {
        self.teams.write().await.insert(team.id.clone(), team);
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
