//! Gateway-side validation of browser permission decisions (`permissionGate.ts`
//! port). A browser must never forge a durable blanket allow rule: the browser
//! supplies only `{ tool_use_id, decision }`, and any `allow_always` rule is
//! derived from the tool name recorded by the daemon's own
//! `permission_request` stream event — never from browser input.

use std::collections::{HashMap, VecDeque};

const PERMISSION_DECISIONS: [&str; 3] = ["allow", "allow_always", "deny"];

pub fn is_permission_decision(value: &str) -> bool {
    PERMISSION_DECISIONS.contains(&value)
}

/// Strict tool-name match for an `allow_always`. Tool names are plain
/// identifiers: rule syntax (wildcards, parentheses, whitespace) and
/// implausible lengths are refused rather than persisted.
pub fn derive_permission_rule(tool_name: &str) -> Option<String> {
    let name = tool_name.trim();
    if name.is_empty()
        || name.len() > 64
        || !name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
    {
        return None;
    }
    Some(name.to_owned())
}

/// One outstanding daemon permission request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingPermission {
    pub tool_name: String,
}

/// Per-connection tracker of outstanding requests, fed exclusively from the
/// daemon's `permission_request` events. Capped FIFO so a daemon burst cannot
/// grow it without bound; it dies with the connection.
pub struct PendingPermissionTracker {
    pending: HashMap<String, PendingPermission>,
    order: VecDeque<String>,
    cap: usize,
}

impl PendingPermissionTracker {
    pub fn new(cap: usize) -> Self {
        Self {
            pending: HashMap::new(),
            order: VecDeque::new(),
            cap: cap.max(1),
        }
    }

    /// Record a daemon request. Empty ids/names are ignored; the oldest entry
    /// is evicted when a new id would exceed the cap.
    pub fn record(&mut self, tool_use_id: &str, tool_name: &str) {
        if tool_use_id.is_empty() || tool_name.is_empty() {
            return;
        }
        if !self.pending.contains_key(tool_use_id) {
            if self.pending.len() >= self.cap {
                if let Some(oldest) = self.order.pop_front() {
                    self.pending.remove(&oldest);
                }
            }
            self.order.push_back(tool_use_id.to_owned());
        }
        self.pending.insert(
            tool_use_id.to_owned(),
            PendingPermission {
                tool_name: tool_name.to_owned(),
            },
        );
    }

    /// Take (consume) the pending request for a tool_use_id, if any.
    pub fn take(&mut self, tool_use_id: &str) -> Option<PendingPermission> {
        let entry = self.pending.remove(tool_use_id);
        if entry.is_some() {
            self.order.retain(|id| id != tool_use_id);
        }
        entry
    }

    /// The durable rule for an `allow_always`, derived from the recorded
    /// request. `None` when the id is unknown or its tool name is unsafe.
    pub fn rule_for(&mut self, tool_use_id: &str, decision: &str) -> Option<String> {
        if decision != "allow_always" {
            return None;
        }
        let recorded = self.take(tool_use_id)?;
        derive_permission_rule(&recorded.tool_name)
    }

    pub fn len(&self) -> usize {
        self.pending.len()
    }

    pub fn is_empty(&self) -> bool {
        self.pending.is_empty()
    }
}

impl Default for PendingPermissionTracker {
    fn default() -> Self {
        Self::new(256)
    }
}

#[cfg(test)]
#[path = "permission_gate_tests.rs"]
mod tests;
