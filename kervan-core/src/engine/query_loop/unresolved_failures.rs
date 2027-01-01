//! Unresolved tool-failure tracking for the query loop's final summary.
//!
//! A refused write can still be claimed as written by the final answer
//! (#1548): the refusal rides in the tool-result turn, but nothing re-states
//! it at the summary step, and the terminal result reports `complete`. This
//! module keeps the LAST error/refusal per attempt key (path when the call
//! carries one, else tool name + the whole normalized input), clears a key
//! only when a later call with the same key succeeds, and renders the
//! survivors as a system note the loop injects before asking for the final
//! answer. While any survivor remains the run ends `partial` (a synthetic
//! outcome handled by the loop, not stored); only a same-key success
//! clears it — a success on a different path, or an unrelated pathless
//! call, does not.

use std::collections::BTreeMap;

use serde_json::Value;

use crate::tools::execution_result::{ToolExecutionKind, ToolExecutionResult};
use crate::tools::executor::ToolUseRequest;

/// Cap on one failure detail in the injected note (chars, after masking).
const MAX_FAILURE_DETAIL_CHARS: usize = 400;
/// Cap on listed failures; the rest collapse into a count line.
const MAX_LISTED_FAILURES: usize = 10;
/// Input fields naming the target of a mutating call, in priority order.
const PATH_FIELDS: [&str; 4] = ["file_path", "path", "file", "notebook_path"];

/// One unresolved tool failure: the last error for its key.
#[derive(Debug, Clone, PartialEq)]
struct UnresolvedFailure {
    tool_name: String,
    key_label: String,
    detail: String,
    refused: bool,
}

/// Failures the run still owes the final summary, keyed by attempt key.
/// A later success for the same key resolves (removes) its entry.
#[derive(Debug, Default)]
pub(super) struct UnresolvedFailures {
    by_key: BTreeMap<String, UnresolvedFailure>,
}

impl UnresolvedFailures {
    pub(super) fn new() -> Self {
        Self::default()
    }

    pub(super) fn is_empty(&self) -> bool {
        self.by_key.is_empty()
    }

    /// Fold one completed tool turn into the ledger. A success clears its
    /// key; an error or refusal stores it (the last result per key wins).
    /// Aborts and health-blocked dispatches are turn state, not tool
    /// failures, and never enter the ledger.
    pub(super) fn note_turn(&mut self, uses: &[ToolUseRequest], results: &[ToolExecutionResult]) {
        for result in results {
            let input = uses
                .iter()
                .find(|u| u.id == result.tool_use_id)
                .map(|u| &u.input);
            let (key, label) = attempt_key(&result.tool_name, input);
            match result.kind {
                ToolExecutionKind::Aborted | ToolExecutionKind::Blocked => {}
                _ if !result.is_error => {
                    self.by_key.remove(&key);
                }
                _ => {
                    self.by_key.insert(
                        key,
                        UnresolvedFailure {
                            tool_name: result.tool_name.clone(),
                            key_label: label,
                            detail: failure_detail(&result.output),
                            refused: result.kind == ToolExecutionKind::Refused,
                        },
                    );
                }
            }
        }
    }

    /// System note for the summary step, or None when nothing is owed.
    /// Deterministic order (key order) so tests and transcripts are stable.
    pub(super) fn render(&self) -> Option<String> {
        if self.by_key.is_empty() {
            return None;
        }
        let mut lines = vec![
            "[System: Unresolved tool failures from this run. The LAST result for each item below was an error or a \
             refusal, so that operation did NOT complete. Do not claim it succeeded, was written, or was applied. \
             In your final answer, state plainly that it failed/was refused (with the reason) and mark the affected \
             work as not done.]"
                .to_string(),
        ];
        for failure in self.by_key.values().take(MAX_LISTED_FAILURES) {
            let target = if failure.key_label == failure.tool_name {
                String::new()
            } else {
                format!(" for {}", failure.key_label)
            };
            lines.push(format!(
                "- {} failed{}{}: {}",
                failure.tool_name,
                target,
                if failure.refused { " (refused)" } else { "" },
                failure.detail
            ));
        }
        if self.by_key.len() > MAX_LISTED_FAILURES {
            lines.push(format!(
                "- …and {} more unresolved failure(s).",
                self.by_key.len() - MAX_LISTED_FAILURES
            ));
        }
        Some(lines.join("\n"))
    }
}

/// Attempt key + human label for one call: the target path when the input
/// carries one, else the tool name plus the whole normalized input. A
/// path-keyed retry that later succeeds clears exactly its own failure
/// (#1548 retry-resolves case); the pathless arm must key on the input so
/// an unrelated success of the same tool (a Shell `echo hi` after a refused
/// shell write) never clears a refusal it did not resolve.
fn attempt_key(tool_name: &str, input: Option<&Value>) -> (String, String) {
    match input.and_then(path_of) {
        Some(path) => (format!("{tool_name}:{path}"), path),
        None => (
            format!("{tool_name}:{}", normalized_input(input)),
            tool_name.to_string(),
        ),
    }
}

/// Order-insensitive rendering of one call's input for keying: object
/// fields sorted recursively, arrays kept in order. Secrets in the input
/// never reach the note (only failures render, and labels stay the tool
/// name); the key intentionally keeps the whole input — hashing would
/// collide distinct commands into a false clear.
fn normalized_input(input: Option<&Value>) -> String {
    match input {
        None => String::new(),
        Some(value) => canonical(value),
    }
}

fn canonical(value: &Value) -> String {
    match value {
        Value::Object(map) => {
            let mut fields: Vec<(&String, &Value)> = map.iter().collect();
            fields.sort_by(|a, b| a.0.cmp(b.0));
            let inner: Vec<String> = fields
                .into_iter()
                .map(|(k, v)| format!("{k}:{}", canonical(v)))
                .collect();
            format!("{{{}}}", inner.join(","))
        }
        Value::Array(items) => format!(
            "[{}]",
            items.iter().map(canonical).collect::<Vec<_>>().join(",")
        ),
        other => other.to_string(),
    }
}

fn path_of(input: &Value) -> Option<String> {
    PATH_FIELDS
        .iter()
        .find_map(|field| input.get(field).and_then(Value::as_str))
        .filter(|p| !p.trim().is_empty())
        .map(str::to_string)
}

/// Model-facing detail for one failure: secrets masked before truncation
/// (same order as `trajectory_summary`), then capped.
fn failure_detail(output: &Value) -> String {
    let raw = match output {
        Value::String(s) => s.clone(),
        other => serde_json::to_string(other).unwrap_or_default(),
    };
    crate::engine::security::redact_secrets(&raw)
        .chars()
        .take(MAX_FAILURE_DETAIL_CHARS)
        .collect()
}

#[cfg(test)]
mod tests;
