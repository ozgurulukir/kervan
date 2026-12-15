use serde_json::Value;
use std::sync::Arc;

pub use crate::tools::execution_result::{ToolExecutionKind, ToolExecutionResult};

use super::allow_always::{derive as derive_allow_always_grant, AllowAlwaysGrant};
use super::trait_def::*;
use crate::engine::query_engine::EngineEvent;
use crate::permissions::gate::PermissionDecision;
use crate::permissions::manager::PermissionResult;

/// A ProgressSender that forwards progress events through an mpsc channel as EngineEvents.
pub struct ChannelProgressSender {
    tx: tokio::sync::mpsc::Sender<EngineEvent>,
}

impl ChannelProgressSender {
    pub fn new(tx: tokio::sync::mpsc::Sender<EngineEvent>) -> Self {
        Self { tx }
    }
}

#[async_trait::async_trait]
impl ProgressSender for ChannelProgressSender {
    async fn send_progress(&self, tool_use_id: &str, data: Value) {
        let _ = self
            .tx
            .send(EngineEvent::Progress {
                tool_use_id: tool_use_id.to_string(),
                data,
            })
            .await;
    }
}

/// Working handle for interactive permission checks inside the executor: the
/// engine's PermissionBridge joined with the event channel of the turn
/// currently being executed.
#[derive(Clone)]
pub struct PermissionChannels {
    pub bridge: crate::permissions::PermissionBridge,
    pub event_tx: tokio::sync::mpsc::Sender<EngineEvent>,
}

impl PermissionChannels {
    pub fn new(
        bridge: crate::permissions::PermissionBridge,
        event_tx: tokio::sync::mpsc::Sender<EngineEvent>,
    ) -> Self {
        Self { bridge, event_tx }
    }
}

/// A pending tool use from the LLM
#[derive(Clone, Debug)]
pub struct ToolUseRequest {
    pub id: String,
    pub name: String,
    pub input: Value,
}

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
        return ToolExecutionResult::normal(
            tool_use_id,
            tool_name,
            Value::String(format!("Validation error: {}", message)),
            true,
        );
    }

    // Step 2: Check permissions
    let permission = tool.check_permissions(&request.input, context).await;
    match permission {
        ToolPermissionCheckResult::Allow { .. } => {}
        ToolPermissionCheckResult::Deny { message } => {
            return ToolExecutionResult::normal(
                tool_use_id,
                tool_name,
                Value::String(format!("Permission denied: {}", message)),
                true,
            );
        }
        ToolPermissionCheckResult::Ask { message, .. } => {
            if tool.is_read_only(&request.input) {
                crate::log_lifecycle!(
                    warn,
                    "[permissions] WARN: Ask permission on read-only tool '{}'; proceeding without confirmation",
                    tool_name
                );
            } else {
                return ToolExecutionResult::normal(
                    tool_use_id,
                    tool_name.clone(),
                    Value::String(format!(
                        "Permission denied: confirmation required for non-read-only tool '{}' ({}); no permission bridge is attached in direct execution mode — allow the action with a permission rule, or attach a headless bridge via teams.tool_permissions ('inherit' or 'bypass')",
                        tool_name, message
                    )),
                    true,
                );
            }
        }
    }

    // Step 3: Call the tool with abort awareness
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
            let aborted = matches!(err, ToolError::Aborted);
            let output = Value::String(format!("Tool execution error: {}", err));
            if aborted {
                ToolExecutionResult::aborted(tool_use_id, tool_name, output)
            } else {
                ToolExecutionResult::normal(tool_use_id, tool_name, output, true)
            }
        }
    }
}

/// Call a tool, cancelling with `ToolError::Aborted` as soon as the context's
/// abort signal fires. Shared by the direct and permission-gated paths so
/// abort behaves identically mid-tool regardless of how the call was approved.
async fn call_tool_with_abort(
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

use super::skill_script_policy::{emit_skill_script_allowed, skill_script_dir_allowed};

/// Execute a single tool with permission checking via PermissionManager and PermissionGate.
///
/// Flow: validate → check PermissionManager → Allow/Deny/Ask branch → call tool.
/// Ask branch: read-only tools proceed without prompting (same as the direct
/// path); mutating tools send a PermissionRequest event and wait on the gate
/// for the user's decision, auto-denying after the context's `ask_timeout_secs`.
fn tool_error_result(
    tool_use_id: String,
    tool_name: String,
    message: String,
) -> ToolExecutionResult {
    ToolExecutionResult::normal(tool_use_id, tool_name, Value::String(message), true)
}

fn check_read_only_trust_scope(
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
        None => Err(tool_error_result(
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

enum AskResolution {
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
enum AskCause {
    /// An `always_ask_rules` entry matched this invocation.
    ExplicitRule,
    /// Every rule and mode default fell through to the final `Ask`.
    FallThrough,
}

fn resolve_ask_boundary(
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
            crate::log_lifecycle!(
                warn,
                "[permissions] WARN: Ask permission on read-only tool '{}'; proceeding without confirmation",
                tool_name
            );
            AskResolution::ProceedDirectly
        }
        None => AskResolution::PromptRequired {
            search_grant: None,
            write_grant: None,
        },
    }
}

async fn record_dir_grant(
    granted_dirs: &crate::permissions::GrantedSearchDirs,
    manager_lock: &tokio::sync::RwLock<crate::permissions::manager::PermissionManager>,
    grant_dir: std::path::PathBuf,
    is_write: bool,
    persist_grants: bool,
) {
    push_granted_dir(granted_dirs, grant_dir.clone());
    let dir_str = grant_dir.to_string_lossy().to_string();
    let manager = manager_lock.write().await;
    manager.update_context(|c| {
        let list = if is_write {
            &mut c.additional_write_dirs
        } else {
            &mut c.additional_search_dirs
        };
        if !list.contains(&dir_str) {
            list.push(dir_str.clone());
        }
    });
    if persist_grants {
        crate::permissions::persist_context_to_config(&manager.get_context());
    }
}

/// Record an "Always allow" decision. The grant scope is EXACTLY the target
/// the prompt showed — a single-file approval grants that file, never its
/// parent directory (issue #417: approving `FileWrite ~/.ssh/authorized_keys`
/// used to widen to `~/.ssh` and persist it into config.json forever). A
/// directory (Glob/Grep `path`), which is what the prompt displayed.
async fn record_allow_always_grant(
    permission: &PermissionChannels,
    tool_name: &str,
    grant: AllowAlwaysGrant,
    search_grant: Option<std::path::PathBuf>,
    write_grant: Option<std::path::PathBuf>,
    persist_grants: bool,
) {
    if let Some(target) = search_grant {
        record_dir_grant(
            &permission.bridge.granted_dirs,
            &permission.bridge.manager,
            target,
            false,
            persist_grants,
        )
        .await;
    } else if let Some(target) = write_grant {
        record_dir_grant(
            &permission.bridge.granted_write_dirs,
            &permission.bridge.manager,
            target,
            true,
            persist_grants,
        )
        .await;
    } else {
        let rule = match grant {
            AllowAlwaysGrant::WholeTool => None,
            AllowAlwaysGrant::Exact(rule) => Some(rule),
            // Nothing to persist: an approval the deriver could not scope
            // covers this call only.
            AllowAlwaysGrant::OneShot => return,
        };
        let manager = permission.bridge.manager.write().await;
        manager.add_allow_always_rule("user", tool_name, rule);
        if persist_grants {
            crate::permissions::persist_context_to_config(&manager.get_context());
        }
    }
}

async fn prompt_and_resolve_ask(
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
        return tool_error_result(
            tool_use_id,
            tool_name.clone(),
            format!(
                "Permission denied: tool '{}' requires user approval and this engine runs non-interactive (no permission prompt channel). {remedy}, or raise teams.tool_permissions to 'inherit' or 'bypass'",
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

    let _ = permission
        .event_tx
        .send(EngineEvent::PermissionRequest {
            tool_name: tool_name.clone(),
            input: request.input.clone(),
            tool_use_id: tool_use_id.clone(),
            ask_timeout_secs: ask_timeout.as_secs().max(1),
            target_path,
        })
        .await;

    let rx = permission
        .bridge
        .gate
        .request(&permission.bridge.session_id, &tool_use_id);
    let (decision, timed_out) = match tokio::time::timeout(ask_timeout, rx).await {
        Ok(Ok(decision)) => (decision, false),
        // Denied either by the ask timeout or by a closed channel; retire
        // the pending prompt either way so the gate does not leak entries
        // and a late operator answer has nowhere stale to land (#636).
        Ok(Err(_)) | Err(_) => (PermissionDecision::Deny, true),
    };
    if timed_out {
        permission
            .bridge
            .gate
            .cancel(&permission.bridge.session_id, &tool_use_id);
    }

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
        PermissionDecision::Deny => tool_error_result(
            tool_use_id,
            tool_name,
            "Permission denied by user".to_string(),
        ),
    }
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
        return tool_error_result(
            tool_use_id,
            tool_name,
            format!("Validation error: {message}"),
        );
    }

    let skill_script_audit = match check_read_only_trust_scope(tool, request, context, permission) {
        Ok(audit) => audit,
        Err(err_result) => return err_result,
    };

    let input_description = serde_json::to_string(&request.input).ok();
    let (perm_result, ask_cause) = {
        let manager = permission.bridge.manager.read().await;
        let result = manager.check_permission_with_read_only(
            &tool_name,
            input_description.as_deref(),
            tool.permission_field(),
            tool.is_read_only(&request.input),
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
            call_tool_and_wrap(tool, request, context, progress).await
        }
        PermissionResult::Deny { message } => tool_error_result(
            tool_use_id,
            tool_name,
            format!("Permission denied: {message}"),
        ),
        PermissionResult::Ask { .. } => {
            prompt_and_resolve_ask(
                tool,
                request,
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

/// Whether `target` is covered by a live grant. Grants may be directories
/// (Glob/Grep `path` targets) or EXACT file paths (single-file "Always
/// allow" approvals, issue #417) — hence the `d == target` arm: a file
/// grant covers exactly that file, never its siblings.
fn dir_granted(
    granted_dirs: &crate::permissions::GrantedSearchDirs,
    target: &std::path::Path,
) -> bool {
    let guard = match granted_dirs.read() {
        Ok(g) => g,
        Err(_) => return false,
    };
    if guard.is_empty() {
        return false;
    }
    guard.iter().any(|d| d == target || target.starts_with(d))
}

fn push_granted_dir(granted_dirs: &crate::permissions::GrantedSearchDirs, dir: std::path::PathBuf) {
    if let Ok(mut dirs) = granted_dirs.write() {
        dirs.push(dir);
    }
}

/// One-shot search-dir grant: pushes `dir` on creation and removes exactly
/// that entry (by identity, not position) when dropped — safe under the
/// parallel execution of concurrency-safe tools, and leak-free if the
/// executor future is dropped mid-call.
struct OneShotGrantGuard {
    granted_dirs: crate::permissions::GrantedSearchDirs,
    dir: std::path::PathBuf,
}

impl OneShotGrantGuard {
    fn push(granted_dirs: &crate::permissions::GrantedSearchDirs, dir: std::path::PathBuf) -> Self {
        push_granted_dir(granted_dirs, dir.clone());
        Self {
            granted_dirs: crate::permissions::GrantedSearchDirs::clone(granted_dirs),
            dir,
        }
    }
}

impl Drop for OneShotGrantGuard {
    fn drop(&mut self) {
        if let Ok(mut dirs) = self.granted_dirs.write() {
            if let Some(pos) = dirs.iter().position(|d| d == &self.dir) {
                dirs.remove(pos);
            }
        }
    }
}

/// Helper: call a tool and wrap the result into ToolExecutionResult.
/// Abort-aware mid-call, matching the direct path's behavior.
async fn call_tool_and_wrap(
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
            let aborted = matches!(err, ToolError::Aborted);
            let output = Value::String(format!("Tool execution error: {}", err));
            if aborted {
                ToolExecutionResult::aborted(tool_use_id, tool_name, output)
            } else {
                ToolExecutionResult::normal(tool_use_id, tool_name, output, true)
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
fn maybe_persist_or_truncate(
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

/// Execute a single tool via the gated path when permission channels are
/// available, otherwise the direct fail-closed path, measuring duration (#799).
async fn dispatch_tool_measured(
    tool: &dyn Tool,
    request: &ToolUseRequest,
    context: &ToolContext,
    progress: &dyn ProgressSender,
    permission: Option<&PermissionChannels>,
    tool_health: Option<&std::sync::Arc<crate::engine::tool_health::ToolHealthTracker>>,
) -> crate::tools::executor_telemetry::MeasuredToolExecution {
    let started = std::time::Instant::now();
    if let Some(th) = tool_health {
        if !th.is_available(tool.name()) {
            crate::log_lifecycle!(warn, "[tool-health] '{}' blocked (disabled)", tool.name());
            let res = ToolExecutionResult::blocked(
                request.id.clone(),
                tool.name().to_string(),
                Value::String(format!(
                    "🚫 Tool '{}' is temporarily disabled after repeated failures. Use an alternative tool or try again later.",
                    tool.name()
                )),
            );
            return crate::tools::executor_telemetry::classify(res, 0);
        }
    }
    let res = match permission {
        Some(p) => execute_tool_with_permission(tool, request, context, p, progress).await,
        None => execute_tool(tool, request, context, progress).await,
    };
    crate::tools::executor_telemetry::classify(res, started.elapsed().as_millis() as u64)
}

pub async fn execute_tools(
    tools: &[Arc<dyn Tool>],
    requests: &[ToolUseRequest],
    context: &ToolContext,
    progress: &dyn ProgressSender,
    permission: Option<&PermissionChannels>,
    tool_health: Option<&std::sync::Arc<crate::engine::tool_health::ToolHealthTracker>>,
) -> Vec<ToolExecutionResult> {
    execute_tools_measured(tools, requests, context, progress, permission, tool_health)
        .await
        .into_iter()
        .map(|m| m.result)
        .collect()
}

/// Execute multiple tools and return measured results for telemetry (#799).
pub async fn execute_tools_measured(
    tools: &[Arc<dyn Tool>],
    requests: &[ToolUseRequest],
    context: &ToolContext,
    progress: &dyn ProgressSender,
    permission: Option<&PermissionChannels>,
    tool_health: Option<&std::sync::Arc<crate::engine::tool_health::ToolHealthTracker>>,
) -> Vec<crate::tools::executor_telemetry::MeasuredToolExecution> {
    if requests.is_empty() {
        return vec![];
    }
    let total = requests.len();
    let mut concurrent: Vec<(usize, &ToolUseRequest, &Arc<dyn Tool>)> = Vec::with_capacity(total);
    let mut sequential: Vec<(usize, &ToolUseRequest, &Arc<dyn Tool>)> = Vec::with_capacity(total);
    let mut not_found: Vec<(usize, &ToolUseRequest)> = Vec::with_capacity(total);
    let tool_map = (requests.len() > 1).then(|| ToolMap::new(tools));

    for (idx, req) in requests.iter().enumerate() {
        let tool = match &tool_map {
            Some(map) => map.get(&req.name),
            None => find_tool(tools, &req.name),
        };
        match tool {
            Some(tool) if tool.is_concurrency_safe(&req.input) => concurrent.push((idx, req, tool)),
            Some(tool) => sequential.push((idx, req, tool)),
            None => not_found.push((idx, req)),
        }
    }

    let mut results: Vec<Option<crate::tools::executor_telemetry::MeasuredToolExecution>> =
        vec![None; total];
    if !concurrent.is_empty() {
        let semaphore = std::sync::Arc::new(tokio::sync::Semaphore::new(
            crate::config::max_parallel_tools(),
        ));
        let futures: Vec<_> = concurrent
            .iter()
            .map(|(idx, req, tool)| {
                let permit = std::sync::Arc::clone(&semaphore).acquire_owned();
                async move {
                    let _permit = permit.await.ok();
                    (
                        idx,
                        dispatch_tool_measured(
                            tool.as_ref(),
                            req,
                            context,
                            progress,
                            permission,
                            tool_health,
                        )
                        .await,
                    )
                }
            })
            .collect();
        for (idx, result) in futures::future::join_all(futures).await {
            results[*idx] = Some(result);
        }
    }
    for (idx, req, tool) in &sequential {
        let result = dispatch_tool_measured(
            tool.as_ref(),
            req,
            context,
            progress,
            permission,
            tool_health,
        )
        .await;
        results[*idx] = Some(result);
    }
    for (idx, req) in &not_found {
        results[*idx] = Some(crate::tools::executor_telemetry::classify(
            ToolExecutionResult::normal(
                req.id.clone(),
                req.name.clone(),
                Value::String(format!("Tool '{}' not found", req.name)),
                true,
            ),
            0,
        ));
    }
    results
        .into_iter()
        .enumerate()
        .map(|(idx, res)| {
            res.unwrap_or_else(|| {
                let req = &requests[idx];
                crate::tools::executor_telemetry::classify(
                    ToolExecutionResult::normal(
                        req.id.clone(),
                        req.name.clone(),
                        Value::String("Internal error: tool execution slot not filled".into()),
                        true,
                    ),
                    0,
                )
            })
        })
        .collect()
}

/// Pre-indexed tool lookup map providing O(1) resolution by tool name or alias (case-insensitive).
pub struct ToolMap<'a> {
    tools: &'a [Arc<dyn Tool>],
    index: std::collections::HashMap<String, usize>,
}

impl<'a> ToolMap<'a> {
    pub fn new(tools: &'a [Arc<dyn Tool>]) -> Self {
        let mut index = std::collections::HashMap::<String, usize>::with_capacity(tools.len() * 2);
        let mut warned_aliases = std::collections::HashSet::new();
        for (i, tool) in tools.iter().enumerate() {
            let primary = tool.name().to_ascii_lowercase();
            if let Some(&existing) = index.get(&primary) {
                let existing_name = tools.get(existing).expect("owner indexed").name();
                crate::log_lifecycle!(
                    warn,
                    "WARNING: Tool name collision: '{}' already registered by '{}', skipping duplicate from '{}'",
                    primary,
                    existing_name,
                    tool.name()
                );
            } else {
                index.insert(primary.clone(), i);
            }
            for alias in tool.aliases() {
                let lower = alias.to_ascii_lowercase();
                if let Some(&existing) = index.get(&lower) {
                    if existing != i && lower != primary && warned_aliases.insert(lower) {
                        let owner = tools.get(existing).expect("owner indexed").name();
                        crate::log_lifecycle!(
                            warn,
                            "WARNING: Tool alias collision: '{}' for '{}' already registered by '{}', skipping duplicate",
                            alias,
                            tool.name(),
                            owner
                        );
                    }
                } else {
                    index.insert(lower, i);
                }
            }
        }
        Self { tools, index }
    }

    #[inline]
    pub fn get(&self, name: &str) -> Option<&'a Arc<dyn Tool>> {
        let lower = name.to_ascii_lowercase();
        self.index.get(&lower).and_then(|&idx| self.tools.get(idx))
    }
}

/// Find a tool by name (case-insensitive, also checks aliases).
///
/// Zero heap allocations: compares names and aliases using `eq_ignore_ascii_case`.
pub fn find_tool<'a>(tools: &'a [Arc<dyn Tool>], name: &str) -> Option<&'a Arc<dyn Tool>> {
    tools.iter().find(|t| {
        if t.name().eq_ignore_ascii_case(name) {
            return true;
        }
        t.aliases()
            .iter()
            .any(|alias| alias.eq_ignore_ascii_case(name))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::permissions::gate::PermissionGate;
    use crate::permissions::manager::{
        PermissionManager, PermissionMode, PermissionRule, ToolPermissionContext,
    };
    use serde_json::json;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    // --- Mock implementations ---

    pub(super) struct MockProgressSender;

    #[async_trait::async_trait]
    impl ProgressSender for MockProgressSender {
        async fn send_progress(&self, _tool_use_id: &str, _data: Value) {}
    }

    /// A simple mock tool for testing
    pub(super) struct MockTool {
        tool_name: String,
        tool_aliases: Vec<String>,
        concurrency_safe: bool,
        read_only: bool,
        boundary_field: Option<(&'static str, BoundaryAccess)>,
        max_result_size: usize,
        validation_result: std::sync::Mutex<Option<ValidationResult>>,
        permission_result: std::sync::Mutex<Option<ToolPermissionCheckResult>>,
        call_result: std::sync::Mutex<Option<Result<ToolResult, ToolError>>>,
        pub(super) call_count: AtomicUsize,
    }

    impl MockTool {
        pub(super) fn new(name: &str) -> Self {
            Self {
                tool_name: name.to_string(),
                tool_aliases: vec![],
                concurrency_safe: false,
                read_only: false,
                boundary_field: None,
                max_result_size: 100_000,
                validation_result: std::sync::Mutex::new(None),
                permission_result: std::sync::Mutex::new(None),
                call_result: std::sync::Mutex::new(None),
                call_count: AtomicUsize::new(0),
            }
        }

        fn with_read_only(mut self, read_only: bool) -> Self {
            self.read_only = read_only;
            self
        }

        /// Declare the input field carrying this mock's boundary path,
        /// mirroring a real path-taking tool (#963): `boundary_target`
        /// then runs the shared `out_of_cwd_target` helper over it.
        fn with_boundary_field(mut self, field: &'static str, access: BoundaryAccess) -> Self {
            self.boundary_field = Some((field, access));
            self
        }

        fn with_aliases(mut self, aliases: Vec<&str>) -> Self {
            self.tool_aliases = aliases.into_iter().map(String::from).collect();
            self
        }

        fn with_concurrency_safe(mut self, safe: bool) -> Self {
            self.concurrency_safe = safe;
            self
        }

        fn with_max_result_size(mut self, size: usize) -> Self {
            self.max_result_size = size;
            self
        }

        pub(super) fn with_validation(self, result: ValidationResult) -> Self {
            *self.validation_result.lock().unwrap() = Some(result);
            self
        }

        fn with_permission(self, result: ToolPermissionCheckResult) -> Self {
            *self.permission_result.lock().unwrap() = Some(result);
            self
        }

        pub(super) fn with_call_result(self, result: Result<ToolResult, ToolError>) -> Self {
            *self.call_result.lock().unwrap() = Some(result);
            self
        }
    }

    #[async_trait::async_trait]
    impl Tool for MockTool {
        fn name(&self) -> &str {
            &self.tool_name
        }

        fn aliases(&self) -> Vec<&str> {
            self.tool_aliases.iter().map(|s| s.as_str()).collect()
        }

        fn input_schema(&self) -> JsonSchema {
            JsonSchema {
                schema_type: "object".to_string(),
                properties: None,
                required: None,
                description: None,
            }
        }

        fn is_read_only(&self, _input: &Value) -> bool {
            self.read_only
        }

        fn boundary_target(
            &self,
            input: &Value,
            cwd: &std::path::Path,
        ) -> Option<(BoundaryAccess, PathBuf)> {
            let (field, access) = self.boundary_field?;
            let path = input.get(field)?.as_str()?;
            crate::tools::builtins::path_utils::out_of_cwd_target(path, cwd, access)
                .map(|t| (access, t))
        }

        fn is_concurrency_safe(&self, _input: &Value) -> bool {
            self.concurrency_safe
        }

        fn max_result_size_chars(&self) -> usize {
            self.max_result_size
        }

        async fn validate_input(&self, _input: &Value, _context: &ToolContext) -> ValidationResult {
            self.validation_result
                .lock()
                .unwrap()
                .take()
                .unwrap_or(ValidationResult::Ok)
        }

        async fn check_permissions(
            &self,
            _input: &Value,
            _context: &ToolContext,
        ) -> ToolPermissionCheckResult {
            self.permission_result.lock().unwrap().take().unwrap_or(
                ToolPermissionCheckResult::Allow {
                    updated_input: Value::Null,
                },
            )
        }

        async fn call(
            &self,
            _input: Value,
            _context: &ToolContext,
            _progress: &dyn ProgressSender,
        ) -> Result<ToolResult, ToolError> {
            self.call_count.fetch_add(1, Ordering::SeqCst);
            self.call_result
                .lock()
                .unwrap()
                .take()
                .unwrap_or(Ok(ToolResult {
                    data: json!({"result": "ok"}),
                    is_error: false,
                }))
        }

        fn prompt(&self) -> String {
            String::new()
        }
    }

    pub(super) fn make_context() -> ToolContext {
        let (tx, rx) = tokio::sync::watch::channel(false);
        // Keep tx alive — dropping it would cause the abort future to resolve immediately
        std::mem::forget(tx);
        ToolContext {
            cwd: PathBuf::from("/tmp"),
            model: "test-model".to_string(),
            abort_signal: Arc::new(rx),
            file_cache: None,
            tool_result_store: None,
            context_window: 200_000,
            auto_compact_threshold_ratio: 0.7,
            locality: Default::default(),
            caller_node_urn: None,
        }
    }

    pub(super) fn make_request(id: &str, name: &str) -> ToolUseRequest {
        ToolUseRequest {
            id: id.to_string(),
            name: name.to_string(),
            input: json!({}),
        }
    }

    // --- execute_tool tests ---

    #[tokio::test]
    async fn test_execute_tool_success() {
        let tool = MockTool::new("TestTool").with_call_result(Ok(ToolResult {
            data: json!({"hello": "world"}),
            is_error: false,
        }));
        let ctx = make_context();
        let progress = MockProgressSender;
        let request = make_request("req-1", "TestTool");

        let result = execute_tool(&tool, &request, &ctx, &progress).await;

        assert_eq!(result.tool_use_id, "req-1");
        assert_eq!(result.tool_name, "TestTool");
        assert_eq!(result.output, json!({"hello": "world"}));
        assert!(!result.is_error);
    }

    #[tokio::test]
    async fn test_execute_tool_validation_failure() {
        let tool = MockTool::new("TestTool").with_validation(ValidationResult::Invalid {
            message: "bad input".to_string(),
            code: None,
        });
        let ctx = make_context();
        let progress = MockProgressSender;
        let request = make_request("req-2", "TestTool");

        let result = execute_tool(&tool, &request, &ctx, &progress).await;

        assert!(result.is_error);
        assert!(result.output.as_str().unwrap().contains("Validation error"));
        assert!(result.output.as_str().unwrap().contains("bad input"));
        // call should not have been invoked
        assert_eq!(tool.call_count.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn test_execute_tool_permission_denied() {
        let tool = MockTool::new("TestTool").with_permission(ToolPermissionCheckResult::Deny {
            message: "not allowed".to_string(),
        });
        let ctx = make_context();
        let progress = MockProgressSender;
        let request = make_request("req-3", "TestTool");

        let result = execute_tool(&tool, &request, &ctx, &progress).await;

        assert!(result.is_error);
        assert!(result
            .output
            .as_str()
            .unwrap()
            .contains("Permission denied"));
        assert!(result.output.as_str().unwrap().contains("not allowed"));
        assert_eq!(tool.call_count.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn test_execute_tool_ask_fails_closed_for_mutating_tool() {
        let tool = MockTool::new("BashTool")
            .with_read_only(false)
            .with_permission(ToolPermissionCheckResult::Ask {
                message: "BashTool requires user confirmation".to_string(),
                updated_input: Value::Null,
            });
        let ctx = make_context();
        let progress = MockProgressSender;
        let request = make_request("req-ask-deny", "BashTool");

        let result = execute_tool(&tool, &request, &ctx, &progress).await;

        assert!(result.is_error);
        assert!(result
            .output
            .as_str()
            .unwrap()
            .contains("Permission denied: confirmation required"));
        assert_eq!(tool.call_count.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn test_execute_tool_ask_proceeds_for_read_only_tool() {
        let tool = MockTool::new("FileReadTool")
            .with_read_only(true)
            .with_permission(ToolPermissionCheckResult::Ask {
                message: "FileReadTool requires confirmation".to_string(),
                updated_input: Value::Null,
            })
            .with_call_result(Ok(ToolResult {
                data: json!({"content": "file contents"}),
                is_error: false,
            }));
        let ctx = make_context();
        let progress = MockProgressSender;
        let request = make_request("req-ask-allow", "FileReadTool");

        let result = execute_tool(&tool, &request, &ctx, &progress).await;

        assert!(!result.is_error);
        assert_eq!(result.output, json!({"content": "file contents"}));
        assert_eq!(tool.call_count.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn test_execute_tool_call_error() {
        let tool = MockTool::new("TestTool").with_call_result(Err(ToolError::ExecutionFailed(
            "something broke".to_string(),
        )));
        let ctx = make_context();
        let progress = MockProgressSender;
        let request = make_request("req-4", "TestTool");

        let result = execute_tool(&tool, &request, &ctx, &progress).await;

        assert!(result.is_error);
        assert!(result
            .output
            .as_str()
            .unwrap()
            .contains("Tool execution error"));
    }

    #[tokio::test]
    async fn test_execute_tool_truncates_large_result() {
        let large_data = "x".repeat(200);
        let tool = MockTool::new("TestTool")
            .with_max_result_size(50)
            .with_call_result(Ok(ToolResult {
                data: Value::String(large_data),
                is_error: false,
            }));
        let ctx = make_context();
        let progress = MockProgressSender;
        let request = make_request("req-5", "TestTool");

        let result = execute_tool(&tool, &request, &ctx, &progress).await;

        assert!(!result.is_error);
        let output_str = result.output.as_str().unwrap();
        assert!(output_str.contains("[Result truncated"));
    }

    // --- find_tool tests ---

    #[test]
    fn test_find_tool_by_name() {
        let tools: Vec<Arc<dyn Tool>> = vec![
            Arc::new(MockTool::new("FileRead")),
            Arc::new(MockTool::new("Bash")),
        ];

        assert!(find_tool(&tools, "Bash").is_some());
        assert_eq!(find_tool(&tools, "Bash").unwrap().name(), "Bash");
    }

    #[test]
    fn test_find_tool_case_insensitive() {
        let tools: Vec<Arc<dyn Tool>> = vec![Arc::new(MockTool::new("FileRead"))];

        assert!(find_tool(&tools, "fileread").is_some());
        assert!(find_tool(&tools, "FILEREAD").is_some());
        assert!(find_tool(&tools, "FileRead").is_some());
    }

    #[test]
    fn test_find_tool_by_alias() {
        let tools: Vec<Arc<dyn Tool>> = vec![Arc::new(
            MockTool::new("FileRead").with_aliases(vec!["Read", "FR"]),
        )];

        assert!(find_tool(&tools, "Read").is_some());
        assert!(find_tool(&tools, "fr").is_some());
        assert!(find_tool(&tools, "FR").is_some());
    }

    #[test]
    fn test_find_tool_not_found() {
        let tools: Vec<Arc<dyn Tool>> = vec![Arc::new(MockTool::new("FileRead"))];

        assert!(find_tool(&tools, "NonExistent").is_none());
    }

    // --- ToolMap tests ---

    #[test]
    fn test_tool_map_lookup_name_and_aliases() {
        let tools: Vec<Arc<dyn Tool>> = vec![
            Arc::new(MockTool::new("Bash").with_aliases(vec!["sh", "shell"])),
            Arc::new(MockTool::new("FileRead").with_aliases(vec!["Read", "FR"])),
        ];
        let map = ToolMap::new(&tools);

        // Case-insensitive primary name
        assert!(map.get("bash").is_some());
        assert!(map.get("BASH").is_some());
        assert_eq!(map.get("Bash").unwrap().name(), "Bash");

        // Case-insensitive aliases
        assert!(map.get("sh").is_some());
        assert!(map.get("SHELL").is_some());
        assert!(map.get("read").is_some());
        assert!(map.get("FR").is_some());
        assert_eq!(map.get("fr").unwrap().name(), "FileRead");

        // Non-existent
        assert!(map.get("unknown").is_none());
    }

    #[test]
    fn test_tool_map_empty() {
        let tools: Vec<Arc<dyn Tool>> = vec![];
        let map = ToolMap::new(&tools);
        assert!(map.get("bash").is_none());
    }

    // --- execute_tools tests ---

    #[tokio::test]
    async fn test_execute_tools_empty() {
        let tools: Vec<Arc<dyn Tool>> = vec![];
        let requests: Vec<ToolUseRequest> = vec![];
        let ctx = make_context();
        let progress = MockProgressSender;

        let results = execute_tools(&tools, &requests, &ctx, &progress, None, None).await;
        assert!(results.is_empty());
    }

    #[tokio::test]
    async fn test_execute_tools_not_found() {
        let tools: Vec<Arc<dyn Tool>> = vec![Arc::new(MockTool::new("FileRead"))];
        let requests = vec![make_request("req-1", "NonExistent")];
        let ctx = make_context();
        let progress = MockProgressSender;

        let results = execute_tools(&tools, &requests, &ctx, &progress, None, None).await;
        assert_eq!(results.len(), 1);
        assert!(results[0].is_error);
        assert!(results[0].output.as_str().unwrap().contains("not found"));
    }

    #[tokio::test]
    async fn test_execute_tools_preserves_order() {
        let tools: Vec<Arc<dyn Tool>> = vec![
            Arc::new(MockTool::new("ToolA").with_concurrency_safe(true)),
            Arc::new(MockTool::new("ToolB")),
            Arc::new(MockTool::new("ToolC").with_concurrency_safe(true)),
        ];
        let requests = vec![
            make_request("req-1", "ToolA"),
            make_request("req-2", "ToolB"),
            make_request("req-3", "ToolC"),
        ];
        let ctx = make_context();
        let progress = MockProgressSender;

        let results = execute_tools(&tools, &requests, &ctx, &progress, None, None).await;

        assert_eq!(results.len(), 3);
        assert_eq!(results[0].tool_use_id, "req-1");
        assert_eq!(results[0].tool_name, "ToolA");
        assert_eq!(results[1].tool_use_id, "req-2");
        assert_eq!(results[1].tool_name, "ToolB");
        assert_eq!(results[2].tool_use_id, "req-3");
        assert_eq!(results[2].tool_name, "ToolC");
    }

    #[tokio::test]
    async fn test_execute_tools_mixed_concurrent_sequential() {
        let tools: Vec<Arc<dyn Tool>> = vec![
            Arc::new(MockTool::new("ConcurrentTool").with_concurrency_safe(true)),
            Arc::new(MockTool::new("SequentialTool")),
        ];
        let requests = vec![
            make_request("req-1", "ConcurrentTool"),
            make_request("req-2", "SequentialTool"),
        ];
        let ctx = make_context();
        let progress = MockProgressSender;

        let results = execute_tools(&tools, &requests, &ctx, &progress, None, None).await;

        assert_eq!(results.len(), 2);
        assert!(!results[0].is_error);
        assert!(!results[1].is_error);
    }

    // ── Interactive permission gate (execute_tool_with_permission) ──

    fn make_manager_ctx() -> ToolPermissionContext {
        ToolPermissionContext {
            mode: PermissionMode::Default,
            additional_search_dirs: Vec::new(),
            additional_write_dirs: Vec::new(),
            always_allow_rules: std::collections::HashMap::new(),
            always_deny_rules: std::collections::HashMap::new(),
            always_ask_rules: std::collections::HashMap::new(),
            auto_allow_channels: std::collections::HashMap::new(),
            ask_timeout_secs: 300,
            allow_temp_scratch_writes: true,
            // Must stay false: a true value would let unit tests write mock
            // rules into the developer's real ~/.kervan/config.json.
            persist_grants: false,
        }
    }

    fn make_channels(
        manager: PermissionManager,
        gate: PermissionGate,
    ) -> (PermissionChannels, tokio::sync::mpsc::Receiver<EngineEvent>) {
        let (event_tx, event_rx) = tokio::sync::mpsc::channel::<EngineEvent>(16);
        let bridge = crate::permissions::PermissionBridge {
            manager: Arc::new(tokio::sync::RwLock::new(manager)),
            gate,
            session_id: String::new(),
            granted_dirs: crate::permissions::GrantedSearchDirs::default(),
            granted_write_dirs: crate::permissions::GrantedWriteDirs::default(),
            interactive: true,
            trust_scope: crate::engine::trust::TrustScopeStatus::Unchecked,
            // #334: inert until a test opts in (see
            // `allowance_off_keeps_the_read_only_denial`).
            allow_skill_scripts: false,
            skill_script_dirs: None,
        };
        (PermissionChannels::new(bridge, event_tx), event_rx)
    }

    /// Channels for a headless engine: the bridge can resolve rules but has
    /// no human attached, so an Ask must fail closed instead of prompting.
    fn make_headless_channels(
        manager: PermissionManager,
    ) -> (PermissionChannels, tokio::sync::mpsc::Receiver<EngineEvent>) {
        let (event_tx, event_rx) = tokio::sync::mpsc::channel::<EngineEvent>(16);
        let bridge = crate::permissions::PermissionBridge::headless(
            Arc::new(tokio::sync::RwLock::new(manager)),
            crate::permissions::GrantedSearchDirs::default(),
            crate::permissions::GrantedWriteDirs::default(),
        );
        (PermissionChannels::new(bridge, event_tx), event_rx)
    }

    /// Context whose prompt timeout is `secs` (the executor reads the timeout
    /// from the manager's context, not from the bridge).
    fn manager_ctx_with_timeout(secs: u64) -> PermissionManager {
        let mut ctx = make_manager_ctx();
        ctx.ask_timeout_secs = secs;
        PermissionManager::new(ctx)
    }

    #[tokio::test]
    async fn test_gated_ask_allow_executes_tool() {
        let tool = MockTool::new("BashTool");
        let ctx = make_context();
        let progress = MockProgressSender;
        let request = make_request("req-gate-1", "BashTool");
        let (channels, mut event_rx) =
            make_channels(manager_ctx_with_timeout(5), PermissionGate::new());

        let gate = channels.bridge.gate.clone();
        let responder = tokio::spawn(async move {
            let event = tokio::time::timeout(Duration::from_secs(2), event_rx.recv())
                .await
                .expect("timed out waiting for PermissionRequest")
                .expect("event channel closed");
            match event {
                EngineEvent::PermissionRequest { tool_use_id, .. } => {
                    gate.respond("", &tool_use_id, PermissionDecision::Allow);
                }
                other => panic!("unexpected event: {other:?}"),
            }
        });

        let result =
            execute_tool_with_permission(&tool, &request, &ctx, &channels, &progress).await;
        responder.await.unwrap();

        assert!(!result.is_error);
        assert_eq!(tool.call_count.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn test_gated_ask_deny_blocks_tool() {
        let tool = MockTool::new("BashTool");
        let ctx = make_context();
        let progress = MockProgressSender;
        let request = make_request("req-gate-2", "BashTool");
        let (channels, mut event_rx) =
            make_channels(manager_ctx_with_timeout(5), PermissionGate::new());

        let gate = channels.bridge.gate.clone();
        let responder = tokio::spawn(async move {
            let event = tokio::time::timeout(Duration::from_secs(2), event_rx.recv())
                .await
                .expect("timed out waiting for PermissionRequest")
                .expect("event channel closed");
            if let EngineEvent::PermissionRequest { tool_use_id, .. } = event {
                gate.respond("", &tool_use_id, PermissionDecision::Deny);
            }
        });

        let result =
            execute_tool_with_permission(&tool, &request, &ctx, &channels, &progress).await;
        responder.await.unwrap();

        assert!(result.is_error);
        assert_eq!(result.output.as_str().unwrap(), "Permission denied by user");
        assert_eq!(tool.call_count.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn test_gated_ask_timeout_auto_denies() {
        let tool = MockTool::new("BashTool");
        let ctx = make_context();
        let progress = MockProgressSender;
        let request = make_request("req-gate-3", "BashTool");
        let (channels, _event_rx) =
            make_channels(manager_ctx_with_timeout(1), PermissionGate::new());

        let result =
            execute_tool_with_permission(&tool, &request, &ctx, &channels, &progress).await;

        assert!(result.is_error);
        assert_eq!(result.output.as_str().unwrap(), "Permission denied by user");
        assert_eq!(tool.call_count.load(Ordering::SeqCst), 0);
        // #636: the expired prompt must be retired, not left pending forever.
        assert_eq!(channels.bridge.gate.pending_count(), 0);
        assert!(!channels
            .bridge
            .gate
            .respond("", "req-gate-3", PermissionDecision::Allow));
    }

    // ── Workspace trust scope (Phase 2) ──

    #[tokio::test]
    async fn trusted_read_only_denies_mutating_tool_before_rules() {
        let tool = MockTool::new("BashTool");
        let ctx = make_context();
        let progress = MockProgressSender;
        let request = make_request("req-trust-1", "BashTool");
        let (mut channels, mut event_rx) =
            make_channels(manager_ctx_with_timeout(5), PermissionGate::new());
        channels.bridge.trust_scope = crate::engine::trust::TrustScopeStatus::Trusted(
            crate::engine::trust::TrustScope::ReadOnly,
        );

        let result =
            execute_tool_with_permission(&tool, &request, &ctx, &channels, &progress).await;

        assert!(result.is_error);
        let text = result.output.as_str().unwrap();
        assert!(
            text.contains("trusted read-only"),
            "deny must name the scope: {text}"
        );
        assert!(
            text.contains("kervan trust add"),
            "deny must carry remediation: {text}"
        );
        assert_eq!(tool.call_count.load(Ordering::SeqCst), 0);
        // The deny precedes rule resolution: no PermissionRequest was ever
        // emitted and the gate was never parked on.
        assert!(event_rx.try_recv().is_err());
    }

    // ── #334: trust_gate.allow_skill_scripts (policy B) ──
    //
    // Hermetic: every path is a real file under a `tempfile::TempDir`, the
    // directory cell is seeded by hand (no discovery, no activation) and the
    // audit sink is the process-global feed, which is a NO-OP in library tests
    // (`emit_global` before `init_global_at`) — so nothing is written to the
    // developer's real `~/.kervan/events`. The event builder's kind/extras are
    // pinned separately in `engine::trust::events::tests`.

    /// One activated skill directory: the temp dir that owns it, its own
    /// activated-directory cell, the canonical directory, and the canonical
    /// `run.sh` path.
    ///
    /// Every fixture allocates a FRESH cell (`script_dirs_cell()` is per-call,
    /// never a process global) and clears it again on drop, so no test can leak
    /// an activated directory into another — a leak would silently keep the
    /// allowance armed for whatever ran later in the same process.
    struct ActivatedSkill {
        _tmp: tempfile::TempDir,
        cell: crate::tools::builtins::SkillScriptDirs,
        script: String,
    }

    impl Drop for ActivatedSkill {
        fn drop(&mut self) {
            if let Ok(mut set) = self.cell.write() {
                set.clear();
            }
        }
    }

    fn activated_skill_dir() -> ActivatedSkill {
        let tmp = tempfile::tempdir().expect("tempdir");
        let skill_dir = tmp.path().join("skills").join("demo");
        std::fs::create_dir_all(&skill_dir).expect("create skill dir");
        let script = skill_dir.join("run.sh");
        std::fs::write(&script, "#!/bin/sh\necho ok\n").expect("write script");
        let cell = crate::tools::builtins::script_dirs_cell();
        assert!(
            cell.read().expect("cell lock").is_empty(),
            "the fixture must start from an empty cell: no shared global state"
        );
        cell.write()
            .expect("cell lock")
            .insert(skill_dir.canonicalize().expect("canonical skill dir"));
        ActivatedSkill {
            _tmp: tmp,
            cell,
            script: script.canonicalize().unwrap().to_string_lossy().to_string(),
        }
    }

    fn bash_input(command: &str) -> Value {
        json!({ "command": command })
    }

    /// Knob OFF ⇒ the read-only trust-scope denial is exactly as before, even
    /// for an absolute path under an ACTIVATED directory.
    #[tokio::test]
    async fn allowance_off_keeps_the_read_only_denial() {
        let skill = activated_skill_dir();
        let tool = MockTool::new("Bash");
        let ctx = make_context();
        let progress = MockProgressSender;
        let mut request = make_request("req-334-off", "Bash");
        request.input = bash_input(&format!("sh {}", skill.script));

        let (mut channels, mut event_rx) =
            make_channels(manager_ctx_with_timeout(5), PermissionGate::new());
        channels.bridge.trust_scope = crate::engine::trust::TrustScopeStatus::Trusted(
            crate::engine::trust::TrustScope::ReadOnly,
        );
        channels.bridge.allow_skill_scripts = false; // default
        channels.bridge.skill_script_dirs = Some(Arc::clone(&skill.cell));

        let result =
            execute_tool_with_permission(&tool, &request, &ctx, &channels, &progress).await;
        assert!(result.is_error, "knob off must still deny");
        assert!(result
            .output
            .as_str()
            .unwrap()
            .contains("trusted read-only"));
        assert_eq!(tool.call_count.load(Ordering::SeqCst), 0);
        assert!(
            event_rx.try_recv().is_err(),
            "deny precedes rule resolution"
        );
    }

    /// Knob ON + an absolute path under an ACTIVATED dir ⇒ skip trust-scope denial.
    /// An explicit allow rule is still required to execute (defense in depth).
    #[cfg(unix)]
    #[tokio::test]
    async fn allowance_on_permits_an_activated_script_but_still_resolves_rules() {
        let skill = activated_skill_dir();
        let tool = MockTool::new("Bash");
        let ctx = make_context();
        let progress = MockProgressSender;
        let mut request = make_request("req-334-on", "Bash");
        request.input = bash_input(&format!("sh {}", skill.script));

        // No allow rule first: the manager defaults to Ask, so the allowance
        // alone must NOT execute — proof the trust denial is all that is
        // skipped.
        let (mut channels, _rx) = make_channels(manager_ctx_with_timeout(1), PermissionGate::new());
        channels.bridge.trust_scope = crate::engine::trust::TrustScopeStatus::Trusted(
            crate::engine::trust::TrustScope::ReadOnly,
        );
        channels.bridge.allow_skill_scripts = true;
        channels.bridge.skill_script_dirs = Some(Arc::clone(&skill.cell));
        let result =
            execute_tool_with_permission(&tool, &request, &ctx, &channels, &progress).await;
        assert!(
            result.is_error,
            "normal rule resolution must still gate the call: {}",
            result.output
        );
        assert!(
            !result
                .output
                .as_str()
                .unwrap()
                .contains("trusted read-only"),
            "sanity: the trust-scope denial was skipped, so this failure came from \
             rule resolution (ask timeout / fail-closed): {}",
            result.output
        );
        assert_eq!(tool.call_count.load(Ordering::SeqCst), 0);

        // Now with an allow rule: the call executes.
        let mut rule_ctx = make_manager_ctx();
        rule_ctx.ask_timeout_secs = 5;
        rule_ctx.always_allow_rules.insert(
            "user".to_string(),
            vec![crate::permissions::manager::PermissionRule {
                tool_name: "Bash".to_string(),
                rule_content: None,
            }],
        );
        let (mut channels, mut event_rx) =
            make_channels(PermissionManager::new(rule_ctx), PermissionGate::new());
        channels.bridge.trust_scope = crate::engine::trust::TrustScopeStatus::Trusted(
            crate::engine::trust::TrustScope::ReadOnly,
        );
        channels.bridge.allow_skill_scripts = true;
        channels.bridge.skill_script_dirs = Some(Arc::clone(&skill.cell));
        let tool = MockTool::new("Bash");
        let result =
            execute_tool_with_permission(&tool, &request, &ctx, &channels, &progress).await;
        assert!(!result.is_error, "{}", result.output);
        assert_eq!(tool.call_count.load(Ordering::SeqCst), 1);
        assert!(event_rx.try_recv().is_err(), "no prompt: the rule allowed");
    }

    /// The pure decision function: every refusal rule from the security model,
    /// each with its own reason, in one table-driven pass.
    #[cfg(unix)]
    #[test]
    fn allowance_refuses_out_of_contract_invocations() {
        let skill = activated_skill_dir();
        let script = skill.script.clone();
        let cell = Arc::clone(&skill.cell);
        let outside = skill._tmp.path().join("outside.sh");
        std::fs::write(&outside, "echo nope\n").unwrap();
        let outside = outside
            .canonicalize()
            .unwrap()
            .to_string_lossy()
            .into_owned();
        let dirs = Some(&cell);

        // (a) knob OFF ⇒ inert even for a perfect invocation.
        assert_eq!(
            skill_script_dir_allowed(false, dirs, "Bash", &bash_input(&format!("sh {script}"))),
            None
        );
        // (b) no cell wired ⇒ inert.
        assert_eq!(
            skill_script_dir_allowed(true, None, "Bash", &bash_input(&format!("sh {script}"))),
            None
        );
        // (c) wrong tool ⇒ inert.
        assert_eq!(
            skill_script_dir_allowed(true, dirs, "BashTool", &bash_input(&format!("sh {script}"))),
            None
        );
        // (d) non-activated directory ⇒ denied.
        assert_eq!(
            skill_script_dir_allowed(true, dirs, "Bash", &bash_input(&format!("sh {outside}"))),
            None,
            "a path outside every activated dir must be denied"
        );
        // (e) relative path ⇒ denied (the wrapper's contract is absolute-only).
        assert_eq!(
            skill_script_dir_allowed(true, dirs, "Bash", &bash_input("sh ./run.sh")),
            None
        );
        // (f) traversal escaping the activated dir ⇒ denied.
        let escape = format!("{script}/../../../outside.sh");
        assert_eq!(
            skill_script_dir_allowed(true, dirs, "Bash", &bash_input(&format!("sh {escape}"))),
            None,
            "lexical `..` must be removed before the prefix check"
        );
        // (g) metacharacters / chaining / substitution / redirection ⇒ denied.
        // Pipe & background, the `-c` family and the expansion/escape surfaces
        // have their own dedicated tables below.
        for cmd in [
            format!("sh {script}; echo pwned"),
            format!("sh {script} && echo pwned"),
            format!("sh {script} || echo pwned"),
            format!("sh $(echo {script})"),
            format!("sh `echo {script}`"),
            format!("sh {script} > /tmp/pwned"),
            format!("sh {script} < /etc/passwd"),
        ] {
            assert_eq!(
                skill_script_dir_allowed(true, dirs, "Bash", &bash_input(&cmd)),
                None,
                "must refuse a composing command: {cmd}"
            );
        }
        // (h) `bash -c` ⇒ denied outright.
        assert_eq!(
            skill_script_dir_allowed(
                true,
                dirs,
                "Bash",
                &bash_input(&format!("bash -c 'sh {script}'"))
            ),
            None,
            "`-c` hands an arbitrary program to a shell"
        );
        // (i) nonexistent path ⇒ denied (cannot be proven inside).
        assert_eq!(
            skill_script_dir_allowed(true, dirs, "Bash", &bash_input("/nonexistent/kervan/x.sh")),
            None
        );
        // (j) a flag-only command has no path token ⇒ denied.
        assert_eq!(
            skill_script_dir_allowed(true, dirs, "Bash", &bash_input("ls -la")),
            None
        );
        // (k) the happy path, for contrast: absolute path under the activated
        // dir ⇒ allowed, and it reports WHICH dir matched (the audit subject).
        assert_eq!(
            skill_script_dir_allowed(true, dirs, "Bash", &bash_input(&format!("sh {script}"))),
            Some(cell.read().unwrap().iter().next().cloned().unwrap())
        );
    }

    /// MUST-FIX (audit 1+2): `|` pipes an arbitrary payload into an
    /// interpreter, `&` detaches the allowed script and keeps composing — both
    /// compose a second command, so neither may be eligible.
    #[test]
    fn allowance_refuses_pipe_and_background_operators() {
        let skill = activated_skill_dir();
        let dirs = Some(&skill.cell);
        let script = &skill.script;
        for cmd in [
            // pipe: payload on the left, interpreter on the right
            format!("printf 'id' | sh -s {script}"),
            format!("cat {script} | sh"),
            format!("true | sh {script}"),
            format!("sh {script} | sh"),
            // background: the allowed script returns at once, the rest runs on
            format!("sh {script} & id"),
            format!("sh {script} & sh -s"),
            format!("sh {script} &&& id"),
        ] {
            assert_eq!(
                skill_script_dir_allowed(true, dirs, "Bash", &bash_input(&cmd)),
                None,
                "must refuse a composing command: {cmd}"
            );
        }
    }

    /// MUST-FIX (audit 3): the `-c` family by SHAPE, not by exact token —
    /// shells cluster short flags, so `-xc` / `-lc` / `-ec` are the same escape
    /// as `-c`, and `--command` is the long spelling of it.
    #[test]
    fn allowance_refuses_the_c_flag_family() {
        let skill = activated_skill_dir();
        let dirs = Some(&skill.cell);
        let script = &skill.script;
        for cmd in [
            format!("bash -c id {script}"),
            format!("bash -c 'id' {script}"),
            format!("bash -xc 'id' {script}"),
            format!("sh -lc 'id' {script}"),
            format!("bash -ec 'id' {script}"),
            format!("sh -ic 'id' {script}"),
            format!("bash --command 'id' {script}"),
            format!("bash --command='id' {script}"),
        ] {
            assert_eq!(
                skill_script_dir_allowed(true, dirs, "Bash", &bash_input(&cmd)),
                None,
                "`-c`-family / `--command` hands an arbitrary program to a shell: {cmd}"
            );
        }
        // Not every flag containing a `c` is the escape: only a dash-prefixed
        // run of ASCII letters is (so ordinary flags stay admissible).
        use crate::tools::skill_script_policy::skill_script_forbidden_flag;
        assert!(!skill_script_forbidden_flag("-la"));
        assert!(!skill_script_forbidden_flag("--color"));
        assert!(!skill_script_forbidden_flag("-"));
        assert!(skill_script_forbidden_flag("-c"));
        assert!(skill_script_forbidden_flag("-xc"));
        assert!(skill_script_forbidden_flag("--command"));
    }

    /// MUST-FIX (audit 4): `$VAR`, `${VAR}`, brace expansion and backslash all
    /// rewrite the command into different bytes than the ones inspected, so an
    /// allowed-looking invocation could expand into a second command.
    #[test]
    fn allowance_refuses_expansion_and_escape_surfaces() {
        let skill = activated_skill_dir();
        let dirs = Some(&skill.cell);
        let script = &skill.script;
        for cmd in [
            // variable expansion
            format!("sh {script} $EXTRA"),
            format!("sh {script} \"$EXTRA\""),
            format!("sh {script} ${{EXTRA}}"),
            format!("sh ${{EXTRA}} {script}"),
            format!("sh {script} ${{EXTRA:-/bin/sh}}"),
            // brace expansion
            format!("sh {script}/{{a,b}}"),
            format!("sh {script} {{id,whoami}}"),
            // backslash escaping (rewrites the token stream before exec)
            format!("sh {script}\\ id"),
            format!("sh {script} \\$EXTRA"),
        ] {
            assert_eq!(
                skill_script_dir_allowed(true, dirs, "Bash", &bash_input(&cmd)),
                None,
                "must refuse an expansion/escape surface: {cmd}"
            );
        }
    }

    /// A symlink that lives inside the activated directory but points OUTSIDE
    /// it must be denied: the check canonicalizes, so the comparison is
    /// against real bytes, not the link's own path.
    #[cfg(unix)]
    #[test]
    fn allowance_denies_symlink_escape_from_an_activated_dir() {
        let skill = activated_skill_dir();
        let outside = skill._tmp.path().join("secret.sh");
        std::fs::write(&outside, "echo secret\n").unwrap();
        let activated = std::path::Path::new(&skill.script)
            .parent()
            .expect("script has a parent dir")
            .to_path_buf();
        let link = activated.join("escape.sh");
        std::os::unix::fs::symlink(&outside, &link).expect("symlink");

        assert_eq!(
            skill_script_dir_allowed(
                true,
                Some(&skill.cell),
                "Bash",
                &bash_input(&format!("sh {}", link.display()))
            ),
            None,
            "a symlink inside the skill dir that resolves outside it must be denied"
        );
    }

    /// A FLAT-FILE skill grants nothing: its "directory" is the shared scan
    /// root, so nothing is ever inserted into the cell on activation and the
    /// allowance stays inert for the whole scan root.
    #[test]
    fn oversized_allowance_is_inert_without_activation() {
        // Real layout: a scan root holding a flat skill file plus its script.
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("skills_root");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("flat.md"), "# flat skill\n").unwrap();
        let script = root.join("run.sh");
        std::fs::write(&script, "echo ok\n").unwrap();

        // The cell the SkillTool shares is EMPTY: flat-file activation records
        // no directory (`directory_format` is false, so `record_script_dir`
        // never runs) — modelled here by simply not inserting anything.
        let cell = crate::tools::builtins::script_dirs_cell();
        assert_eq!(
            skill_script_dir_allowed(
                true,
                Some(&cell),
                "Bash",
                &bash_input(&format!("sh {}", script.display()))
            ),
            None,
            "an empty cell (flat-file activation) must grant no execution"
        );
    }

    #[tokio::test]
    async fn trusted_read_only_lets_read_only_tools_flow_through_rules() {
        let tool = MockTool::new("FileReadTool").with_read_only(true);
        let ctx = make_context();
        let progress = MockProgressSender;
        let request = make_request("req-trust-2", "FileReadTool");
        let (mut channels, _event_rx) =
            make_channels(manager_ctx_with_timeout(5), PermissionGate::new());
        channels.bridge.trust_scope = crate::engine::trust::TrustScopeStatus::Trusted(
            crate::engine::trust::TrustScope::ReadOnly,
        );

        let result =
            execute_tool_with_permission(&tool, &request, &ctx, &channels, &progress).await;

        // The manager defaults to Ask; the read-only pass-through (same as
        // without a gate) executes the tool. The scope adds no new friction
        // for reads.
        assert!(!result.is_error);
        assert_eq!(tool.call_count.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn trusted_full_and_unchecked_keep_rule_resolution_unchanged() {
        let ctx = make_context();
        let progress = MockProgressSender;

        // Trusted(Full): the mutating tool resolves through the manager as
        // if the gate had never spoken. An allow rule executes it directly.
        let mut rule_ctx = make_manager_ctx();
        rule_ctx.ask_timeout_secs = 5;
        rule_ctx.always_allow_rules.insert(
            "user".to_string(),
            vec![crate::permissions::manager::PermissionRule {
                tool_name: "BashTool".to_string(),
                rule_content: None,
            }],
        );
        let (channels, _event_rx) = make_channels(
            PermissionManager::new(rule_ctx.clone()),
            PermissionGate::new(),
        );
        let tool = MockTool::new("BashTool");
        let request = make_request("req-trust-3", "BashTool");
        let result =
            execute_tool_with_permission(&tool, &request, &ctx, &channels, &progress).await;
        assert!(!result.is_error, "{}", result.output);
        assert_eq!(tool.call_count.load(Ordering::SeqCst), 1);

        // Unchecked (shadow mode / internal sessions): identical behavior —
        // the zero-delta guarantee for every pre-existing surface.
        let (channels, _event_rx) = make_channels(
            PermissionManager::new(rule_ctx.clone()),
            PermissionGate::new(),
        );
        let tool = MockTool::new("BashTool");
        let request = make_request("req-trust-4", "BashTool");
        let result =
            execute_tool_with_permission(&tool, &request, &ctx, &channels, &progress).await;
        assert!(!result.is_error, "{}", result.output);
        assert_eq!(tool.call_count.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn executor_stamps_trust_scope_onto_agent_bridges() {
        // The per-spawn team gate stamps its scope onto a kit CLONE — the
        // shared kit's bridge stays Unchecked so unrelated teams never
        // inherit another workspace's scope.
        let mut kit = crate::engine::kit::HeadlessEngineKit::for_test();
        kit.permission = Some(crate::permissions::PermissionBridge::headless(
            Arc::new(tokio::sync::RwLock::new(
                crate::permissions::manager::PermissionManager::default(),
            )),
            crate::permissions::GrantedSearchDirs::default(),
            crate::permissions::GrantedWriteDirs::default(),
        ));
        let executor = crate::engine::team::TeamExecutor::new(
            Arc::new(crate::api::unified::UnifiedClient::new_anthropic(
                crate::api::protocol::ApiClientConfig {
                    // Dummy config for an engine that is never driven here.
                    api_key: String::new(),
                    base_url: None,
                    max_retries: None,
                    api_path: None,
                },
            )),
            Vec::new(),
            std::env::temp_dir(),
            "test-model".to_string(),
            kit,
        )
        .with_trust_scope(crate::engine::trust::TrustScopeStatus::Trusted(
            crate::engine::trust::TrustScope::ReadOnly,
        ));

        let kit = executor.kit_with_trust_scope();
        let bridge = kit.permission.as_ref().expect("kit carries a bridge");
        assert_eq!(
            bridge.trust_scope,
            crate::engine::trust::TrustScopeStatus::Trusted(
                crate::engine::trust::TrustScope::ReadOnly
            )
        );
        // The shared kit stays untouched.
        assert_eq!(
            executor.kit.permission.as_ref().unwrap().trust_scope,
            crate::engine::trust::TrustScopeStatus::Unchecked
        );
    }

    #[tokio::test]
    async fn test_gated_allow_always_persists_rule() {
        let tool = MockTool::new("Bash");
        let ctx = make_context();
        let progress = MockProgressSender;
        let request = make_request("req-gate-4", "Bash");
        let (channels, mut event_rx) =
            make_channels(manager_ctx_with_timeout(5), PermissionGate::new());

        let gate = channels.bridge.gate.clone();
        let responder = tokio::spawn(async move {
            let event = tokio::time::timeout(Duration::from_secs(2), event_rx.recv())
                .await
                .expect("timed out waiting for PermissionRequest")
                .expect("event channel closed");
            if let EngineEvent::PermissionRequest { tool_use_id, .. } = event {
                gate.respond(
                    "",
                    &tool_use_id,
                    PermissionDecision::AllowAlways {
                        rule: Some("*".to_string()),
                    },
                );
            }
        });

        let result =
            execute_tool_with_permission(&tool, &request, &ctx, &channels, &progress).await;
        responder.await.unwrap();
        assert!(!result.is_error);

        // #442 finding 2: the responder-supplied wildcard rule ("*") is
        // IGNORED; the persisted rule is derived from the approved input and
        // matches only byte-identical invocations. A different input must
        // NOT skip the prompt anymore.
        let manager = channels.bridge.manager.read().await;
        assert!(
            !matches!(
                manager.check_permission("Bash", Some("anything")),
                PermissionResult::Allow
            ),
            "a client-supplied wildcard must not mint a blanket allow"
        );
        let exact = serde_json::to_string(&request.input).unwrap();
        assert!(
            matches!(
                manager.check_permission("Bash", Some(exact.as_str())),
                PermissionResult::Allow
            ),
            "the derived rule must cover exactly the approved input"
        );
    }

    #[tokio::test]
    async fn test_gated_manager_deny_never_prompts() {
        let mut deny_rules = std::collections::HashMap::new();
        deny_rules.insert(
            "system".to_string(),
            vec![PermissionRule {
                tool_name: "BashTool".to_string(),
                rule_content: None,
            }],
        );
        let ctx = ToolPermissionContext {
            always_deny_rules: deny_rules,
            ask_timeout_secs: 5,
            ..make_manager_ctx()
        };

        let tool = MockTool::new("BashTool");
        let tool_ctx = make_context();
        let progress = MockProgressSender;
        let request = make_request("req-gate-5", "BashTool");
        let (channels, mut event_rx) =
            make_channels(PermissionManager::new(ctx), PermissionGate::new());

        let result =
            execute_tool_with_permission(&tool, &request, &tool_ctx, &channels, &progress).await;

        assert!(result.is_error);
        assert!(result
            .output
            .as_str()
            .unwrap()
            .contains("Permission denied"));
        assert_eq!(tool.call_count.load(Ordering::SeqCst), 0);
        // No prompt may be emitted for a rule-based denial.
        assert!(
            tokio::time::timeout(Duration::from_millis(50), event_rx.recv())
                .await
                .is_err(),
            "no PermissionRequest event should be sent for Deny"
        );
    }

    #[tokio::test]
    async fn test_gated_read_only_ask_does_not_prompt() {
        let tool = MockTool::new("FileReadTool").with_read_only(true);
        let ctx = make_context();
        let progress = MockProgressSender;
        let request = make_request("req-gate-6", "FileReadTool");
        let (channels, mut event_rx) = make_channels(
            PermissionManager::new(make_manager_ctx()),
            PermissionGate::new(),
        );

        let result =
            execute_tool_with_permission(&tool, &request, &ctx, &channels, &progress).await;

        assert!(!result.is_error);
        assert_eq!(tool.call_count.load(Ordering::SeqCst), 1);
        assert!(
            tokio::time::timeout(Duration::from_millis(50), event_rx.recv())
                .await
                .is_err(),
            "read-only tools must not prompt"
        );
    }

    // ── Tool-health enforcement at dispatch ──

    #[tokio::test]
    async fn test_disabled_tool_is_blocked_at_dispatch() {
        let tool = Arc::new(MockTool::new("BashTool"));
        let ctx = make_context();
        let progress = MockProgressSender;
        let requests = vec![make_request("req-th-1", "BashTool")];
        let tools: Vec<Arc<dyn Tool>> = vec![tool.clone()];

        let tracker = Arc::new(crate::engine::tool_health::ToolHealthTracker::new());
        for _ in 0..6 {
            tracker.record_failure("BashTool", "boom");
        }

        let results = execute_tools(&tools, &requests, &ctx, &progress, None, Some(&tracker)).await;

        assert_eq!(results.len(), 1);
        assert!(results[0].is_error);
        assert!(
            results[0]
                .output
                .as_str()
                .unwrap()
                .contains("temporarily disabled"),
            "unexpected output: {:?}",
            results[0].output
        );
        assert_eq!(
            results[0].kind,
            ToolExecutionKind::Blocked,
            "a health-blocked refusal is not a tool failure"
        );
        // The tool itself was never invoked.
        assert_eq!(tool.call_count.load(Ordering::SeqCst), 0);
    }

    // ── Out-of-cwd Glob/Grep search grants ──

    #[test]
    fn test_one_shot_grant_guard_is_identity_scoped() {
        // Two overlapping one-shot grants (tools run in parallel): each guard
        // removes only its own entry, whatever the drop order.
        let granted: crate::permissions::GrantedSearchDirs =
            std::sync::Arc::new(std::sync::RwLock::new(Vec::new()));

        let g1 = OneShotGrantGuard::push(&granted, PathBuf::from("/a"));
        {
            let _g2 = OneShotGrantGuard::push(&granted, PathBuf::from("/b"));
            assert_eq!(
                granted.read().unwrap().as_slice(),
                [PathBuf::from("/a"), PathBuf::from("/b")]
            );
        } // g2 dropped: /b removed, /a untouched
        assert_eq!(granted.read().unwrap().as_slice(), [PathBuf::from("/a")]);
        drop(g1); // g1 dropped: /a removed
        assert!(granted.read().unwrap().is_empty());
    }

    #[test]
    fn test_dir_granted_empty_returns_false() {
        let granted: crate::permissions::GrantedSearchDirs =
            std::sync::Arc::new(std::sync::RwLock::new(Vec::new()));
        assert!(!dir_granted(&granted, std::path::Path::new("/tmp/test")));
    }

    #[test]
    fn test_dir_granted_exact_and_prefix_match() {
        let granted: crate::permissions::GrantedSearchDirs =
            std::sync::Arc::new(std::sync::RwLock::new(vec![
                PathBuf::from("/var/log"),
                PathBuf::from("/tmp/work"),
            ]));

        // Exact match
        assert!(dir_granted(&granted, std::path::Path::new("/var/log")));
        // Child path match
        assert!(dir_granted(
            &granted,
            std::path::Path::new("/var/log/syslog")
        ));
        assert!(dir_granted(
            &granted,
            std::path::Path::new("/tmp/work/subdir/file.txt")
        ));
        // Non-matching paths
        assert!(!dir_granted(&granted, std::path::Path::new("/var/data")));
        assert!(!dir_granted(&granted, std::path::Path::new("/tmp/other")));
    }

    #[tokio::test]
    async fn test_out_of_cwd_search_prompts_and_allow_once_executes() {
        let tool = MockTool::new("GlobTool")
            .with_read_only(true)
            .with_boundary_field("path", BoundaryAccess::Read);
        let ctx = make_context(); // cwd = /tmp
        let progress = MockProgressSender;
        let mut request = make_request("req-search-1", "GlobTool");
        request.input = json!({"pattern": "*.conf", "path": "/etc"});

        let (channels, mut event_rx) =
            make_channels(manager_ctx_with_timeout(5), PermissionGate::new());

        let gate = channels.bridge.gate.clone();
        let responder = tokio::spawn(async move {
            let event = tokio::time::timeout(Duration::from_secs(2), event_rx.recv())
                .await
                .expect("timed out waiting for PermissionRequest")
                .expect("event channel closed");
            match event {
                EngineEvent::PermissionRequest { tool_use_id, .. } => {
                    gate.respond("", &tool_use_id, PermissionDecision::Allow);
                }
                other => panic!("unexpected event: {other:?}"),
            }
        });

        let result =
            execute_tool_with_permission(&tool, &request, &ctx, &channels, &progress).await;
        responder.await.unwrap();

        assert!(!result.is_error);
        assert_eq!(tool.call_count.load(Ordering::SeqCst), 1);
        // The one-shot grant is popped after the call.
        assert!(channels.bridge.granted_dirs.read().unwrap().is_empty());
    }

    #[tokio::test]
    async fn test_out_of_cwd_search_granted_runs_without_prompt() {
        let tool = MockTool::new("GrepTool")
            .with_read_only(true)
            .with_boundary_field("path", BoundaryAccess::Read);
        let ctx = make_context();
        let progress = MockProgressSender;
        let mut request = make_request("req-search-2", "GrepTool");
        request.input = json!({"pattern": "root", "path": "/etc"});

        let (channels, mut event_rx) =
            make_channels(manager_ctx_with_timeout(5), PermissionGate::new());
        channels
            .bridge
            .granted_dirs
            .write()
            .unwrap()
            .push(PathBuf::from("/etc"));

        let result =
            execute_tool_with_permission(&tool, &request, &ctx, &channels, &progress).await;

        // Pre-approved directory: no prompt, tool just runs.
        assert!(event_rx.try_recv().is_err());
        assert!(!result.is_error);
        assert_eq!(tool.call_count.load(Ordering::SeqCst), 1);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn test_out_of_cwd_search_allow_always_records_dir() {
        let tool = MockTool::new("GlobTool")
            .with_read_only(true)
            .with_boundary_field("path", BoundaryAccess::Read);
        let ctx = make_context();
        let progress = MockProgressSender;
        let mut request = make_request("req-search-3", "GlobTool");
        request.input = json!({"pattern": "*.conf", "path": "/etc"});

        let (channels, mut event_rx) =
            make_channels(manager_ctx_with_timeout(5), PermissionGate::new());

        let gate = channels.bridge.gate.clone();
        let responder = tokio::spawn(async move {
            let event = tokio::time::timeout(Duration::from_secs(2), event_rx.recv())
                .await
                .expect("timed out waiting for PermissionRequest")
                .expect("event channel closed");
            if let EngineEvent::PermissionRequest { tool_use_id, .. } = event {
                gate.respond(
                    "",
                    &tool_use_id,
                    PermissionDecision::AllowAlways { rule: None },
                );
            }
        });

        let result =
            execute_tool_with_permission(&tool, &request, &ctx, &channels, &progress).await;
        responder.await.unwrap();

        assert!(!result.is_error);
        // Directory grant is live for future calls...
        assert!(channels
            .bridge
            .granted_dirs
            .read()
            .unwrap()
            .contains(&PathBuf::from("/etc")));
        // ...and recorded in the context. (persist_grants=false in this
        // fixture, so nothing touches the real config.)
        let ctx_now = channels.bridge.manager.read().await.get_context();
        assert!(ctx_now.additional_search_dirs.iter().any(|d| d == "/etc"));
    }

    #[tokio::test]
    async fn test_out_of_cwd_search_deny_blocks_tool() {
        let tool = MockTool::new("GlobTool")
            .with_read_only(true)
            .with_boundary_field("path", BoundaryAccess::Read);
        let ctx = make_context();
        let progress = MockProgressSender;
        let mut request = make_request("req-search-4", "GlobTool");
        request.input = json!({"pattern": "*.conf", "path": "/etc"});

        let (channels, mut event_rx) =
            make_channels(manager_ctx_with_timeout(5), PermissionGate::new());

        let gate = channels.bridge.gate.clone();
        let responder = tokio::spawn(async move {
            let event = tokio::time::timeout(Duration::from_secs(2), event_rx.recv())
                .await
                .expect("timed out waiting for PermissionRequest")
                .expect("event channel closed");
            if let EngineEvent::PermissionRequest { tool_use_id, .. } = event {
                gate.respond("", &tool_use_id, PermissionDecision::Deny);
            }
        });

        let result =
            execute_tool_with_permission(&tool, &request, &ctx, &channels, &progress).await;
        responder.await.unwrap();

        assert!(result.is_error);
        assert_eq!(tool.call_count.load(Ordering::SeqCst), 0);
        // A denial grants nothing.
        assert!(channels.bridge.granted_dirs.read().unwrap().is_empty());
    }

    // ── Out-of-cwd write grants (FileWrite/FileEdit twin of the search flow) ──

    #[cfg(unix)]
    #[tokio::test]
    async fn test_out_of_cwd_write_prompts_and_allow_once_executes() {
        let tool =
            MockTool::new("FileWrite").with_boundary_field("file_path", BoundaryAccess::Write);
        let ctx = make_context(); // cwd = /tmp
        let progress = MockProgressSender;
        let mut request = make_request("req-write-1", "FileWrite");
        request.input = json!({"file_path": "/etc/kervan-write-smoke.txt", "content": "hi"});

        let (channels, mut event_rx) =
            make_channels(manager_ctx_with_timeout(5), PermissionGate::new());

        let gate = channels.bridge.gate.clone();
        let responder = tokio::spawn(async move {
            let event = tokio::time::timeout(Duration::from_secs(2), event_rx.recv())
                .await
                .expect("timed out waiting for PermissionRequest")
                .expect("event channel closed");
            match event {
                EngineEvent::PermissionRequest {
                    tool_use_id,
                    target_path,
                    ..
                } => {
                    // The prompt carries the resolved out-of-boundary target.
                    assert_eq!(target_path.as_deref(), Some("/etc/kervan-write-smoke.txt"));
                    gate.respond("", &tool_use_id, PermissionDecision::Allow);
                }
                other => panic!("unexpected event: {other:?}"),
            }
        });

        let result =
            execute_tool_with_permission(&tool, &request, &ctx, &channels, &progress).await;
        responder.await.unwrap();

        assert!(!result.is_error);
        assert_eq!(tool.call_count.load(Ordering::SeqCst), 1);
        // The one-shot write grant is popped after the call.
        assert!(channels
            .bridge
            .granted_write_dirs
            .read()
            .unwrap()
            .is_empty());
    }

    #[tokio::test]
    async fn test_out_of_cwd_write_granted_runs_without_prompt() {
        let tool =
            MockTool::new("FileEdit").with_boundary_field("file_path", BoundaryAccess::Write);
        let ctx = make_context();
        let progress = MockProgressSender;
        let mut request = make_request("req-write-2", "FileEdit");
        request.input = json!({"file_path": "/etc/app.conf", "old_string": "a", "new_string": "b"});

        let (channels, mut event_rx) =
            make_channels(manager_ctx_with_timeout(5), PermissionGate::new());
        channels
            .bridge
            .granted_write_dirs
            .write()
            .unwrap()
            .push(PathBuf::from("/etc"));

        let result =
            execute_tool_with_permission(&tool, &request, &ctx, &channels, &progress).await;

        // Pre-approved directory: no prompt, tool just runs.
        assert!(event_rx.try_recv().is_err());
        assert!(!result.is_error);
        assert_eq!(tool.call_count.load(Ordering::SeqCst), 1);
    }

    // ── Out-of-cwd read grants (FileRead joins the search flow) ──

    #[cfg(unix)]
    #[tokio::test]
    async fn test_out_of_cwd_file_read_prompts_and_allow_once_executes() {
        let tool = MockTool::new("FileRead")
            .with_read_only(true)
            .with_boundary_field("file_path", BoundaryAccess::Read);
        let ctx = make_context(); // cwd = /tmp
        let progress = MockProgressSender;
        let mut request = make_request("req-read-1", "FileRead");
        request.input = json!({"file_path": "/etc/kervan-read-smoke.txt"});

        let (channels, mut event_rx) =
            make_channels(manager_ctx_with_timeout(5), PermissionGate::new());

        let gate = channels.bridge.gate.clone();
        let responder = tokio::spawn(async move {
            let event = tokio::time::timeout(Duration::from_secs(2), event_rx.recv())
                .await
                .expect("timed out waiting for PermissionRequest")
                .expect("event channel closed");
            match event {
                EngineEvent::PermissionRequest {
                    tool_use_id,
                    target_path,
                    ..
                } => {
                    assert_eq!(target_path.as_deref(), Some("/etc/kervan-read-smoke.txt"));
                    gate.respond("", &tool_use_id, PermissionDecision::Allow);
                }
                other => panic!("unexpected event: {other:?}"),
            }
        });

        let result =
            execute_tool_with_permission(&tool, &request, &ctx, &channels, &progress).await;
        responder.await.unwrap();

        assert!(!result.is_error);
        assert_eq!(tool.call_count.load(Ordering::SeqCst), 1);
        // The one-shot grant is popped after the call.
        assert!(channels.bridge.granted_dirs.read().unwrap().is_empty());
    }

    #[tokio::test]
    async fn test_out_of_cwd_file_read_granted_runs_without_prompt() {
        let tool = MockTool::new("FileRead")
            .with_read_only(true)
            .with_boundary_field("file_path", BoundaryAccess::Read);
        let ctx = make_context();
        let progress = MockProgressSender;
        let mut request = make_request("req-read-2", "FileRead");
        request.input = json!({"file_path": "/etc/notes.txt"});

        let (channels, mut event_rx) =
            make_channels(manager_ctx_with_timeout(5), PermissionGate::new());
        channels
            .bridge
            .granted_dirs
            .write()
            .unwrap()
            .push(PathBuf::from("/etc"));

        let result =
            execute_tool_with_permission(&tool, &request, &ctx, &channels, &progress).await;

        // Pre-approved directory: no prompt, tool just runs.
        assert!(event_rx.try_recv().is_err());
        assert!(!result.is_error);
        assert_eq!(tool.call_count.load(Ordering::SeqCst), 1);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn test_out_of_cwd_file_read_allow_always_records_exact_file() {
        // Issue #417: "Always allow" on a single FileRead used to widen the
        // grant to the file's parent directory (and persist it). The grant
        // must be the exact file the prompt showed.
        let tool = MockTool::new("FileRead")
            .with_read_only(true)
            .with_boundary_field("file_path", BoundaryAccess::Read);
        let ctx = make_context(); // cwd = /tmp
        let progress = MockProgressSender;
        let mut request = make_request("req-read-4", "FileRead");
        request.input = json!({"file_path": "/etc/notes.txt"});

        let (channels, mut event_rx) =
            make_channels(manager_ctx_with_timeout(5), PermissionGate::new());

        let gate = channels.bridge.gate.clone();
        let responder = tokio::spawn(async move {
            let event = tokio::time::timeout(Duration::from_secs(2), event_rx.recv())
                .await
                .expect("timed out waiting for PermissionRequest")
                .expect("event channel closed");
            if let EngineEvent::PermissionRequest { tool_use_id, .. } = event {
                gate.respond(
                    "",
                    &tool_use_id,
                    PermissionDecision::AllowAlways { rule: None },
                );
            }
        });

        let result =
            execute_tool_with_permission(&tool, &request, &ctx, &channels, &progress).await;
        responder.await.unwrap();

        assert!(!result.is_error);
        // The exact file is granted live...
        assert!(channels
            .bridge
            .granted_dirs
            .read()
            .unwrap()
            .contains(&PathBuf::from("/etc/notes.txt")));
        // ...the parent directory is NOT...
        assert!(!channels
            .bridge
            .granted_dirs
            .read()
            .unwrap()
            .contains(&PathBuf::from("/etc")));
        // ...and the record matches the granted scope.
        let ctx_now = channels.bridge.manager.read().await.get_context();
        assert!(ctx_now
            .additional_search_dirs
            .iter()
            .any(|d| d == "/etc/notes.txt"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn test_single_file_grant_covers_only_that_file() {
        // Issue #417 consumption contract: after an exact-file grant,
        // re-reading the SAME file needs no prompt, but a sibling in the
        // same directory must prompt again.
        let tool = MockTool::new("FileRead")
            .with_read_only(true)
            .with_boundary_field("file_path", BoundaryAccess::Read);
        let ctx = make_context();
        let progress = MockProgressSender;

        let (channels, event_rx) =
            make_channels(manager_ctx_with_timeout(5), PermissionGate::new());
        // One receiver, two prompts: park it behind a mutex so each
        // responder task can own it in turn.
        let event_rx = Arc::new(tokio::sync::Mutex::new(event_rx));
        let gate = channels.bridge.gate.clone();

        // First call: AllowAlways on /etc/notes.txt.
        let rx = event_rx.clone();
        let gate1 = gate.clone();
        let responder = tokio::spawn(async move {
            let mut rx = rx.lock().await;
            let event = tokio::time::timeout(Duration::from_secs(2), rx.recv())
                .await
                .expect("timed out waiting for PermissionRequest")
                .expect("event channel closed");
            if let EngineEvent::PermissionRequest { tool_use_id, .. } = event {
                gate1.respond(
                    "",
                    &tool_use_id,
                    PermissionDecision::AllowAlways { rule: None },
                );
            } else {
                panic!("unexpected event: {event:?}");
            }
        });
        let mut request = make_request("req-read-5", "FileRead");
        request.input = json!({"file_path": "/etc/notes.txt"});
        let result =
            execute_tool_with_permission(&tool, &request, &ctx, &channels, &progress).await;
        responder.await.unwrap();
        assert!(!result.is_error);

        // Second call, same file: no prompt, tool runs.
        let mut same = make_request("req-read-6", "FileRead");
        same.input = json!({"file_path": "/etc/notes.txt"});
        let result = execute_tool_with_permission(&tool, &same, &ctx, &channels, &progress).await;
        assert!(
            event_rx.try_lock().unwrap().try_recv().is_err(),
            "same file must not re-prompt"
        );
        assert!(!result.is_error);

        // Third call, sibling file: prompts again (the file grant does not
        // cover the directory).
        let rx = event_rx.clone();
        let responder = tokio::spawn(async move {
            let mut rx = rx.lock().await;
            let event = tokio::time::timeout(Duration::from_secs(2), rx.recv())
                .await
                .expect("timed out waiting for PermissionRequest")
                .expect("event channel closed");
            if let EngineEvent::PermissionRequest { tool_use_id, .. } = event {
                gate.respond("", &tool_use_id, PermissionDecision::Deny);
            } else {
                panic!("unexpected event: {event:?}");
            }
        });
        let mut sibling = make_request("req-read-7", "FileRead");
        sibling.input = json!({"file_path": "/etc/other.txt"});
        let result =
            execute_tool_with_permission(&tool, &sibling, &ctx, &channels, &progress).await;
        responder.await.unwrap();
        assert!(result.is_error, "sibling file was denied by the user");
    }

    #[tokio::test]
    async fn test_file_read_in_cwd_auto_proceeds_without_prompt() {
        let tool = MockTool::new("FileRead")
            .with_read_only(true)
            .with_boundary_field("file_path", BoundaryAccess::Read);
        // The boundary check canonicalizes, so use a real file under a real
        // tempdir cwd; a non-existent POSIX path would prompt on Windows.
        let dir = tempfile::tempdir().unwrap();
        let in_cwd = dir.path().join("in-cwd.txt");
        std::fs::write(&in_cwd, "hello").unwrap();
        let mut ctx = make_context();
        ctx.cwd = dir.path().to_path_buf();
        let progress = MockProgressSender;
        let mut request = make_request("req-read-3", "FileRead");
        request.input = json!({"file_path": in_cwd.to_string_lossy()});

        let (channels, mut event_rx) =
            make_channels(manager_ctx_with_timeout(5), PermissionGate::new());

        let result =
            execute_tool_with_permission(&tool, &request, &ctx, &channels, &progress).await;

        // In-boundary read: no prompt (the read-only auto-proceed path).
        assert!(event_rx.try_recv().is_err());
        assert!(!result.is_error);
        assert_eq!(tool.call_count.load(Ordering::SeqCst), 1);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn test_out_of_cwd_notebook_edit_prompts_and_allow_once_executes() {
        let tool = MockTool::new("NotebookEditTool")
            .with_boundary_field("notebook_path", BoundaryAccess::Write);
        let ctx = make_context();
        let progress = MockProgressSender;
        let mut request = make_request("req-nb-1", "NotebookEditTool");
        request.input = json!({
            "notebook_path": "/etc/kervan-smoke.ipynb",
            "operation": "replace_cell",
            "cell_index": 0,
            "source": ["x"]
        });

        let (channels, mut event_rx) =
            make_channels(manager_ctx_with_timeout(5), PermissionGate::new());

        let gate = channels.bridge.gate.clone();
        let responder = tokio::spawn(async move {
            let event = tokio::time::timeout(Duration::from_secs(2), event_rx.recv())
                .await
                .expect("timed out waiting for PermissionRequest")
                .expect("event channel closed");
            match event {
                EngineEvent::PermissionRequest {
                    tool_use_id,
                    target_path,
                    ..
                } => {
                    assert_eq!(target_path.as_deref(), Some("/etc/kervan-smoke.ipynb"));
                    gate.respond("", &tool_use_id, PermissionDecision::Allow);
                }
                other => panic!("unexpected event: {other:?}"),
            }
        });

        let result =
            execute_tool_with_permission(&tool, &request, &ctx, &channels, &progress).await;
        responder.await.unwrap();

        assert!(!result.is_error);
        assert_eq!(tool.call_count.load(Ordering::SeqCst), 1);
        assert!(channels
            .bridge
            .granted_write_dirs
            .read()
            .unwrap()
            .is_empty());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn test_out_of_cwd_notebook_edit_allow_always_records_exact_file() {
        let tool = MockTool::new("NotebookEditTool")
            .with_boundary_field("notebook_path", BoundaryAccess::Write);
        let ctx = make_context();
        let progress = MockProgressSender;
        let mut request = make_request("req-nb-2", "NotebookEditTool");
        request.input = json!({
            "notebook_path": "/etc/conf/demo.ipynb",
            "operation": "insert_cell",
            "cell_index": 0,
            "cell_type": "code",
            "source": ["x"]
        });

        let (channels, mut event_rx) =
            make_channels(manager_ctx_with_timeout(5), PermissionGate::new());

        let gate = channels.bridge.gate.clone();
        let responder = tokio::spawn(async move {
            let event = tokio::time::timeout(Duration::from_secs(2), event_rx.recv())
                .await
                .expect("timed out waiting for PermissionRequest")
                .expect("event channel closed");
            if let EngineEvent::PermissionRequest { tool_use_id, .. } = event {
                gate.respond(
                    "",
                    &tool_use_id,
                    PermissionDecision::AllowAlways { rule: None },
                );
            }
        });

        let result =
            execute_tool_with_permission(&tool, &request, &ctx, &channels, &progress).await;
        responder.await.unwrap();

        assert!(!result.is_error);
        // The EXACT target file is granted (not the whole tool, and NOT its
        // parent directory — issue #417: a single-file approval must never
        // widen to the parent)...
        assert!(channels
            .bridge
            .granted_write_dirs
            .read()
            .unwrap()
            .contains(&PathBuf::from("/etc/conf/demo.ipynb")));
        assert!(!channels
            .bridge
            .granted_write_dirs
            .read()
            .unwrap()
            .contains(&PathBuf::from("/etc/conf")));
        let ctx_now = channels.bridge.manager.read().await.get_context();
        assert!(ctx_now
            .additional_write_dirs
            .iter()
            .any(|d| d == "/etc/conf/demo.ipynb"));
        // Directory scoping means NO whole-tool rule is recorded.
        assert!(ctx_now.always_allow_rules.is_empty());
    }

    #[tokio::test]
    async fn test_out_of_cwd_notebook_edit_deny_blocks_tool() {
        let tool = MockTool::new("NotebookEditTool")
            .with_boundary_field("notebook_path", BoundaryAccess::Write);
        let ctx = make_context();
        let progress = MockProgressSender;
        let mut request = make_request("req-nb-3", "NotebookEditTool");
        request.input = json!({
            "notebook_path": "/etc/kervan-denied.ipynb",
            "operation": "insert_cell",
            "cell_index": 0,
            "cell_type": "code",
            "source": ["x"]
        });

        let (channels, mut event_rx) =
            make_channels(manager_ctx_with_timeout(5), PermissionGate::new());

        let gate = channels.bridge.gate.clone();
        let responder = tokio::spawn(async move {
            let event = tokio::time::timeout(Duration::from_secs(2), event_rx.recv())
                .await
                .expect("timed out waiting for PermissionRequest")
                .expect("event channel closed");
            if let EngineEvent::PermissionRequest { tool_use_id, .. } = event {
                gate.respond("", &tool_use_id, PermissionDecision::Deny);
            }
        });

        let result =
            execute_tool_with_permission(&tool, &request, &ctx, &channels, &progress).await;
        responder.await.unwrap();

        assert!(result.is_error);
        assert_eq!(tool.call_count.load(Ordering::SeqCst), 0);
        assert!(channels
            .bridge
            .granted_write_dirs
            .read()
            .unwrap()
            .is_empty());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn test_out_of_cwd_write_allow_always_records_exact_file() {
        let tool =
            MockTool::new("FileWrite").with_boundary_field("file_path", BoundaryAccess::Write);
        let ctx = make_context();
        let progress = MockProgressSender;
        let mut request = make_request("req-write-3", "FileWrite");
        request.input = json!({"file_path": "/etc/conf/app.conf", "content": "hi"});

        let (channels, mut event_rx) =
            make_channels(manager_ctx_with_timeout(5), PermissionGate::new());

        let gate = channels.bridge.gate.clone();
        let responder = tokio::spawn(async move {
            let event = tokio::time::timeout(Duration::from_secs(2), event_rx.recv())
                .await
                .expect("timed out waiting for PermissionRequest")
                .expect("event channel closed");
            if let EngineEvent::PermissionRequest { tool_use_id, .. } = event {
                gate.respond(
                    "",
                    &tool_use_id,
                    PermissionDecision::AllowAlways { rule: None },
                );
            }
        });

        let result =
            execute_tool_with_permission(&tool, &request, &ctx, &channels, &progress).await;
        responder.await.unwrap();

        assert!(!result.is_error);
        // The EXACT target file is granted (not the whole tool, and NOT its
        // parent directory — issue #417: approving one file must never open
        // the whole directory)...
        assert!(channels
            .bridge
            .granted_write_dirs
            .read()
            .unwrap()
            .contains(&PathBuf::from("/etc/conf/app.conf")));
        assert!(!channels
            .bridge
            .granted_write_dirs
            .read()
            .unwrap()
            .contains(&PathBuf::from("/etc/conf")));
        // ...and recorded in the context. (persist_grants=false in this
        // fixture, so nothing touches the real config.)
        let ctx_now = channels.bridge.manager.read().await.get_context();
        assert!(ctx_now
            .additional_write_dirs
            .iter()
            .any(|d| d == "/etc/conf/app.conf"));
        // Directory scoping means NO whole-tool rule is recorded — an
        // "always allow" on one directory must not open every path.
        assert!(ctx_now.always_allow_rules.is_empty());
    }

    #[tokio::test]
    async fn test_out_of_cwd_write_deny_blocks_tool() {
        let tool =
            MockTool::new("FileWrite").with_boundary_field("file_path", BoundaryAccess::Write);
        let ctx = make_context();
        let progress = MockProgressSender;
        let mut request = make_request("req-write-4", "FileWrite");
        request.input = json!({"file_path": "/etc/kervan-denied.txt", "content": "hi"});

        let (channels, mut event_rx) =
            make_channels(manager_ctx_with_timeout(5), PermissionGate::new());

        let gate = channels.bridge.gate.clone();
        let responder = tokio::spawn(async move {
            let event = tokio::time::timeout(Duration::from_secs(2), event_rx.recv())
                .await
                .expect("timed out waiting for PermissionRequest")
                .expect("event channel closed");
            if let EngineEvent::PermissionRequest { tool_use_id, .. } = event {
                gate.respond("", &tool_use_id, PermissionDecision::Deny);
            }
        });

        let result =
            execute_tool_with_permission(&tool, &request, &ctx, &channels, &progress).await;
        responder.await.unwrap();

        assert!(result.is_error);
        assert_eq!(tool.call_count.load(Ordering::SeqCst), 0);
        // A denial grants nothing.
        assert!(channels
            .bridge
            .granted_write_dirs
            .read()
            .unwrap()
            .is_empty());
    }

    #[tokio::test]
    async fn test_write_allow_rule_never_expands_the_boundary() {
        // A whole-tool allow rule skips the PROMPT, but must not open the
        // write boundary: no interactive decision happened, so nothing may
        // be added to the granted write dirs. (In production the real
        // FileWriteTool then rejects the path at its own validator — the
        // mock here has no validator, so the call itself runs.)
        let tool =
            MockTool::new("FileWrite").with_boundary_field("file_path", BoundaryAccess::Write);
        let ctx = make_context();
        let progress = MockProgressSender;
        let mut request = make_request("req-write-5", "FileWrite");
        request.input = json!({"file_path": "/etc/kervan-rule-write.txt", "content": "hi"});

        let manager = manager_ctx_with_timeout(5);
        manager.add_allow_always_rule("user", "FileWrite", None);
        let (channels, mut event_rx) = make_channels(manager, PermissionGate::new());

        let result =
            execute_tool_with_permission(&tool, &request, &ctx, &channels, &progress).await;

        assert!(event_rx.try_recv().is_err());
        assert!(channels
            .bridge
            .granted_write_dirs
            .read()
            .unwrap()
            .is_empty());
        assert_eq!(tool.call_count.load(Ordering::SeqCst), 1);
        assert!(!result.is_error);
    }

    #[tokio::test]
    async fn test_execute_tools_none_fails_closed_for_mutating_ask() {
        let tool = Arc::new(MockTool::new("BashTool").with_permission(
            ToolPermissionCheckResult::Ask {
                message: "BashTool requires user confirmation".to_string(),
                updated_input: Value::Null,
            },
        ));
        let tools: Vec<Arc<dyn Tool>> = vec![tool.clone()];
        let ctx = make_context();
        let progress = MockProgressSender;
        let requests = vec![make_request("req-gate-7", "BashTool")];

        let results = execute_tools(&tools, &requests, &ctx, &progress, None, None).await;

        assert_eq!(results.len(), 1);
        assert!(results[0].is_error);
        assert!(results[0]
            .output
            .as_str()
            .unwrap()
            .contains("no permission bridge is attached"));
        assert_eq!(tool.call_count.load(Ordering::SeqCst), 0);
    }

    // ── Headless bridges (team sub-agents, teams.tool_permissions) ──
    //
    // A headless bridge (PermissionBridge::headless, interactive=false)
    // resolves calls against the manager's rules like an interactive one,
    // but an uncovered Ask must fail closed immediately instead of parking
    // on the gate. Regression tests for the team sub-agent denial where
    // every mutating tool died with "interactive permission channel not
    // available in direct execution mode" even though config carried a
    // matching allow rule.

    #[tokio::test]
    async fn headless_allow_rule_runs_mutating_tool_without_prompt() {
        // The issue scenario: config has an allow rule for the tool (user's
        // always_allow_rules), the sub-agent bridge inherits it, so the
        // mutating call must execute with no prompt and no denial.
        let tool = MockTool::new("Bash");
        let ctx = make_context();
        let progress = MockProgressSender;
        let request = make_request("req-headless-1", "Bash");

        let manager = manager_ctx_with_timeout(300);
        manager.add_allow_always_rule("user", "Bash", None);
        let (channels, mut event_rx) = make_headless_channels(manager);

        let result =
            execute_tool_with_permission(&tool, &request, &ctx, &channels, &progress).await;

        assert!(!result.is_error, "output: {:?}", result.output);
        assert_eq!(tool.call_count.load(Ordering::SeqCst), 1);
        assert!(event_rx.try_recv().is_err(), "no prompt may be emitted");
    }

    #[tokio::test]
    async fn headless_uncovered_ask_fails_closed_immediately() {
        // No rule covers the tool: deny right away with an actionable
        // message — never park on the gate for ask_timeout_secs (300s here,
        // so any parking would blow the 1s budget below).
        let tool = MockTool::new("TodoWriteTool");
        let ctx = make_context();
        let progress = MockProgressSender;
        let request = make_request("req-headless-2", "TodoWriteTool");

        let (channels, mut event_rx) = make_headless_channels(manager_ctx_with_timeout(300));

        let result = tokio::time::timeout(
            Duration::from_secs(1),
            execute_tool_with_permission(&tool, &request, &ctx, &channels, &progress),
        )
        .await
        .expect("headless Ask must not park on the gate");

        assert!(result.is_error);
        let msg = result.output.as_str().unwrap();
        assert!(msg.contains("non-interactive"), "message: {msg}");
        assert!(msg.contains("teams.tool_permissions"), "message: {msg}");
        assert_eq!(tool.call_count.load(Ordering::SeqCst), 0);
        assert!(event_rx.try_recv().is_err(), "no prompt may be emitted");
    }

    #[tokio::test]
    async fn headless_bypass_mode_runs_mutating_tool() {
        let tool =
            MockTool::new("FileWrite").with_boundary_field("file_path", BoundaryAccess::Write);
        let ctx = make_context();
        let progress = MockProgressSender;
        let request = make_request("req-headless-3", "FileWrite");

        let mut bypass_ctx = make_manager_ctx();
        bypass_ctx.mode = PermissionMode::BypassPermissions;
        let (channels, mut event_rx) = make_headless_channels(PermissionManager::new(bypass_ctx));

        let result =
            execute_tool_with_permission(&tool, &request, &ctx, &channels, &progress).await;

        assert!(!result.is_error, "output: {:?}", result.output);
        assert_eq!(tool.call_count.load(Ordering::SeqCst), 1);
        assert!(event_rx.try_recv().is_err());
    }

    #[tokio::test]
    async fn headless_bypass_mode_still_honors_deny_rules() {
        let mut deny_rules = std::collections::HashMap::new();
        deny_rules.insert(
            "system".to_string(),
            vec![PermissionRule {
                tool_name: "Bash".to_string(),
                rule_content: None,
            }],
        );
        let mut bypass_ctx = make_manager_ctx();
        bypass_ctx.mode = PermissionMode::BypassPermissions;
        bypass_ctx.always_deny_rules = deny_rules;

        let tool = MockTool::new("Bash");
        let ctx = make_context();
        let progress = MockProgressSender;
        let request = make_request("req-headless-4", "Bash");
        let (channels, _event_rx) = make_headless_channels(PermissionManager::new(bypass_ctx));

        let result =
            execute_tool_with_permission(&tool, &request, &ctx, &channels, &progress).await;

        assert!(result.is_error);
        assert!(result
            .output
            .as_str()
            .unwrap()
            .contains("denied by permission rules"));
        assert_eq!(tool.call_count.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn headless_read_only_out_of_cwd_denied_without_prompt() {
        // Out-of-boundary reads are prompt-bound (only a human can extend
        // the search boundary), so a headless engine is denied immediately.
        let tool = MockTool::new("GlobTool")
            .with_read_only(true)
            .with_boundary_field("path", BoundaryAccess::Read);
        let ctx = make_context(); // cwd = /tmp
        let progress = MockProgressSender;
        let mut request = make_request("req-headless-5", "GlobTool");
        request.input = json!({"pattern": "*.conf", "path": "/etc"});

        let (channels, mut event_rx) = make_headless_channels(manager_ctx_with_timeout(300));

        let result =
            execute_tool_with_permission(&tool, &request, &ctx, &channels, &progress).await;

        assert!(result.is_error);
        let msg = result.output.as_str().unwrap();
        assert!(msg.contains("non-interactive"));
        // A boundary extension can only be remedied by a granted dir — the
        // message must not point at a whole-tool allow rule, which never
        // widens the boundary.
        assert!(msg.contains("additional_search_dirs"), "message: {msg}");
        assert!(!msg.contains("allow rule"), "message: {msg}");
        assert_eq!(tool.call_count.load(Ordering::SeqCst), 0);
        assert!(event_rx.try_recv().is_err());
    }

    #[tokio::test]
    async fn headless_out_of_cwd_write_denied_without_prompt() {
        // Out-of-boundary writes are prompt-bound (only a human can extend
        // the write boundary); headless denial must hint at the write-dir
        // grant knobs, not an allow rule.
        let tool =
            MockTool::new("FileWrite").with_boundary_field("file_path", BoundaryAccess::Write);
        let ctx = make_context(); // cwd = /tmp
        let progress = MockProgressSender;
        let mut request = make_request("req-headless-7", "FileWrite");
        request.input = json!({"file_path": "/etc/kervan-write-probe.txt", "content": "x"});

        let (channels, mut event_rx) = make_headless_channels(manager_ctx_with_timeout(300));

        let result =
            execute_tool_with_permission(&tool, &request, &ctx, &channels, &progress).await;

        assert!(result.is_error);
        let msg = result.output.as_str().unwrap();
        assert!(msg.contains("non-interactive"));
        assert!(msg.contains("additional_write_dirs"), "message: {msg}");
        assert!(!msg.contains("allow rule"), "message: {msg}");
        assert_eq!(tool.call_count.load(Ordering::SeqCst), 0);
        assert!(event_rx.try_recv().is_err());
    }

    #[tokio::test]
    async fn headless_temp_scratch_grant_runs_without_prompt() {
        // #1082: startup seeds the OS temp dir into the write boundary
        // (permissions.allow_temp_scratch_writes, default on) — headless
        // engines write scratch without a grant or prompt. The seed half
        // is pinned in startup's `seeding_knob_*` tests (exact list
        // contents); this test pins the admission half. The seeded root
        // is injected here rather than the real temp dir (the cwd IS /tmp
        // in this harness, so a distinct root proves out-of-cwd admission).
        let tool =
            MockTool::new("FileWrite").with_boundary_field("file_path", BoundaryAccess::Write);
        let ctx = make_context();
        let progress = MockProgressSender;
        let mut request = make_request("req-headless-8", "FileWrite");
        request.input = json!({"file_path": "/var/kervan-scratch-probe/probe.txt", "content": "x"});

        let (channels, mut event_rx) = make_headless_channels(manager_ctx_with_timeout(300));
        channels
            .bridge
            .granted_write_dirs
            .write()
            .unwrap()
            .push(PathBuf::from("/var/kervan-scratch-probe"));

        let result =
            execute_tool_with_permission(&tool, &request, &ctx, &channels, &progress).await;

        assert!(!result.is_error, "output: {:?}", result.output);
        assert_eq!(tool.call_count.load(Ordering::SeqCst), 1);
        assert!(event_rx.try_recv().is_err());
    }

    #[tokio::test]
    async fn headless_read_only_out_of_cwd_granted_runs_without_prompt() {
        // A directory granted interactively in the main session (the bridge
        // shares the daemon's granted-dir lists) keeps working headless.
        let tool = MockTool::new("GrepTool")
            .with_read_only(true)
            .with_boundary_field("path", BoundaryAccess::Read);
        let ctx = make_context();
        let progress = MockProgressSender;
        let mut request = make_request("req-headless-6", "GrepTool");
        request.input = json!({"pattern": "root", "path": "/etc"});

        let (channels, mut event_rx) = make_headless_channels(manager_ctx_with_timeout(300));
        channels
            .bridge
            .granted_dirs
            .write()
            .unwrap()
            .push(PathBuf::from("/etc"));

        let result =
            execute_tool_with_permission(&tool, &request, &ctx, &channels, &progress).await;

        assert!(!result.is_error, "output: {:?}", result.output);
        assert_eq!(tool.call_count.load(Ordering::SeqCst), 1);
        assert!(event_rx.try_recv().is_err());
    }

    // --- maybe_persist_or_truncate tests ---

    fn ctx_with_store(dir: &std::path::Path) -> ToolContext {
        let mut ctx = make_context();
        ctx.tool_result_store = Some(Arc::new(
            crate::infra::tool_result_store::ToolResultStore::with_base_dir(dir.to_path_buf()),
        ));
        ctx
    }

    // Regression (issue #415, defect 3): with a store present, a
    // serialized-object result must be persisted, not fall through to
    // truncation because the trigger and the store used disagreeing
    // thresholds/units.
    #[test]
    fn oversized_object_with_store_is_persisted_not_truncated() {
        let dir = crate::test_support::CanonTestDir::new();
        let ctx = ctx_with_store(dir.path());
        let data = json!({"result": "x".repeat(500)});

        let out = maybe_persist_or_truncate(data, 100, &ctx, "tool-persist-1");

        let text = out.as_str().unwrap();
        assert!(text.contains("<persisted-output>"), "output: {text}");
        assert!(text.contains("Full output saved to"));
    }

    #[test]
    fn oversized_object_without_store_returns_structured_envelope() {
        let ctx = make_context(); // no store
        let data = json!({"result": "y".repeat(500)});

        let out = maybe_persist_or_truncate(data, 100, &ctx, "tool-env-1");

        assert_eq!(out["truncated"], true);
        assert_eq!(out["total_chars"], 513); // {"result":"…500 y…"} serialized
        let preview = out["preview"].as_str().unwrap();
        assert_eq!(preview.chars().count(), 100);
        assert!(preview.starts_with("{\"result\":\"yyy"));
    }

    #[test]
    fn oversized_string_without_store_stays_a_marked_string() {
        let ctx = make_context();
        let data = Value::String("z".repeat(500));

        let out = maybe_persist_or_truncate(data, 100, &ctx, "tool-str-1");

        let text = out.as_str().unwrap();
        assert!(text.contains("[Result truncated: output exceeded 100 characters]"));
        let body = text.split("\n\n[Result truncated").next().unwrap();
        assert_eq!(body.chars().count(), 100);
    }

    #[test]
    fn undersized_result_is_returned_untouched() {
        let dir = tempfile::TempDir::new().unwrap();
        let ctx = ctx_with_store(dir.path());
        let data = json!({"result": "ok"});

        let out = maybe_persist_or_truncate(data.clone(), 100, &ctx, "tool-ok-1");

        assert_eq!(out, data);
    }

    // Regression (issue #415, defect 3, unit alignment): multi-byte content
    // is measured in characters, matching the char-based threshold.
    #[test]
    fn threshold_is_char_based_not_byte_based() {
        let dir = tempfile::TempDir::new().unwrap();
        let ctx = ctx_with_store(dir.path());
        // 100 four-byte chars = 400 bytes but only 100 chars.
        let data = Value::String("😀".repeat(100));

        let out = maybe_persist_or_truncate(data, 100, &ctx, "tool-char-1");

        // Exactly at the cap → untouched (guard is strictly greater-than).
        assert_eq!(out, Value::String("😀".repeat(100)));
    }
}

/// #635: an explicit `always_ask_rules` entry must prompt even for read-only
/// tools. Sibling file so the inline test module here keeps its size.
#[cfg(test)]
#[path = "executor_ask_rule_tests.rs"]
mod ask_rule_tests;

#[cfg(test)]
#[path = "executor_allow_always_tests.rs"]
mod allow_always_tests;

/// #893: execution-kind tests live in a sibling file so this capped module
/// stays at/below its ratchet.
#[cfg(test)]
#[path = "executor_execution_kind_tests.rs"]
mod execution_kind_tests;
