//! Permission gating: trust-scope checks, Ask classification and the gated entry point.

use crate::mesh::events_feed::{emit_global, read_only_ask_bypass_event};
use crate::permissions::manager::PermissionResult;
use crate::tools::execution_result::ToolExecutionResult;
use crate::tools::skill_script_policy::{emit_skill_script_allowed, skill_script_dir_allowed};
use crate::tools::trait_def::*;

use super::ask::prompt_and_resolve_ask;
use super::grants::dir_granted;
use super::result::{call_tool_and_wrap, tool_refused_result};
use super::{PermissionChannels, ToolUseRequest};

pub(super) fn check_read_only_trust_scope(
    tool: &dyn Tool,
    request: &ToolUseRequest,
    context: &ToolContext,
    permission: &PermissionChannels,
) -> Result<Option<(std::path::PathBuf, String)>, ToolExecutionResult> {
    if !permission.bridge.trust_scope.enforces_read_only() || tool.is_read_only(&request.input) {
        return Ok(None);
    }
    let tool_name = tool.name();
    match skill_script_dir_allowed(
        permission.bridge.allow_skill_scripts,
        permission.bridge.skill_script_dirs.as_ref(),
        tool_name,
        &request.input,
    ) {
        Some(dir) => Ok(Some((
            dir,
            request
                .input
                .get("command")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string(),
        ))),
        None => Err(tool_refused_result(
            request.id.clone(),
            tool_name.to_string(),
            format!(
                "Permission denied: workspace is trusted read-only; tool '{}' mutates state. \
                 Ask the operator to widen the scope with `kervan trust add --scope full '{}'`.",
                tool_name,
                context.cwd.display()
            ),
        )),
    }
}

pub(super) enum AskResolution {
    ProceedDirectly,
    PromptRequired {
        search_grant: Option<std::path::PathBuf>,
        write_grant: Option<std::path::PathBuf>,
    },
}

/// Why the permission manager answered `Ask`. The two cases are NOT
/// interchangeable: an operator-configured ASK rule is a decision point that
/// must reach the prompt, while the default fall-through (no rule matched)
/// is what the read-only shortcut below exists for (#635).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum AskCause {
    /// An `always_ask_rules` entry matched this invocation.
    ExplicitRule,
    /// Every rule and mode default fell through to the final `Ask`.
    FallThrough,
}

pub(super) fn resolve_ask_boundary(
    tool: &dyn Tool,
    request: &ToolUseRequest,
    context: &ToolContext,
    permission: &PermissionChannels,
    ask_cause: AskCause,
) -> AskResolution {
    let tool_name = tool.name();
    // #635: an explicit ask rule is the operator's decision point, so nothing
    // below may turn the prompt into a silent run — not the read-only
    // shortcut and not a boundary directory granted earlier. Only the default
    // fall-through keeps that ergonomics.
    let force_prompt = ask_cause == AskCause::ExplicitRule;
    // The tool itself declares its out-of-cwd target (#963); the returned
    // access kind selects the grant bucket. Dispatching on it (rather
    // than on `is_read_only`) keeps a hypothetical read-only writer or
    // mutating reader in the bucket its target actually belongs to.
    match tool.boundary_target(&request.input, &context.cwd) {
        Some((BoundaryAccess::Read, target)) => {
            if dir_granted(&permission.bridge.granted_dirs, &target) && !force_prompt {
                AskResolution::ProceedDirectly
            } else {
                AskResolution::PromptRequired {
                    search_grant: Some(target),
                    write_grant: None,
                }
            }
        }
        Some((BoundaryAccess::Write, target)) => {
            if dir_granted(&permission.bridge.granted_write_dirs, &target) && !force_prompt {
                AskResolution::ProceedDirectly
            } else {
                AskResolution::PromptRequired {
                    search_grant: None,
                    write_grant: Some(target),
                }
            }
        }
        None if tool.is_read_only(&request.input) && !force_prompt => {
            // Reachable only when !force_prompt: an operator's explicit Ask
            // rule always prompts (#635), so this is the fall-through case.
            emit_global(read_only_ask_bypass_event(
                tool_name,
                &request.id,
                "fall_through",
            ));
            AskResolution::ProceedDirectly
        }
        // #1332: inside its own worktree a worktree-scoped headless agent
        // owns the whole cwd, so a fall-through Ask for a built-in write tool
        // targeting it proceeds without a prompt — the tool's own validator
        // still confines the write to cwd + grants (path_deny and the
        // state-root floor stay in front). Identity comes from the `Tool`
        // instance (`is_builtin_write_path_tool`), not a name table: shell
        // tools, MCP tools, remote proxies and alias-registered look-alikes
        // keep failing closed, and an explicit Ask rule (`force_prompt`)
        // always wins.
        None if !force_prompt
            && tool.is_builtin_write_path_tool()
            && in_worktree_write_scope(&permission.bridge, &context.cwd) =>
        {
            AskResolution::ProceedDirectly
        }
        None => AskResolution::PromptRequired {
            search_grant: None,
            write_grant: None,
        },
    }
}

/// Whether this bridge is worktree-scoped to a root that covers `cwd`
/// (#1332). `false` for every bridge without a `worktree_root`, so the
/// interactive session and unscoped headless bridges are unaffected.
fn in_worktree_write_scope(
    bridge: &crate::permissions::PermissionBridge,
    cwd: &std::path::Path,
) -> bool {
    let Some(root) = bridge.worktree_root.as_deref() else {
        return false;
    };
    crate::mesh::extraction::canonicalize_existing_prefix(cwd).starts_with(root)
}

/// Execute a single tool call with permission checking.
///
/// Read-only tools and Allow-ruled tools execute directly (along the fast
/// path); mutating tools send a PermissionRequest event and wait on the gate
/// for the user's decision, auto-denying after the context's `ask_timeout_secs`.
/// The read-only shortcut applies ONLY to the default fall-through `Ask`: an
/// `always_ask_rules` entry that matched always prompts (#635).
pub async fn execute_tool_with_permission(
    tool: &dyn Tool,
    request: &ToolUseRequest,
    context: &ToolContext,
    permission: &PermissionChannels,
    progress: &dyn ProgressSender,
) -> ToolExecutionResult {
    let tool_name = tool.name().to_string();
    let tool_use_id = request.id.clone();

    if let ValidationResult::Invalid { message, .. } =
        tool.validate_input(&request.input, context).await
    {
        return tool_refused_result(
            tool_use_id,
            tool_name,
            format!("Validation error: {message}"),
        );
    }

    let effective_input = match tool.check_permissions(&request.input, context).await {
        ToolPermissionCheckResult::Deny { message } => {
            return tool_refused_result(
                tool_use_id,
                tool_name,
                format!("Permission denied: {message}"),
            );
        }
        ToolPermissionCheckResult::Allow { updated_input }
        | ToolPermissionCheckResult::Ask { updated_input, .. }
            if !updated_input.is_null() =>
        {
            Some(updated_input)
        }
        ToolPermissionCheckResult::Allow { .. } | ToolPermissionCheckResult::Ask { .. } => None,
    };

    // A substituted input never went through the validation above, so
    // re-validate it before trust-scope, the permission manager, or the
    // tool call can act on it. Unchanged inputs keep the single validation.
    if let Some(effective) = &effective_input {
        if effective != &request.input {
            if let ValidationResult::Invalid { message, .. } =
                tool.validate_input(effective, context).await
            {
                return tool_refused_result(
                    tool_use_id,
                    tool_name,
                    format!("Validation error: {message}"),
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

    let skill_script_audit =
        match check_read_only_trust_scope(tool, effective_request, context, permission) {
            Ok(audit) => audit,
            Err(err_result) => return err_result,
        };

    let input_description = serde_json::to_string(&effective_request.input).ok();
    let (perm_result, ask_cause) = {
        let manager = permission.bridge.manager.read().await;
        let result = manager.check_permission_with_read_only(
            &tool_name,
            input_description.as_deref(),
            tool.permission_field(),
            tool.is_read_only(&effective_request.input),
        );
        // #635: `Ask` alone cannot say WHY it was raised. An operator's
        // explicit ask rule is a decision point; the default fall-through is
        // what the read-only shortcut exists for. Classified under the same
        // manager read guard the decision was made under, so the two cannot
        // observe different rule sets.
        let cause = match result {
            PermissionResult::Ask { .. }
                if manager.matches_explicit_ask_rule(
                    &tool_name,
                    input_description.as_deref(),
                    tool.permission_field(),
                ) =>
            {
                AskCause::ExplicitRule
            }
            _ => AskCause::FallThrough,
        };
        (result, cause)
    };

    match perm_result {
        PermissionResult::Allow => {
            emit_skill_script_allowed(skill_script_audit);
            call_tool_and_wrap(tool, effective_request, context, progress).await
        }
        PermissionResult::Deny { message } => tool_refused_result(
            tool_use_id,
            tool_name,
            format!("Permission denied: {message}"),
        ),
        PermissionResult::Ask { .. } => {
            prompt_and_resolve_ask(
                tool,
                effective_request,
                context,
                permission,
                ask_cause,
                progress,
                skill_script_audit,
            )
            .await
        }
    }
}
