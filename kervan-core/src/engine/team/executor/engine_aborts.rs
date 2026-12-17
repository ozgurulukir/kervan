//! Direct abort handles for detached team query loops (#1185).
//!
//! The team wall-clock timeout drops the mode future, which also drops the
//! event pump that normally forwards `abort_tx` to `QueryEngine::abort()`.
//! Registering a clone of each engine's abort sender lets the coordinator stop
//! those loops even when the pump is gone.

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};

use tokio::sync::watch;

type Entry = (String, watch::Sender<bool>);

static REGISTRY: LazyLock<Mutex<HashMap<String, Vec<Entry>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// Registration is removed on drop, so a completed agent is never aborted by
/// a later team timeout.
pub(super) struct Registration {
    team: String,
    agent: String,
}

impl Registration {
    pub(super) fn new(team: &str, agent: &str, handle: watch::Sender<bool>) -> Self {
        let mut registry = REGISTRY.lock().unwrap_or_else(|e| e.into_inner());
        registry
            .entry(team.to_string())
            .or_default()
            .retain(|(id, _)| id != agent);
        registry
            .entry(team.to_string())
            .or_default()
            .push((agent.to_string(), handle));
        Self {
            team: team.to_string(),
            agent: agent.to_string(),
        }
    }
}

impl Drop for Registration {
    fn drop(&mut self) {
        let mut registry = REGISTRY.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(entries) = registry.get_mut(&self.team) {
            entries.retain(|(id, _)| id != &self.agent);
            if entries.is_empty() {
                registry.remove(&self.team);
            }
        }
    }
}

/// Abort every still-registered engine of a team.
pub(super) fn abort_team(team: &str) {
    let handles: Vec<watch::Sender<bool>> = REGISTRY
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(team)
        .map(|entries| entries.iter().map(|(_, tx)| tx.clone()).collect())
        .unwrap_or_default();
    for handle in handles {
        let _ = handle.send(true);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn abort_team_signals_every_registered_engine() {
        let team = "timeout-abort-test";
        let (tx1, mut rx1) = watch::channel(false);
        let (tx2, mut rx2) = watch::channel(false);
        let r1 = Registration::new(team, "a", tx1);
        let r2 = Registration::new(team, "b", tx2);
        abort_team(team);
        assert!(*rx1.borrow_and_update());
        assert!(*rx2.borrow_and_update());
        drop(r1);
        drop(r2);
        assert!(REGISTRY.lock().unwrap().get(team).is_none());
    }
}
