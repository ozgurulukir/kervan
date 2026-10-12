// Distributed Consent Gate ("Rıza Kapısı") - Plan 23D
//
// Invariant: Privileged or system-mutating tool executions across node boundaries
// require operator approval. Execution suspends and presents an interactive prompt
// to the operator. Fails closed upon rejection or timeout (120s).

use crate::tools::trait_def::ExecutionLocality;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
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

/// Thread-safe coordinator managing interactive cross-node permission requests.
#[derive(Clone)]
pub struct DistributedConsentGate {
    pending: Arc<RwLock<HashMap<String, PendingConsentEntry>>>,
    session_allowlist: Arc<RwLock<HashSet<String>>>,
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
            session_allowlist: Arc::new(RwLock::new(HashSet::new())),
            timeout_duration,
        }
    }

    /// Checks if a node + tool pair has been pre-approved for the duration of the current session.
    pub async fn is_session_allowed(&self, node_id: &str, tool_name: &str) -> bool {
        let key = format!("{}:{}", node_id, tool_name);
        self.session_allowlist.read().await.contains(&key)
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
            if decision == ConsentDecision::AllowSession {
                let key = format!("{}:{}", req.executing_node_id, req.tool_name);
                self.session_allowlist.write().await.insert(key);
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

        // 2. Check session allowlist
        if self.is_session_allowed(executing_node_id, tool_name).await {
            return Ok(());
        }

        // 3. Register request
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
            requested_at: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs(),
        };

        let rx = self.register_request(req).await;

        // 4. Await decision with timeout
        match tokio::time::timeout(self.timeout_duration, rx).await {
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
        }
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
                    node_urn: "urn:baoclaw:node:b".to_string(),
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
}
