//! Direct abort handles for detached team query loops (#1185).
//!
//! The team wall-clock timeout drops the mode future, which also drops the
//! event pump that normally forwards `abort_tx` to `QueryEngine::abort()`.
//! Registering a clone of each engine's abort sender lets the coordinator stop
//! those loops even when the pump is gone. Entries are keyed by the #1093 run
//! generation so a fixed-id re-run cannot abort (or unregister) another run's
//! engines.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{LazyLock, Mutex};

use tokio::sync::watch;

type RunKey = (String, u64);
type Entry = (String, watch::Sender<bool>);

static REGISTRY: LazyLock<Mutex<HashMap<RunKey, Vec<Entry>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

// Unmanaged runs have no #1093 generation. Mint from a disjoint range so a
// local token can never collide with a manager-minted generation.
static NEXT_UNMANAGED_GENERATION: AtomicU64 = AtomicU64::new(u64::MAX / 2);

/// Abort identity for a run executed without a shared manager (#1185).
fn unmanaged_generation() -> u64 {
    NEXT_UNMANAGED_GENERATION.fetch_add(1, Ordering::Relaxed)
}

/// The #1093 generation when a shared manager owns the run, otherwise a
/// disjoint unique token so two unmanaged runs cannot cross-abort (#1185).
pub(super) fn run_generation(guard: Option<&super::SharedRunGuard>) -> u64 {
    guard
        .map(|g| g.generation)
        .unwrap_or_else(unmanaged_generation)
}

/// Registration is removed on drop, so a completed agent is never aborted by
/// a later team timeout — and a stale run's drop cannot unregister a re-run's
/// engine with the same agent id (#1093).
pub(super) struct Registration {
    key: RunKey,
    agent: String,
}

impl Registration {
    pub(super) fn new(
        team: &str,
        generation: u64,
        agent: &str,
        handle: watch::Sender<bool>,
    ) -> Self {
        let key = (team.to_string(), generation);
        let mut registry = REGISTRY.lock().unwrap_or_else(|e| e.into_inner());
        let entries = registry.entry(key.clone()).or_default();
        entries.retain(|(id, _)| id != agent);
        entries.push((agent.to_string(), handle));
        Self {
            key,
            agent: agent.to_string(),
        }
    }
}

impl Drop for Registration {
    fn drop(&mut self) {
        let mut registry = REGISTRY.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(entries) = registry.get_mut(&self.key) {
            entries.retain(|(id, _)| id != &self.agent);
            if entries.is_empty() {
                registry.remove(&self.key);
            }
        }
    }
}

/// Abort every still-registered engine of one run of a team.
pub(super) fn abort_team(team: &str, generation: u64) {
    let handles: Vec<watch::Sender<bool>> = REGISTRY
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&(team.to_string(), generation))
        .map(|entries| entries.iter().map(|(_, tx)| tx.clone()).collect())
        .unwrap_or_default();
    for handle in handles {
        let _ = handle.send(true);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::protocol::ApiClientConfig;
    use crate::api::unified::UnifiedClient;
    use crate::engine::kit::HeadlessEngineKit;
    use std::sync::Arc;

    #[test]
    fn abort_team_signals_every_registered_engine() {
        let team = "timeout-abort-test";
        let gen = 1;
        let (tx1, mut rx1) = watch::channel(false);
        let (tx2, mut rx2) = watch::channel(false);
        let r1 = Registration::new(team, gen, "a", tx1);
        let r2 = Registration::new(team, gen, "b", tx2);
        abort_team(team, gen);
        assert!(*rx1.borrow_and_update());
        assert!(*rx2.borrow_and_update());
        drop(r1);
        drop(r2);
        assert!(REGISTRY
            .lock()
            .unwrap()
            .get(&(team.to_string(), gen))
            .is_none());
    }

    /// #1093: two concurrent runs of the same fixed id must not cross-abort
    /// or cross-unregister, even when they use the same agent ids.
    #[test]
    fn a_fixed_id_rerun_is_isolated_by_generation() {
        let team = "fixed-id-rerun";
        let (old_tx, mut old_rx) = watch::channel(false);
        let (new_tx, mut new_rx) = watch::channel(false);
        let old = Registration::new(team, 1, "worker", old_tx);
        let new = Registration::new(team, 2, "worker", new_tx);

        abort_team(team, 1);
        assert!(*old_rx.borrow_and_update(), "old run must be aborted");
        assert!(!*new_rx.borrow_and_update(), "new run must be untouched");

        // The old run's completion must not evict the new run's registration.
        drop(old);
        abort_team(team, 2);
        assert!(*new_rx.borrow_and_update(), "new run still abortable");
        drop(new);
        assert!(REGISTRY
            .lock()
            .unwrap()
            .get(&(team.to_string(), 1))
            .is_none());
        assert!(REGISTRY
            .lock()
            .unwrap()
            .get(&(team.to_string(), 2))
            .is_none());
    }

    /// The registry's signal must reach a real engine's abort receiver — the
    /// same `is_aborted()` the detached query loop polls — not just a fake
    /// watch channel (#1185).
    #[test]
    fn abort_team_reaches_a_real_engine_receiver() {
        let dir = tempfile::tempdir().unwrap();
        let kit = HeadlessEngineKit::for_test();
        let api_client = Arc::new(UnifiedClient::new_anthropic(ApiClientConfig {
            api_key: "test-key".to_string(),
            base_url: None,
            api_path: None,
        }));
        let config = super::super::subagent_engine_config(
            &kit,
            dir.path().to_path_buf(),
            vec![],
            api_client,
            "test-model".to_string(),
            1,
            None,
            None,
            "do work".to_string(),
            "session",
            "worker",
            None,
            crate::tools::trait_def::ExecutionLocality::Local,
            None,
        );
        let engine = crate::engine::query_engine::QueryEngine::new(config);
        assert!(!engine.is_aborted());

        let team = "real-engine-abort-test";
        let gen = 9;
        let registration = Registration::new(team, gen, "worker", engine.abort_handle());
        abort_team(team, gen);
        assert!(
            engine.is_aborted(),
            "the real engine's receiver must observe the registry signal"
        );
        drop(registration);
    }
}
