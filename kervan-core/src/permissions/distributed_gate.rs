// Distributed Consent Gate - Plan 23D
//
// Invariant: Privileged or system-mutating tool executions across node boundaries
// require operator approval. Execution suspends and presents an interactive prompt
// to the operator. Fails closed upon rejection or timeout (120s).

use crate::brand::NODE_URN_PREFIX;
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

/// Default lifetime of an `AllowSession` grant before it expires (#1396).
/// Bounds how long a cached approval survives on a long-lived daemon.
pub const DEFAULT_SESSION_ALLOWLIST_TTL: Duration = Duration::from_secs(15 * 60);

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

struct SessionAllowlistEntry {
    approved_tier: RiskTier,
    granted_at: std::time::Instant,
}

/// Thread-safe coordinator managing interactive cross-node permission requests.
#[derive(Clone)]
pub struct DistributedConsentGate {
    pending: Arc<RwLock<HashMap<String, PendingConsentEntry>>>,
    /// Maps `(originating_node_id, executing_node_id, tool_name)` to the maximum approved
    /// `RiskTier` and the time of approval (`Critical` is never cached).
    session_allowlist: Arc<RwLock<HashMap<SessionAllowlistKey, SessionAllowlistEntry>>>,
    timeout_duration: Duration,
    session_allowlist_ttl: Duration,
}

impl Default for DistributedConsentGate {
    fn default() -> Self {
        Self::new(Duration::from_secs(DEFAULT_CONSENT_TIMEOUT_SECS))
    }
}

impl DistributedConsentGate {
    /// Creates a new DistributedConsentGate with the given timeout ceiling.
    pub fn new(timeout_duration: Duration) -> Self {
        Self::with_session_allowlist_ttl(timeout_duration, DEFAULT_SESSION_ALLOWLIST_TTL)
    }

    /// Creates a gate with an explicit session-allowlist TTL (test/ops seam).
    pub fn with_session_allowlist_ttl(
        timeout_duration: Duration,
        session_allowlist_ttl: Duration,
    ) -> Self {
        Self {
            pending: Arc::new(RwLock::new(HashMap::new())),
            session_allowlist: Arc::new(RwLock::new(HashMap::new())),
            timeout_duration,
            session_allowlist_ttl,
        }
    }

    /// Checks if an originating + executing node + tool triple has been pre-approved for the
    /// current session at or above `risk_tier`, within `session_allowlist_ttl` of approval.
    /// Expired entries are pruned on check. `Critical` risk is never auto-approved.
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
        let mut allowlist = self.session_allowlist.write().await;
        let now = std::time::Instant::now();
        let Some(entry) = allowlist.get(&key) else {
            return false;
        };
        if now.saturating_duration_since(entry.granted_at) >= self.session_allowlist_ttl {
            allowlist.remove(&key);
            return false;
        }
        risk_tier <= entry.approved_tier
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
                let now = std::time::Instant::now();
                allowlist
                    .entry(key)
                    .and_modify(|existing| {
                        if req.risk_tier > existing.approved_tier {
                            existing.approved_tier = req.risk_tier;
                        }
                        existing.granted_at = now;
                    })
                    .or_insert(SessionAllowlistEntry {
                        approved_tier: req.risk_tier,
                        granted_at: now,
                    });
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

    /// Revokes a peer's session approvals on disconnect (#1396), accepting bare node ids and URNs.
    pub async fn clear_session_allowlist_for_origin(&self, originating_node_id: &str) {
        let bare = originating_node_id
            .strip_prefix(NODE_URN_PREFIX)
            .unwrap_or(originating_node_id);
        self.session_allowlist
            .write()
            .await
            .retain(|(origin, _, _), _| {
                origin.strip_prefix(NODE_URN_PREFIX).unwrap_or(origin) != bare
            });
    }
}

#[cfg(test)]
#[path = "distributed_gate_tests.rs"]
mod tests;
