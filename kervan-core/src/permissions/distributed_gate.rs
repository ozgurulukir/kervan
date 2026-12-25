// Distributed Consent Gate - Plan 23D
//
// Invariant: Privileged or system-mutating tool executions across node boundaries
// require operator approval. Execution suspends and presents an interactive prompt
// to the operator. Fails closed upon rejection or timeout (120s).

use crate::tools::trait_def::ExecutionLocality;
use crate::utils::time::now_secs;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;
use thiserror::Error;
use tokio::sync::{oneshot, RwLock};

/// Default timeout duration for operator consent (120 seconds).
pub const DEFAULT_CONSENT_TIMEOUT_SECS: u64 = 120;

/// Risk tier classifying the operational impact of a requested tool call.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum RiskTier {
    Low = 0,
    Medium = 1,
    High = 2,
    Critical = 3,
}

impl RiskTier {
    /// Returns true if this tier represents an elevated risk requiring explicit consent.
    pub fn is_elevated(&self) -> bool {
        *self >= RiskTier::Medium
    }
}

/// Operator decision regarding a cross-node tool execution request.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "decision", rename_all = "snake_case")]
pub enum ConsentDecision {
    AllowOnce,
    AllowSession,
    Deny { reason: String },
}

/// Request presented to the operator when an agent attempts a privileged cross-node action.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct CrossNodeConsentRequest {
    pub request_id: String,
    pub originating_node_id: String,
    pub executing_node_id: String,
    pub agent_name: String,
    pub tool_name: String,
    pub locality: ExecutionLocality,
    pub command_summary: String,
    pub risk_tier: RiskTier,
    pub requested_at: u64,
}

#[derive(Error, Debug, PartialEq, Eq)]
pub enum DistributedConsentError {
    #[error("Operator denied cross-node execution: {0}")]
    Denied(String),
    #[error("Operator consent request timed out after {0}s")]
    Timeout(u64),
    #[error("Consent channel closed before operator decision was received")]
    ChannelClosed,
}

type PendingConsentEntry = (CrossNodeConsentRequest, oneshot::Sender<ConsentDecision>);

/// Drop guard that removes a pending consent entry if the awaiting future is
/// cancelled before receiving a decision or timing out.
struct PendingCleanupGuard {
    pending: Arc<RwLock<HashMap<String, PendingConsentEntry>>>,
    request_id: String,
    active: bool,
}

impl PendingCleanupGuard {
    fn new(pending: Arc<RwLock<HashMap<String, PendingConsentEntry>>>, request_id: String) -> Self {
        Self {
            pending,
            request_id,
            active: true,
        }
    }

    fn disarm(&mut self) {
        self.active = false;
    }
}

impl Drop for PendingCleanupGuard {
    fn drop(&mut self) {
        if !self.active {
            return;
        }
        if let Ok(mut guard) = self.pending.try_write() {
            guard.remove(&self.request_id);
        } else {
            let pending = Arc::clone(&self.pending);
            let request_id = std::mem::take(&mut self.request_id);
            if let Ok(handle) = tokio::runtime::Handle::try_current() {
                handle.spawn(async move {
                    pending.write().await.remove(&request_id);
                });
            }
        }
    }
}

/// Key for session-scoped consent approvals: `(originating_node_id, executing_node_id, tool_name)`.
type SessionAllowlistKey = (String, String, String);

/// Thread-safe coordinator managing interactive cross-node permission requests.
#[derive(Clone)]
pub struct DistributedConsentGate {
    pending: Arc<RwLock<HashMap<String, PendingConsentEntry>>>,
    /// Maps `(originating_node_id, executing_node_id, tool_name)` to the maximum approved
    /// `RiskTier` for the session (`Critical` is never cached).
    session_allowlist: Arc<RwLock<HashMap<SessionAllowlistKey, RiskTier>>>,
    timeout_duration: Duration,
}

impl Default for DistributedConsentGate {
    fn default() -> Self {
        Self::new(Duration::from_secs(DEFAULT_CONSENT_TIMEOUT_SECS))
    }
}

impl DistributedConsentGate {
    /// Creates a new DistributedConsentGate with the given timeout ceiling.
    pub fn new(timeout_duration: Duration) -> Self {
        Self {
            pending: Arc::new(RwLock::new(HashMap::new())),
            session_allowlist: Arc::new(RwLock::new(HashMap::new())),
            timeout_duration,
        }
    }

    /// Checks if an originating + executing node + tool triple has been pre-approved for the
    /// duration of the current session at or above `risk_tier`. `Critical` risk is never
    /// auto-approved by the session allowlist.
    pub async fn is_session_allowed(
        &self,
        originating_node_id: &str,
        executing_node_id: &str,
        tool_name: &str,
        risk_tier: RiskTier,
    ) -> bool {
        if risk_tier >= RiskTier::Critical {
            return false;
        }
        let key = (
            originating_node_id.to_string(),
            executing_node_id.to_string(),
            tool_name.to_string(),
        );
        self.session_allowlist
            .read()
            .await
            .get(&key)
            .is_some_and(|&approved_tier| risk_tier <= approved_tier)
    }

    /// Registers a consent request and returns a receiver to await the operator's decision.
    pub async fn register_request(
        &self,
        req: CrossNodeConsentRequest,
    ) -> oneshot::Receiver<ConsentDecision> {
        let (tx, rx) = oneshot::channel();
        self.pending
            .write()
            .await
            .insert(req.request_id.clone(), (req, tx));
        rx
    }

    /// Submits an operator's decision for a pending request. Returns true if delivered.
    pub async fn respond(&self, request_id: &str, decision: ConsentDecision) -> bool {
        let entry = self.pending.write().await.remove(request_id);
        if let Some((req, tx)) = entry {
            if decision == ConsentDecision::AllowSession && req.risk_tier < RiskTier::Critical {
                let key = (
                    req.originating_node_id.clone(),
                    req.executing_node_id.clone(),
                    req.tool_name.clone(),
                );
                let mut allowlist = self.session_allowlist.write().await;
                allowlist
                    .entry(key)
                    .and_modify(|existing| {
                        if req.risk_tier > *existing {
                            *existing = req.risk_tier;
                        }
                    })
                    .or_insert(req.risk_tier);
            }
            tx.send(decision).is_ok()
        } else {
            false
        }
    }

    /// Requests operator consent, returning `Ok(())` if allowed or `Err` if denied / timed out.
    #[allow(clippy::too_many_arguments)]
    pub async fn check_or_request_consent(
        &self,
        originating_node_id: &str,
        executing_node_id: &str,
        agent_name: &str,
        tool_name: &str,
        locality: ExecutionLocality,
        command_summary: &str,
        risk_tier: RiskTier,
    ) -> Result<(), DistributedConsentError> {
        // 1. If Low risk, allow immediately
        if !risk_tier.is_elevated() {
            return Ok(());
        }

        // 2. Check session allowlist (scoped by originating node, executing node, tool, and risk tier; Critical never cached)
        if self
            .is_session_allowed(originating_node_id, executing_node_id, tool_name, risk_tier)
            .await
        {
            return Ok(());
        }

        // 3. Register request with cancellation cleanup guard
        let request_id = format!("consent-{}", uuid::Uuid::new_v4());
        let req = CrossNodeConsentRequest {
            request_id: request_id.clone(),
            originating_node_id: originating_node_id.to_string(),
            executing_node_id: executing_node_id.to_string(),
            agent_name: agent_name.to_string(),
            tool_name: tool_name.to_string(),
            locality,
            command_summary: command_summary.to_string(),
            risk_tier,
            requested_at: now_secs(),
        };

        let rx = self.register_request(req).await;
        let mut cleanup = PendingCleanupGuard::new(Arc::clone(&self.pending), request_id.clone());

        // 4. Await decision with timeout
        let result = match tokio::time::timeout(self.timeout_duration, rx).await {
            Ok(Ok(ConsentDecision::AllowOnce)) => Ok(()),
            Ok(Ok(ConsentDecision::AllowSession)) => Ok(()),
            Ok(Ok(ConsentDecision::Deny { reason })) => {
                Err(DistributedConsentError::Denied(reason))
            }
            Ok(Err(_)) => Err(DistributedConsentError::ChannelClosed),
            Err(_) => {
                self.pending.write().await.remove(&request_id);
                Err(DistributedConsentError::Timeout(
                    self.timeout_duration.as_secs(),
                ))
            }
        };
        cleanup.disarm();
        result
    }

    /// Lists all currently pending consent requests awaiting operator decision.
    pub async fn list_pending(&self) -> Vec<CrossNodeConsentRequest> {
        self.pending
            .read()
            .await
            .values()
            .map(|(req, _)| req.clone())
            .collect()
    }

    /// Number of pending requests.
    pub async fn pending_count(&self) -> usize {
        self.pending.read().await.len()
    }

    /// Clears the session allowlist.
    pub async fn clear_session_allowlist(&self) {
        self.session_allowlist.write().await.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn test_consent_gate_allow_once_and_deny() {
        let gate = DistributedConsentGate::new(Duration::from_secs(5));

        // 1. Low risk passes immediately
        let low_res = gate
            .check_or_request_consent(
                "node-a",
                "node-b",
                "architect",
                "read_file",
                ExecutionLocality::Local,
                "read_file('src/lib.rs')",
                RiskTier::Low,
            )
            .await;
        assert!(low_res.is_ok());

        // 2. High risk prompts and allows
        let gate_clone = gate.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(50)).await;
            let pending = gate_clone.list_pending().await;
            assert_eq!(pending.len(), 1);
            let req_id = &pending[0].request_id;
            assert!(gate_clone.respond(req_id, ConsentDecision::AllowOnce).await);
        });

        let high_res = gate
            .check_or_request_consent(
                "node-a",
                "node-b",
                "builder",
                "bash",
                ExecutionLocality::Remote {
                    node_urn: "urn:kervan:node:b".to_string(),
                    node_alias: "node-b".to_string(),
                    owner_pubkey_hex: "01020304".to_string(),
                },
                "bash('cargo build --release')",
                RiskTier::High,
            )
            .await;
        assert!(high_res.is_ok());

        // 3. High risk prompts and gets denied
        let gate_clone2 = gate.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(50)).await;
            let pending = gate_clone2.list_pending().await;
            let req_id = &pending[0].request_id;
            gate_clone2
                .respond(
                    req_id,
                    ConsentDecision::Deny {
                        reason: "Untrusted command".to_string(),
                    },
                )
                .await;
        });

        let deny_res = gate
            .check_or_request_consent(
                "node-a",
                "node-b",
                "builder",
                "bash",
                ExecutionLocality::Local,
                "bash('rm -rf /')",
                RiskTier::Critical,
            )
            .await;
        assert!(matches!(deny_res, Err(DistributedConsentError::Denied(_))));
    }

    #[tokio::test]
    async fn test_consent_gate_allow_session_caches_approval() {
        let gate = DistributedConsentGate::new(Duration::from_secs(5));

        let gate_clone = gate.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(50)).await;
            let pending = gate_clone.list_pending().await;
            let req_id = &pending[0].request_id;
            gate_clone
                .respond(req_id, ConsentDecision::AllowSession)
                .await;
        });

        let first = gate
            .check_or_request_consent(
                "node-a",
                "gpu-server",
                "optimizer",
                "cuda_benchmark",
                ExecutionLocality::Local,
                "benchmark()",
                RiskTier::Medium,
            )
            .await;
        assert!(first.is_ok());

        // Second call with same node and tool passes immediately without prompt
        let second = gate
            .check_or_request_consent(
                "node-a",
                "gpu-server",
                "optimizer",
                "cuda_benchmark",
                ExecutionLocality::Local,
                "benchmark()",
                RiskTier::Medium,
            )
            .await;
        assert!(second.is_ok());
        assert_eq!(gate.pending_count().await, 0);
    }

    #[tokio::test]
    async fn test_allow_session_does_not_escalate_across_risk_tiers() {
        let gate = DistributedConsentGate::new(Duration::from_millis(150));

        // Approve Medium with AllowSession
        let gate_clone = gate.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(20)).await;
            let pending = gate_clone.list_pending().await;
            gate_clone
                .respond(&pending[0].request_id, ConsentDecision::AllowSession)
                .await;
        });

        let med = gate
            .check_or_request_consent(
                "node-a",
                "node-b",
                "builder",
                "bash",
                ExecutionLocality::Local,
                "medium op",
                RiskTier::Medium,
            )
            .await;
        assert!(med.is_ok());
        assert!(
            gate.is_session_allowed("node-a", "node-b", "bash", RiskTier::Medium)
                .await
        );
        assert!(
            !gate
                .is_session_allowed("node-a", "node-b", "bash", RiskTier::High)
                .await
        );
        assert!(
            !gate
                .is_session_allowed("node-a", "node-b", "bash", RiskTier::Critical)
                .await
        );

        // High risk must NOT be auto-approved (times out without operator response)
        let high = gate
            .check_or_request_consent(
                "node-a",
                "node-b",
                "builder",
                "bash",
                ExecutionLocality::Local,
                "high op",
                RiskTier::High,
            )
            .await;
        assert!(matches!(high, Err(DistributedConsentError::Timeout(_))));

        // Critical risk with AllowSession must never be cached in session_allowlist
        let gate_clone2 = gate.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(20)).await;
            let pending = gate_clone2.list_pending().await;
            gate_clone2
                .respond(&pending[0].request_id, ConsentDecision::AllowSession)
                .await;
        });
        let crit = gate
            .check_or_request_consent(
                "node-a",
                "node-b",
                "builder",
                "bash",
                ExecutionLocality::Local,
                "critical op",
                RiskTier::Critical,
            )
            .await;
        assert!(crit.is_ok());
        assert!(
            !gate
                .is_session_allowed("node-a", "node-b", "bash", RiskTier::Critical)
                .await
        );
    }

    #[tokio::test]
    async fn test_allow_session_scoped_by_originating_node_id() {
        let gate = DistributedConsentGate::new(Duration::from_millis(150));

        // Approve Medium with AllowSession for originating_node_id = "node-a"
        let gate_clone = gate.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(20)).await;
            let pending = gate_clone.list_pending().await;
            gate_clone
                .respond(&pending[0].request_id, ConsentDecision::AllowSession)
                .await;
        });

        let from_a = gate
            .check_or_request_consent(
                "node-a",
                "node-b",
                "builder",
                "bash",
                ExecutionLocality::Local,
                "medium op",
                RiskTier::Medium,
            )
            .await;
        assert!(from_a.is_ok());

        // Same originating node is allowed without re-prompting
        assert!(
            gate.is_session_allowed("node-a", "node-b", "bash", RiskTier::Medium)
                .await
        );
        // Different originating node is NOT allowed by node-a's session grant
        assert!(
            !gate
                .is_session_allowed("node-c", "node-b", "bash", RiskTier::Medium)
                .await
        );
        let from_c = gate
            .check_or_request_consent(
                "node-c",
                "node-b",
                "builder",
                "bash",
                ExecutionLocality::Local,
                "medium op",
                RiskTier::Medium,
            )
            .await;
        assert!(matches!(from_c, Err(DistributedConsentError::Timeout(_))));
    }

    #[tokio::test]
    async fn test_cancelled_consent_request_cleans_up_pending() {
        let gate = DistributedConsentGate::new(Duration::from_secs(30));
        let gate_clone = gate.clone();

        let handle = tokio::spawn(async move {
            let _ = gate_clone
                .check_or_request_consent(
                    "node-a",
                    "node-b",
                    "builder",
                    "bash",
                    ExecutionLocality::Local,
                    "long wait",
                    RiskTier::High,
                )
                .await;
        });

        // Wait until the request is registered
        for _ in 0..50 {
            if gate.pending_count().await == 1 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(gate.pending_count().await, 1);

        // Cancel the task and verify the drop guard removes the pending entry
        handle.abort();
        let _ = handle.await;
        assert_eq!(gate.pending_count().await, 0);
    }
}
