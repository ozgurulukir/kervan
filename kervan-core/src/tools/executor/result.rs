//! Result shaping: error envelopes, tool-call wrapping and output size bounds.

use serde_json::Value;

use crate::tools::execution_result::ToolExecutionResult;
use crate::tools::trait_def::*;

use super::direct::call_tool_with_abort;
use super::ToolUseRequest;

/// Execute a single tool with permission checking via PermissionManager and PermissionGate.
///
/// Flow: validate → check PermissionManager → Allow/Deny/Ask branch → call tool.
/// Ask branch: read-only tools proceed without prompting (same as the direct
/// path); mutating tools send a PermissionRequest event and wait on the gate
/// for the user's decision, auto-denying after the context's `ask_timeout_secs`.
/// A policy refusal that stopped the call before the tool ran. It carries
/// `is_error: true` for the model-facing envelope, but its `Refused` kind
/// keeps it out of tool-health failure accounting: a guardrail refusing a
/// command is not the tool malfunctioning.
pub(super) fn tool_refused_result(
    tool_use_id: String,
    tool_name: String,
    message: String,
) -> ToolExecutionResult {
    ToolExecutionResult::refused(tool_use_id, tool_name, Value::String(message))
}

/// Helper: call a tool and wrap the result into ToolExecutionResult.
/// Abort-aware mid-call, matching the direct path's behavior.
pub(super) async fn call_tool_and_wrap(
    tool: &dyn Tool,
    request: &ToolUseRequest,
    context: &ToolContext,
    progress: &dyn ProgressSender,
) -> ToolExecutionResult {
    let tool_name = tool.name().to_string();
    let tool_use_id = request.id.clone();

    // Early-exit if already aborted before we even start the tool.
    if *context.abort_signal.borrow() {
        return ToolExecutionResult::aborted(
            tool_use_id,
            tool_name,
            serde_json::json!({"error": "Tool execution aborted by user."}),
        );
    }

    let call_result = call_tool_with_abort(tool, request, context, progress).await;
    match call_result {
        Ok(result) => {
            let max_size = tool
                .max_result_size_chars()
                .min(crate::config::tool_output_threshold());
            let output = maybe_persist_or_truncate(result.data, max_size, context, &tool_use_id);
            ToolExecutionResult::normal(tool_use_id, tool_name, output, result.is_error)
        }
        Err(err) => {
            let output = Value::String(format!("Tool execution error: {}", err));
            match err {
                ToolError::Aborted => ToolExecutionResult::aborted(tool_use_id, tool_name, output),
                // A tool-internal policy refusal (e.g. a write-boundary
                // check in `call`) is not a tool malfunction: route it to
                // the Refused kind so health accounting exempts it (#1400).
                ToolError::Refused(_) => {
                    ToolExecutionResult::refused(tool_use_id, tool_name, output)
                }
                _ => ToolExecutionResult::normal(tool_use_id, tool_name, output, true),
            }
        }
    }
}

/// Try to persist large tool results to disk; fall back to truncation.
///
/// If a `ToolResultStore` is available in the context and the output exceeds
/// `max_size_chars`, the full content is written to a file and the in-context
/// value is replaced with a `<persisted-output>` block. The same string that
/// would be persisted is measured (in characters) against the same threshold
/// the store applies, so trigger and persistence can never disagree — a
/// mismatch used to let escaping-inflated objects fall through to truncation
/// even though a store existed.
///
/// The truncation fallback preserves structure: a plain string stays a string
/// with a marker; a structured value becomes an explicit truncated envelope
/// instead of a sliced JSON fragment that no longer parses.
pub(super) fn maybe_persist_or_truncate(
    data: Value,
    max_size_chars: usize,
    context: &ToolContext,
    tool_use_id: &str,
) -> Value {
    // The string that would be persisted: a string payload as-is, anything
    // else as its serialization.
    let content = match &data {
        Value::String(s) => s.clone(),
        other => match serde_json::to_string(other) {
            Ok(s) => s,
            Err(_) => return data,
        },
    };

    // Under the size limit — no action needed
    if content.chars().count() <= max_size_chars {
        return data;
    }

    // Try persisting via ToolResultStore (same threshold, same unit)
    if let Some(ref store) = context.tool_result_store {
        if let Some(formatted) = store.persist_and_format(&content, tool_use_id, max_size_chars) {
            return Value::String(formatted);
        }
    }

    // Fallback: truncate, keeping the payload's shape
    let total_chars = content.chars().count();
    let preview: String = content.chars().take(max_size_chars).collect();
    match data {
        Value::String(_) => Value::String(format!(
            "{}\n\n[Result truncated: output exceeded {} characters]",
            preview, max_size_chars
        )),
        _ => serde_json::json!({
            "truncated": true,
            "preview": preview,
            "total_chars": total_chars,
        }),
    }
}
