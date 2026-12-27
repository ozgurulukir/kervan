//! Direct (no permission bridge) execution path for a single tool.

use serde_json::Value;

use crate::mesh::events_feed::{emit_global, read_only_ask_bypass_event};
use crate::tools::execution_result::ToolExecutionResult;
use crate::tools::trait_def::*;

use super::result::maybe_persist_or_truncate;
use super::ToolUseRequest;

/// Execute a single tool following the pipeline: validate → permissions → call
pub async fn execute_tool(
    tool: &dyn Tool,
    request: &ToolUseRequest,
    context: &ToolContext,
    progress: &dyn ProgressSender,
) -> ToolExecutionResult {
    let tool_name = tool.name().to_string();
    let tool_use_id = request.id.clone();

    // Step 1: Validate input
    let validation = tool.validate_input(&request.input, context).await;
    if let ValidationResult::Invalid { message, .. } = validation {
        return ToolExecutionResult::refused(
            tool_use_id,
            tool_name,
            Value::String(format!("Validation error: {}", message)),
        );
    }

    // Step 2: Check permissions
    let permission = tool.check_permissions(&request.input, context).await;
    let effective_input = match permission {
        ToolPermissionCheckResult::Allow { updated_input } => {
            (!updated_input.is_null()).then_some(updated_input)
        }
        ToolPermissionCheckResult::Deny { message } => {
            return ToolExecutionResult::refused(
                tool_use_id,
                tool_name,
                Value::String(format!("Permission denied: {}", message)),
            );
        }
        ToolPermissionCheckResult::Ask {
            message,
            updated_input,
        } => {
            let candidate_input = if updated_input.is_null() {
                &request.input
            } else {
                &updated_input
            };
            if tool.is_read_only(candidate_input) {
                // #1194: the bypass is a decision, so it lands in the queryable
                // events feed — not only in a warn log nobody can search.
                emit_global(read_only_ask_bypass_event(
                    &tool_name,
                    &tool_use_id,
                    "direct",
                ));
                (!updated_input.is_null()).then_some(updated_input)
            } else {
                return ToolExecutionResult::refused(
                    tool_use_id,
                    tool_name.clone(),
                    Value::String(format!(
                        "Permission denied: confirmation required for non-read-only tool '{}' ({}); no permission bridge is attached in direct execution mode — allow the action with a permission rule, or attach a headless bridge via teams.tool_permissions ('inherit' or 'bypass')",
                        tool_name, message
                    )),
                );
            }
        }
    };

    // A substituted input never went through Step 1, so re-validate it
    // before the tool call can act on it. Unchanged inputs keep the
    // single validation above.
    if let Some(effective) = &effective_input {
        if effective != &request.input {
            if let ValidationResult::Invalid { message, .. } =
                tool.validate_input(effective, context).await
            {
                return ToolExecutionResult::refused(
                    tool_use_id,
                    tool_name,
                    Value::String(format!("Validation error: {}", message)),
                );
            }
        }
    }

    let effective_request_owned = effective_input.map(|input| ToolUseRequest {
        id: request.id.clone(),
        name: request.name.clone(),
        input,
    });
    let effective_request = effective_request_owned.as_ref().unwrap_or(request);

    // Step 3: Call the tool with abort awareness
    let call_result = call_tool_with_abort(tool, effective_request, context, progress).await;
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

/// Call a tool, cancelling with `ToolError::Aborted` as soon as the context's
/// abort signal fires. Shared by the direct and permission-gated paths so
/// abort behaves identically mid-tool regardless of how the call was approved.
pub(super) async fn call_tool_with_abort(
    tool: &dyn Tool,
    request: &ToolUseRequest,
    context: &ToolContext,
    progress: &dyn ProgressSender,
) -> Result<ToolResult, ToolError> {
    // Tools that manage cancellation themselves (MCP bridges notify the
    // remote server before returning) must NOT be raced by the outer
    // select — a dropped future could skip the protocol-level cleanup.
    if tool.aborts_internally() {
        return tool.call(request.input.clone(), context, progress).await;
    }
    let abort_signal = context.abort_signal.clone();
    tokio::select! {
        r = tool.call(request.input.clone(), context, progress) => r,
        _ = async {
            let mut rx = abort_signal.as_ref().clone();
            // Only abort if the value actually changed to true.
            // A dropped sender with value=false is not an abort.
            loop {
                if *rx.borrow() {
                    break; // abort signal received
                }
                if rx.changed().await.is_err() {
                    // Sender dropped without setting to true — don't abort
                    // Wait indefinitely (this branch should never resolve)
                    std::future::pending::<()>().await;
                }
            }
        } => {
            Err(ToolError::Aborted)
        }
    }
}
