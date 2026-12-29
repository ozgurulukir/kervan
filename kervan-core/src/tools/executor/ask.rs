//! Interactive Ask resolution: prompt the gate and act on the operator decision.

use crate::engine::query_engine::EngineEvent;
use crate::permissions::gate::{PermissionDecision, PermissionGate};
use crate::tools::allow_always::derive as derive_allow_always_grant;
use crate::tools::execution_result::ToolExecutionResult;
use crate::tools::skill_script_policy::emit_skill_script_allowed;
use crate::tools::trait_def::*;

use super::grants::{record_allow_always_grant, OneShotGrantGuard};
use super::permission::{resolve_ask_boundary, AskCause, AskResolution};
use super::result::{call_tool_and_wrap, tool_refused_result};
use super::{PermissionChannels, ToolUseRequest};

/// Cancel-on-drop guard for a pending interactive permission prompt (#1396).
/// Mirrors `PendingCleanupGuard` in `distributed_gate.rs`: if the executor
/// future is dropped while sending the prompt or awaiting the decision, the
/// orphaned sender must not stay in `gate.pending` forever.
pub(super) struct PendingAskGuard {
    gate: PermissionGate,
    session_id: String,
    tool_use_id: String,
    armed: bool,
}

impl PendingAskGuard {
    fn new(gate: &PermissionGate, session_id: &str, tool_use_id: &str) -> Self {
        Self {
            gate: gate.clone(),
            session_id: session_id.to_string(),
            tool_use_id: tool_use_id.to_string(),
            armed: true,
        }
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for PendingAskGuard {
    fn drop(&mut self) {
        if self.armed {
            self.gate.cancel(&self.session_id, &self.tool_use_id);
        }
    }
}

pub(super) async fn prompt_and_resolve_ask(
    tool: &dyn Tool,
    request: &ToolUseRequest,
    context: &ToolContext,
    permission: &PermissionChannels,
    ask_cause: AskCause,
    progress: &dyn ProgressSender,
    mut skill_script_audit: Option<(std::path::PathBuf, String)>,
) -> ToolExecutionResult {
    let tool_name = tool.name().to_string();
    let tool_use_id = request.id.clone();

    let (search_grant, write_grant) =
        match resolve_ask_boundary(tool, request, context, permission, ask_cause) {
            AskResolution::ProceedDirectly => {
                emit_skill_script_allowed(skill_script_audit.take());
                return call_tool_and_wrap(tool, request, context, progress).await;
            }
            AskResolution::PromptRequired {
                search_grant,
                write_grant,
            } => (search_grant, write_grant),
        };

    if !permission.bridge.interactive {
        let remedy = if search_grant.is_some() || write_grant.is_some() {
            "Extend the boundary via permissions.additional_search_dirs / permissions.additional_write_dirs"
        } else {
            "Cover it with an allow rule (permissions.always_allow_rules)"
        };
        // #1332: name the agent's actual scope so a model knows the default
        // write boundary without claiming an exhaustive grant — path deny
        // rules, state-root protection and explicit Ask rules still apply,
        // and allow rules can reach outside it.
        let scope_note = match permission.bridge.worktree_root.as_deref() {
            Some(root) => format!(
                " This sub-agent is worktree-scoped to '{}': that root is its default write boundary (path deny rules and explicit Ask rules still apply; paths outside it require an explicit grant).",
                root.display()
            ),
            None => String::new(),
        };
        return tool_refused_result(
            tool_use_id,
            tool_name.clone(),
            format!(
                "Permission denied: tool '{}' requires user approval and this engine runs non-interactive (no permission prompt channel). {remedy}, or raise teams.tool_permissions to 'inherit' or 'bypass'.{scope_note}",
                tool_name
            ),
        );
    }

    let (ask_timeout, persist_grants) = {
        let manager = permission.bridge.manager.read().await;
        let ctx = manager.get_context();
        (ctx.ask_timeout_duration(), ctx.persist_grants)
    };
    let target_path = search_grant
        .as_ref()
        .or(write_grant.as_ref())
        .map(|p| p.to_string_lossy().to_string());

    let rx = permission
        .bridge
        .gate
        .request(&permission.bridge.session_id, &tool_use_id);
    let mut pending_guard = PendingAskGuard::new(
        &permission.bridge.gate,
        &permission.bridge.session_id,
        &tool_use_id,
    );

    // The guard retires the pending entry if this future is cancelled while
    // the bounded event channel is full (#1396).
    if permission
        .event_tx
        .send(EngineEvent::PermissionRequest {
            tool_name: tool_name.clone(),
            input: request.input.clone(),
            tool_use_id: tool_use_id.clone(),
            ask_timeout_secs: ask_timeout.as_secs().max(1),
            target_path,
        })
        .await
        .is_err()
    {
        return tool_refused_result(
            tool_use_id,
            tool_name,
            "Permission denied: permission prompt channel closed".to_string(),
        );
    }
    let decision = match tokio::time::timeout(ask_timeout, rx).await {
        Ok(Ok(decision)) => {
            // `respond` already removed the entry; disarm so a late drop
            // cannot retire an unrelated prompt reusing the same key.
            pending_guard.disarm();
            decision
        }
        // Denied either by the ask timeout or by a closed channel; dropping
        // the guard retires the pending prompt so a late operator answer has
        // nowhere stale to land (#636), even when this future is cancelled
        // mid-await (#1396).
        Ok(Err(_)) | Err(_) => PermissionDecision::Deny,
    };
    drop(pending_guard);

    match &decision {
        PermissionDecision::Allow => {
            crate::log_lifecycle!(info, "[permission-gate] tool='{tool_name}' decision=allow");
        }
        PermissionDecision::AllowAlways { .. } => {
            crate::log_lifecycle!(
                info,
                "[permission-gate] tool='{tool_name}' decision=allow_always (rule derived server-side)"
            );
        }
        PermissionDecision::Deny => {
            crate::log_lifecycle!(warn, "[permission-gate] tool='{tool_name}' decision=deny");
        }
    }

    match decision {
        PermissionDecision::Allow => {
            let _grant_guard = match (search_grant, write_grant) {
                (Some(dir), _) => Some(OneShotGrantGuard::push(
                    &permission.bridge.granted_dirs,
                    dir,
                )),
                (None, Some(dir)) => Some(OneShotGrantGuard::push(
                    &permission.bridge.granted_write_dirs,
                    dir,
                )),
                (None, None) => None,
            };
            emit_skill_script_allowed(skill_script_audit.take());
            call_tool_and_wrap(tool, request, context, progress).await
        }
        PermissionDecision::AllowAlways { rule } => {
            // #442: the rule is derived server-side, never taken from the wire
            // verbatim. A surface asking for "always allow this tool" echoes the
            // prompted tool name, which the daemon verifies rather than trusts (#872).
            let grant = derive_allow_always_grant(rule.as_deref(), &tool_name, &request.input);
            record_allow_always_grant(
                permission,
                &tool_name,
                grant,
                search_grant,
                write_grant,
                persist_grants,
            )
            .await;
            emit_skill_script_allowed(skill_script_audit.take());
            call_tool_and_wrap(tool, request, context, progress).await
        }
        PermissionDecision::Deny => tool_refused_result(
            tool_use_id,
            tool_name,
            "Permission denied by user".to_string(),
        ),
    }
}
