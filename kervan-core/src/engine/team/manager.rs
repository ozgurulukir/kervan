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
///
/// Lock order (never inverted): `active_teams` → `latest_generation` →
/// `teams`. The generation-fenced writes hold `active_teams` across the
/// ownership check and the snapshot insert so a fixed-id re-run cannot
/// register in between (check-then-act across dropped locks was the race
/// this replaces).
pub struct TeamManager {
    /// Stored teams.
    teams: Arc<RwLock<HashMap<String, AgentTeam>>>,
    /// Active running team handles.
    active_teams: Arc<RwLock<HashMap<String, ActiveTeamHandle>>>,
    /// Latest generation minted per team id, retained after the live handle
    /// is removed — a stale epilogue arriving after a newer run already
    /// finished (and unregistered) must still be refused.
    latest_generation: RwLock<HashMap<String, u64>>,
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
            latest_generation: RwLock::new(HashMap::new()),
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
        // Mint under the write lock so mint order is insert order: a run
        // whose generation is minted later can never be displaced by an
        // earlier-minted handle landing second.
        let mut active = self.active_teams.write().await;
        let generation = self.run_generation.fetch_add(1, Ordering::Relaxed) + 1;
        handle.generation = generation;
        let team_id = handle.team_id.clone();
        active.insert(team_id.clone(), handle);
        self.latest_generation
            .write()
            .await
            .insert(team_id, generation);
        generation
    }

    /// Whether `generation` still owns the slot for `team_id`: the live
    /// handle's generation when a handle exists, else the retained
    /// high-water mark (a newer run may already have finished and
    /// unregistered). Callers must hold `active_teams` (write) so neither
    /// answer can change mid-check.
    fn owns_slot(
        active: &HashMap<String, ActiveTeamHandle>,
        latest: &HashMap<String, u64>,
        team_id: &str,
        generation: u64,
    ) -> bool {
        match active.get(team_id) {
            Some(handle) => handle.generation == generation,
            None => latest.get(team_id) == Some(&generation),
        }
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
    /// Two derivations a raw snapshot cannot give: a team whose stored
    /// snapshot is still `Pending` while a live execution handle exists reads
    /// as `running` (the executor registers its handle before publishing the
    /// `Running` snapshot, and `teamSpawn` pre-stores `Pending`), and the
    /// order is deterministic — `started_at` desc, then `created_at` desc,
    /// then id — instead of `HashMap` iteration order. Callers that pick
    /// "the" team from this list therefore get the live one first, else the
    /// newest, never an arbitrary entry.
    pub async fn list_teams_with_live_status(&self) -> Vec<AgentTeam> {
        // Lock order active → teams, matching the fenced writes.
        let active = self.active_teams.read().await;
        let teams = self.teams.read().await;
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

    /// Cheap health probe (#1105): live-run count (active handles, the
    /// same source `active_team_ids` reads) and the number of agents in
    /// `running` state across every stored `Running` snapshot. The two
    /// counts come from separate read-lock passes, not one atomic snapshot.
    pub async fn running_health(&self) -> (usize, usize) {
        let (running, teams) = {
            let active = self.active_teams.read().await;
            (active.len(), self.teams.read().await)
        };
        let running_agents = teams
            .values()
            .filter(|team| team.status == crate::engine::team::types::TeamStatus::Running)
            .map(|team| {
                team.agents
                    .iter()
                    .filter(|agent| {
                        agent.status == crate::engine::team::types::SubAgentStatus::Running
                    })
                    .count()
            })
            .sum();
        (running, running_agents)
    }

    /// Store the terminal snapshot of a run only while its `generation` still
    /// owns the live slot for that id. A fixed-id re-run that registered in
    /// the meantime owns the slot; the earlier run's terminal snapshot must
    /// not overwrite the newer run's live entry (nor will it: the newer run
    /// publishes its own terminal snapshot at its end).
    pub async fn store_team_terminal_owned(&self, team: AgentTeam, generation: u64) {
        // Hold `active_teams` across check + insert: registration (the only
        // writer that can take the slot) needs the same lock, so a re-run
        // cannot slip in between the ownership check and the store. The
        // retained high-water mark also fences the absent-handle case (a
        // newer run that already finished and unregistered).
        let active = self.active_teams.write().await;
        {
            let latest = self.latest_generation.read().await;
            if !Self::owns_slot(&active, &latest, &team.id, generation) {
                return;
            }
        }
        // Inline store with eviction: `store_team` re-acquires locks this
        // path already holds.
        const MAX_STORED_TEAMS: usize = 100;
        let mut teams = self.teams.write().await;
        if teams.len() >= MAX_STORED_TEAMS {
            let finished_ids: Vec<String> = teams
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
                .collect();
            for id in finished_ids {
                teams.remove(&id);
            }
        }
        teams.insert(team.id.clone(), team);
    }

    /// Cleanup for a run whose epilogue never executed (the executor future
    /// was dropped mid-run): remove the live handle and stamp a still-live
    /// snapshot terminal so no cancelled team lingers as `running`. A
    /// terminal snapshot — already written by a completing run — is left
    /// untouched. `generation` must still own the slot: a fixed-id re-run
    /// that registered in the meantime keeps its handle and snapshot.
    pub async fn cleanup_cancelled_run(&self, team_id: &str, generation: u64) {
        // Same atomic fence as the terminal store: ownership check, handle
        // removal, and the snapshot stamp all happen under `active_teams`,
        // so a re-run registering in between cannot get its fresh snapshot
        // stamped failed by this stale cleanup.
        let mut active = self.active_teams.write().await;
        {
            let latest = self.latest_generation.read().await;
            if !Self::owns_slot(&active, &latest, team_id, generation) {
                return;
            }
        }
        active.remove(team_id);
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
#[path = "manager_tests.rs"]
mod tests;
