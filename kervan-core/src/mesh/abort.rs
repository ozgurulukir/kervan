// Distributed Abort & Cross-Host Cancellation Propagation (Plan 23D)
//
// Invariant: Central team aborts propagate across node boundaries without orphan
// background processes, hanging remote sub-agents, or lingering temporary worktrees.
//
// Authorization (issue #448): every registered execution carries its owning
// peer (the authenticated node id that dispatched it) and the owner's trust
// tier. An inbound abort must come from the owner or from a peer at or above
// the owner's tier; anything else is refused and journalled at warn. Ids are
// not enumerable, but no cancellation may ride on a known id alone.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::Arc;
use tokio::sync::{watch, RwLock};

use super::events_feed::{emit_global, EventKind, FeedEvent};
use super::peers::TrustTier;

/// Abort message broadcast across the mesh when a task is cancelled.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct DistributedAbortSignal {
    pub execution_id: String,
    pub session_id: Option<String>,
    pub reason: String,
    pub originating_node_urn: String,
    pub timestamp: u64,
}

/// One active execution: its cancellation token plus the ownership facts the
/// inbound abort gate checks (issue #448).
struct ActiveExecution {
    tx: watch::Sender<bool>,
    owner_node_id: String,
    owner_tier: TrustTier,
}

/// Verdict of an inbound abort attempt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AbortOutcome {
    /// The execution existed and was cancelled.
    Delivered,
    /// No such execution is active on this node.
    UnknownExecution,
    /// The execution exists but the requester is neither its owner nor at or
    /// above the owner's tier — refused and journalled.
    Refused { reason: String },
}

/// Central manager tracking active execution cancellation signals on a node.
#[derive(Clone)]
pub struct DistributedAbortHandler {
    active_tokens: Arc<RwLock<HashMap<String, ActiveExecution>>>,
}

impl Default for DistributedAbortHandler {
    fn default() -> Self {
        Self::new()
    }
}

impl DistributedAbortHandler {
    /// Creates a new DistributedAbortHandler.
    pub fn new() -> Self {
        Self {
            active_tokens: Arc::new(RwLock::new(HashMap::new())),
        }
    }

    /// Registers an active execution under its owning peer and returns a
    /// receiver to observe cancellation (issue #448).
    pub async fn register(
        &self,
        execution_id: &str,
        owner_node_id: &str,
        owner_tier: TrustTier,
    ) -> watch::Receiver<bool> {
        let (tx, rx) = watch::channel(false);
        self.active_tokens.write().await.insert(
            execution_id.to_string(),
            ActiveExecution {
                tx,
                owner_node_id: owner_node_id.to_string(),
                owner_tier,
            },
        );
        rx
    }

    /// Attempts cancellation for an active execution. Only the owning peer
    /// (or a peer at or above the owner's tier) may cancel; the refusal is
    /// journalled at warn with a fleet-feed audit record (issue #448).
    pub async fn trigger_abort(
        &self,
        execution_id: &str,
        requester_node_id: &str,
        requester_tier: TrustTier,
    ) -> AbortOutcome {
        let mut tokens = self.active_tokens.write().await;
        let Some(execution) = tokens.get(execution_id) else {
            return AbortOutcome::UnknownExecution;
        };
        let owned = execution.owner_node_id == requester_node_id;
        let outranks = requester_tier.rank() >= execution.owner_tier.rank();
        if !owned && !outranks {
            let reason = format!(
                "peer '{requester_node_id}' (tier {requester_tier}) is neither the owner '{}' nor at or above its tier {}",
                execution.owner_node_id, execution.owner_tier,
            );
            drop(tokens);
            Self::journal_refusal(execution_id, requester_node_id, &reason);
            return AbortOutcome::Refused { reason };
        }
        let execution = tokens.remove(execution_id).expect("checked above");
        let _ = execution.tx.send(true);
        AbortOutcome::Delivered
    }

    /// Warn-level journal + fleet-feed audit record for a refused abort, so
    /// operators see cancellation attempts against work a peer does not own.
    fn journal_refusal(execution_id: &str, requester_node_id: &str, reason: &str) {
        crate::log_lifecycle!(
            warn,
            "[mesh-abort] [warn] abort for execution '{execution_id}' from peer '{requester_node_id}' refused: {reason}"
        );
        emit_global(
            FeedEvent::new(EventKind::RemoteToolExecuted)
                .node(requester_node_id)
                .correlation_id(execution_id.to_string())
                .extra("tool", serde_json::json!("distributed_abort"))
                .extra("outcome", serde_json::json!("abort_refused"))
                .extra("detail", serde_json::json!(reason)),
        );
    }

    /// Unregisters a completed execution to free memory.
    pub async fn unregister(&self, execution_id: &str) {
        self.active_tokens.write().await.remove(execution_id);
    }

    /// Returns the count of currently monitored executions.
    pub async fn active_count(&self) -> usize {
        self.active_tokens.read().await.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn test_distributed_abort_signal_propagation() {
        let handler = DistributedAbortHandler::new();

        let mut rx = handler
            .register("task-build-matrix", "peer-a", TrustTier::Director)
            .await;
        assert!(!*rx.borrow());

        assert_eq!(
            handler
                .trigger_abort("task-build-matrix", "peer-a", TrustTier::Director)
                .await,
            AbortOutcome::Delivered
        );
        assert!(*rx.borrow_and_update());

        // Aborting non-existent task reports unknown
        assert_eq!(
            handler
                .trigger_abort("task-build-matrix", "peer-a", TrustTier::Director)
                .await,
            AbortOutcome::UnknownExecution
        );
    }

    /// Issue #448: a peer that neither owns the execution nor is at or above
    /// the owner's tier is refused; the refusal is journalled (stderr + feed
    /// event) and the execution keeps running.
    #[tokio::test]
    async fn test_abort_refused_for_below_tier_non_owner() {
        let handler = DistributedAbortHandler::new();
        let mut rx = handler
            .register("exec-1", "owner-peer", TrustTier::Worker)
            .await;

        // Lower-tier non-owner: refused, execution survives.
        let outcome = handler
            .trigger_abort("exec-1", "observer-peer", TrustTier::Observer)
            .await;
        assert!(
            matches!(outcome, AbortOutcome::Refused { .. }),
            "non-owner below the owner's tier must be refused: {outcome:?}"
        );
        assert!(!*rx.borrow_and_update(), "execution must keep running");
        assert_eq!(handler.active_count().await, 1);

        // The owner still cancels its own execution.
        assert_eq!(
            handler
                .trigger_abort("exec-1", "owner-peer", TrustTier::Worker)
                .await,
            AbortOutcome::Delivered
        );
        assert!(*rx.borrow_and_update());
    }

    /// Issue #448: a peer AT OR ABOVE the owner's tier may cancel work it
    /// does not own (operator override path) — including an equal-tier peer.
    #[tokio::test]
    async fn test_abort_allowed_for_peer_at_or_above_owner_tier() {
        let handler = DistributedAbortHandler::new();
        let mut rx = handler
            .register("exec-2", "worker-peer", TrustTier::Worker)
            .await;

        assert_eq!(
            handler
                .trigger_abort("exec-2", "stranger-worker", TrustTier::Worker)
                .await,
            AbortOutcome::Delivered
        );
        assert!(*rx.borrow_and_update());

        let mut rx2 = handler
            .register("exec-3", "worker-peer", TrustTier::Worker)
            .await;
        assert_eq!(
            handler
                .trigger_abort("exec-3", "director-peer", TrustTier::Director)
                .await,
            AbortOutcome::Delivered
        );
        assert!(*rx2.borrow_and_update());
    }
}
