//! Gateway-side validation of browser permission decisions, ported from
//! `gateways/web/src/permissionGate.ts`.
//!
//! The browser supplies only `{ tool_use_id, decision }`. `allow_always` is
//! honored only for an id the daemon actually asked about (tracked from its
//! `permission_request` stream event), and the durable rule is derived from
//! that request's recorded tool name — never from browser input. Rule syntax
//! in the recorded name refuses the grant (fail closed).

use std::collections::VecDeque;

/// The daemon's permission-decision vocabulary.
pub const PERMISSION_DECISIONS: [&str; 3] = ["allow", "allow_always", "deny"];

pub fn is_permission_decision(value: &str) -> bool {
    PERMISSION_DECISIONS.contains(&value)
}

/// Maximum length of a tool identifier eligible for a durable `allow_always`
/// rule. Matches composite MCP tool names (`mcp__<server>__<tool>`), which
/// routinely exceed 64 characters.
pub const MAX_PERMISSION_TOOL_NAME_LEN: usize = 128;

/// A strict tool-name match derived from the daemon's pending request. Tool
/// names are plain identifiers (including `-`, which MCP segment sanitization
/// preserves in `mcp__<server>__<tool>`): rule syntax, whitespace or
/// implausible length is refused rather than persisted.
pub fn derive_permission_rule(tool_name: &str) -> Option<String> {
    let trimmed = tool_name.trim();
    if trimmed.is_empty()
        || trimmed.len() > MAX_PERMISSION_TOOL_NAME_LEN
        || !trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        return None;
    }
    Some(trimmed.to_owned())
}

/// Per-connection tracker of the daemon's outstanding permission requests.
/// Capped FIFO so a daemon burst cannot grow it without bound; the tracker
/// dies with the socket.
pub struct PendingPermissionTracker {
    /// `(tool_use_id, tool_name)` in insertion order.
    pending: VecDeque<(String, String)>,
    cap: usize,
}

impl PendingPermissionTracker {
    pub fn new(cap: usize) -> Self {
        Self {
            pending: VecDeque::new(),
            cap: cap.max(1),
        }
    }

    pub fn len(&self) -> usize {
        self.pending.len()
    }

    pub fn is_empty(&self) -> bool {
        self.pending.is_empty()
    }

    /// Record a daemon `permission_request`. Empty ids/names are ignored;
    /// re-recording an id refreshes its tool name without growing the queue.
    pub fn record(&mut self, tool_use_id: &str, tool_name: &str) {
        if tool_use_id.is_empty() || tool_name.is_empty() {
            return;
        }
        if let Some(entry) = self.pending.iter_mut().find(|(id, _)| id == tool_use_id) {
            entry.1 = tool_name.to_owned();
            return;
        }
        if self.pending.len() >= self.cap {
            self.pending.pop_front();
        }
        self.pending
            .push_back((tool_use_id.to_owned(), tool_name.to_owned()));
    }

    /// Consume the pending request for a `tool_use_id`, if any.
    pub fn take(&mut self, tool_use_id: &str) -> Option<String> {
        let index = self.pending.iter().position(|(id, _)| id == tool_use_id)?;
        self.pending.remove(index).map(|(_, name)| name)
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
