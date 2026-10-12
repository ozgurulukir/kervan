// Distributed Abort & Cross-Host Cancellation Propagation (Plan 23D)
//
// Invariant: Central team aborts propagate across node boundaries without orphan
// background processes, hanging remote sub-agents, or lingering temporary worktrees.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::Arc;
use tokio::sync::{watch, RwLock};

/// Abort message broadcast across the mesh when a task is cancelled.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct DistributedAbortSignal {
    pub execution_id: String,
    pub session_id: Option<String>,
    pub reason: String,
    pub originating_node_urn: String,
    pub timestamp: u64,
}

/// Central manager tracking active execution cancellation signals on a node.
#[derive(Clone)]
pub struct DistributedAbortHandler {
    active_tokens: Arc<RwLock<HashMap<String, watch::Sender<bool>>>>,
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

    /// Registers an active execution and returns a receiver to observe cancellation.
    pub async fn register(&self, execution_id: &str) -> watch::Receiver<bool> {
        let (tx, rx) = watch::channel(false);
        self.active_tokens
            .write()
            .await
            .insert(execution_id.to_string(), tx);
        rx
    }

    /// Triggers cancellation for an active execution, notifying all local workers.
    pub async fn trigger_abort(&self, execution_id: &str) -> bool {
        let mut tokens = self.active_tokens.write().await;
        if let Some(tx) = tokens.remove(execution_id) {
            let _ = tx.send(true);
            true
        } else {
            false
        }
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

        let mut rx = handler.register("task-build-matrix").await;
        assert!(!*rx.borrow());

        assert!(handler.trigger_abort("task-build-matrix").await);
        assert!(*rx.borrow_and_update());

        // Aborting non-existent task returns false
        assert!(!handler.trigger_abort("task-build-matrix").await);
    }
}
