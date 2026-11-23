use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::{Arc, RwLock};
use tokio::sync::oneshot;

/// User's permission decision sent from CLI
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type")]
pub enum PermissionDecision {
    #[serde(rename = "allow")]
    Allow,
    #[serde(rename = "deny")]
    Deny,
    #[serde(rename = "allow_always")]
    AllowAlways {
        #[serde(skip_serializing_if = "Option::is_none")]
        rule: Option<String>,
    },
}

/// Permission decision channel — maintained in QueryEngine,
/// used by ToolExecutor to wait for user responses.
/// Pending prompts are keyed by the session that raised them plus the
/// tool-use id, so a response from a different session cannot approve a
/// destructive prompt it merely learned the id of (ids appear in transcripts
/// and gateway messages).
pub type PendingKey = (String, String);

#[derive(Clone)]
pub struct PermissionGate {
    pending: Arc<RwLock<HashMap<PendingKey, oneshot::Sender<PermissionDecision>>>>,
}

impl PermissionGate {
    pub fn new() -> Self {
        Self {
            pending: Arc::new(RwLock::new(HashMap::new())),
        }
    }

    fn write_pending(
        &self,
    ) -> std::sync::RwLockWriteGuard<'_, HashMap<PendingKey, oneshot::Sender<PermissionDecision>>>
    {
        self.pending.write().unwrap_or_else(|e| e.into_inner())
    }

    fn read_pending(
        &self,
    ) -> std::sync::RwLockReadGuard<'_, HashMap<PendingKey, oneshot::Sender<PermissionDecision>>>
    {
        self.pending.read().unwrap_or_else(|e| e.into_inner())
    }

    /// Register a pending permission request, returns a receiver to await the decision.
    pub fn request(
        &self,
        session_id: &str,
        tool_use_id: &str,
    ) -> oneshot::Receiver<PermissionDecision> {
        let (tx, rx) = oneshot::channel();
        self.write_pending()
            .insert((session_id.to_string(), tool_use_id.to_string()), tx);
        rx
    }

    /// Submit a user's permission decision. Only the session that raised the
    /// prompt may answer it. Returns true if the decision was delivered.
    pub fn respond(
        &self,
        session_id: &str,
        tool_use_id: &str,
        decision: PermissionDecision,
    ) -> bool {
        let key = (session_id.to_string(), tool_use_id.to_string());
        if let Some(tx) = self.write_pending().remove(&key) {
            tx.send(decision).is_ok()
        } else {
            false
        }
    }

    /// Retire a pending prompt without a decision — the ask timeout expired
    /// and the executor has already resolved to Deny. Without this the
    /// sender stays in the map forever (#636): the prompt keeps counting as
    /// pending and a late operator response is delivered to nobody.
    /// Returns true if a pending prompt was removed.
    pub fn cancel(&self, session_id: &str, tool_use_id: &str) -> bool {
        let key = (session_id.to_string(), tool_use_id.to_string());
        self.write_pending().remove(&key).is_some()
    }

    /// Returns the number of pending permission requests.
    pub fn pending_count(&self) -> usize {
        self.read_pending().len()
    }
}

impl Default for PermissionGate {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn test_request_respond_pair() {
        let gate = PermissionGate::new();
        let rx = gate.request("s1", "tu_001");
        assert_eq!(gate.pending_count(), 1);

        let sent = gate.respond("s1", "tu_001", PermissionDecision::Allow);
        assert!(sent);
        assert_eq!(gate.pending_count(), 0);

        let decision = rx.await.unwrap();
        assert_eq!(decision, PermissionDecision::Allow);
    }

    #[tokio::test]
    async fn test_respond_deny() {
        let gate = PermissionGate::new();
        let rx = gate.request("s1", "tu_002");

        gate.respond("s1", "tu_002", PermissionDecision::Deny);
        let decision = rx.await.unwrap();
        assert_eq!(decision, PermissionDecision::Deny);
    }

    #[tokio::test]
    async fn test_respond_allow_always() {
        let gate = PermissionGate::new();
        let rx = gate.request("s1", "tu_003");

        gate.respond(
            "s1",
            "tu_003",
            PermissionDecision::AllowAlways {
                rule: Some("Bash(git *)".to_string()),
            },
        );
        let decision = rx.await.unwrap();
        match decision {
            PermissionDecision::AllowAlways { rule } => {
                assert_eq!(rule, Some("Bash(git *)".to_string()));
            }
            _ => panic!("Expected AllowAlways"),
        }
    }

    #[tokio::test]
    async fn test_respond_unknown_id_returns_false() {
        let gate = PermissionGate::new();
        let sent = gate.respond("s1", "nonexistent", PermissionDecision::Allow);
        assert!(!sent);
    }

    #[tokio::test]
    async fn test_concurrent_requests() {
        let gate = PermissionGate::new();
        let rx1 = gate.request("s1", "tu_a");
        let rx2 = gate.request("s1", "tu_b");
        let rx3 = gate.request("s1", "tu_c");
        assert_eq!(gate.pending_count(), 3);

        gate.respond("s1", "tu_b", PermissionDecision::Deny);
        gate.respond("s1", "tu_a", PermissionDecision::Allow);
        gate.respond("s1", "tu_c", PermissionDecision::AllowAlways { rule: None });

        assert_eq!(rx1.await.unwrap(), PermissionDecision::Allow);
        assert_eq!(rx2.await.unwrap(), PermissionDecision::Deny);
        assert_eq!(
            rx3.await.unwrap(),
            PermissionDecision::AllowAlways { rule: None }
        );
        assert_eq!(gate.pending_count(), 0);
    }

    #[tokio::test]
    async fn test_dropped_receiver_respond_returns_false() {
        let gate = PermissionGate::new();
        let rx = gate.request("s1", "tu_drop");
        drop(rx); // receiver dropped before respond

        let sent = gate.respond("s1", "tu_drop", PermissionDecision::Allow);
        assert!(!sent); // send fails because receiver is gone
    }

    #[test]
    fn test_clone_shares_state() {
        let gate = PermissionGate::new();
        let gate2 = gate.clone();
        let _rx = gate.request("s1", "tu_shared");
        assert_eq!(gate2.pending_count(), 1);
    }

    #[test]
    fn test_default_creates_empty_gate() {
        let gate = PermissionGate::default();
        assert_eq!(gate.pending_count(), 0);
    }

    #[tokio::test]
    async fn test_timeout_auto_deny() {
        let gate = PermissionGate::new();
        let rx = gate.request("s1", "tu_timeout");

        // Use a very short timeout to simulate the 5-minute timeout behavior
        let decision = match tokio::time::timeout(std::time::Duration::from_millis(10), rx).await {
            Ok(Ok(d)) => d,
            Ok(Err(_)) => PermissionDecision::Deny,
            Err(_) => PermissionDecision::Deny, // timeout → auto-deny
        };

        assert_eq!(decision, PermissionDecision::Deny);
    }

    #[tokio::test]
    async fn test_multiple_respond_same_id_second_fails() {
        let gate = PermissionGate::new();
        let rx = gate.request("s1", "tu_dup");

        let first = gate.respond("s1", "tu_dup", PermissionDecision::Allow);
        assert!(first);

        // Second respond for same id should fail (already removed)
        let second = gate.respond("s1", "tu_dup", PermissionDecision::Deny);
        assert!(!second);

        let decision = rx.await.unwrap();
        assert_eq!(decision, PermissionDecision::Allow);
    }

    #[tokio::test]
    async fn test_permission_decision_serialization() {
        let allow = PermissionDecision::Allow;
        let json = serde_json::to_value(&allow).unwrap();
        assert_eq!(json["type"], "allow");

        let deny = PermissionDecision::Deny;
        let json = serde_json::to_value(&deny).unwrap();
        assert_eq!(json["type"], "deny");

        let always = PermissionDecision::AllowAlways {
            rule: Some("Bash".to_string()),
        };
        let json = serde_json::to_value(&always).unwrap();
        assert_eq!(json["type"], "allow_always");
        assert_eq!(json["rule"], "Bash");
    }

    #[tokio::test]
    async fn cancel_retires_only_the_targeted_prompt() {
        let gate = PermissionGate::new();
        let rx = gate.request("s1", "tu_cancel");
        let _other = gate.request("s1", "tu_keep");

        assert!(gate.cancel("s1", "tu_cancel"));
        assert_eq!(gate.pending_count(), 1);

        // A late operator decision has nowhere stale to land.
        assert!(!gate.respond("s1", "tu_cancel", PermissionDecision::Allow));
        drop(rx);

        assert!(!gate.cancel("s1", "tu_cancel"), "second cancel is a no-op");
        assert!(gate.cancel("s1", "tu_keep"), "the other prompt survives");
    }

    #[tokio::test]
    async fn only_owning_session_can_answer_a_prompt() {
        let gate = PermissionGate::new();
        let rx = gate.request("session-a", "tu_shared_id");

        // A different session that learned the id cannot approve the prompt.
        assert!(!gate.respond("session-b", "tu_shared_id", PermissionDecision::Allow));
        assert_eq!(gate.pending_count(), 1);

        // The owning session can, and only once.
        assert!(gate.respond("session-a", "tu_shared_id", PermissionDecision::Deny));
        assert_eq!(gate.pending_count(), 0);
        assert_eq!(rx.await.unwrap(), PermissionDecision::Deny);
    }

    #[tokio::test]
    async fn same_tool_use_id_in_two_sessions_are_independent() {
        let gate = PermissionGate::new();
        let rx_a = gate.request("session-a", "tu_same");
        let rx_b = gate.request("session-b", "tu_same");
        assert_eq!(gate.pending_count(), 2);

        assert!(gate.respond("session-a", "tu_same", PermissionDecision::Allow));
        assert!(gate.respond("session-b", "tu_same", PermissionDecision::Deny));
        assert_eq!(rx_a.await.unwrap(), PermissionDecision::Allow);
        assert_eq!(rx_b.await.unwrap(), PermissionDecision::Deny);
    }
}
