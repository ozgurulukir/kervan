use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::sync::Arc;

use super::trait_def::*;
use crate::engine::query_engine::EngineEvent;
use crate::engine::trust;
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

/// Result of a single tool execution
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ToolExecutionResult {
    pub tool_use_id: String,
    pub tool_name: String,
    pub output: Value,
    pub is_error: bool,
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
        return ToolExecutionResult {
            tool_use_id,
            tool_name,
            output: Value::String(format!("Validation error: {}", message)),
            is_error: true,
        };
    }

    // Step 2: Check permissions
    let permission = tool.check_permissions(&request.input, context).await;
    match permission {
        ToolPermissionCheckResult::Allow { .. } => {}
        ToolPermissionCheckResult::Deny { message } => {
            return ToolExecutionResult {
                tool_use_id,
                tool_name,
                output: Value::String(format!("Permission denied: {}", message)),
                is_error: true,
            };
        }
        ToolPermissionCheckResult::Ask { message, .. } => {
            if tool.is_read_only(&request.input) {
                eprintln!(
                    "[permissions] WARN: Ask permission on read-only tool '{}'; proceeding without confirmation",
                    tool_name
                );
            } else {
                return ToolExecutionResult {
                    tool_use_id,
                    tool_name: tool_name.clone(),
                    output: Value::String(format!(
                        "Permission denied: confirmation required for non-read-only tool '{}' ({}); interactive permission channel not available in direct execution mode",
                        tool_name, message
                    )),
                    is_error: true,
                };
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
            ToolExecutionResult {
                tool_use_id,
                tool_name,
                output,
                is_error: result.is_error,
            }
        }
        Err(err) => ToolExecutionResult {
            tool_use_id,
            tool_name,
            output: Value::String(format!("Tool execution error: {}", err)),
            is_error: true,
        },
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

/// Characters/sequences that make a Bash command ineligible for the #334
/// bundled-script allowance: no chaining, no piping, no backgrounding, no
/// command/variable substitution, no escaping, no redirection, no brace
/// expansion, no newline (a second command line). Conservative on purpose — a
/// command that can compose a second command, feed a payload into a second
/// interpreter, or expand into different bytes than the ones inspected can
/// escape the skill directory, which is the only thing the allowance is scoped
/// to.
///
/// `&&` / `||` are redundant now that `&` and `|` are listed; they stay as
/// belt-and-braces so a future relaxation of the single-char entries cannot
/// silently re-open chaining.
const SKILL_SCRIPT_FORBIDDEN: [&str; 15] = [
    ";", "|", "&", "&&", "||", "$", "$(", "`", ">", "<", "{", "}", "\\", "\n", "\r",
];

/// `-c` is refused outright: `bash -c '<anything>'` hands an arbitrary program
/// to a shell, which no path-prefix check can constrain. Shells accept CLUSTERED
/// short flags, so the check must be by shape, not by exact token: `bash -xc
/// '<program>'` and `sh -lc '<program>'` are the same escape as `-c`, and
/// `--command` is the long spelling of it.
fn skill_script_forbidden_flag(token: &str) -> bool {
    if token.starts_with("--command") {
        return true;
    }
    token.strip_prefix('-').is_some_and(|rest| {
        !rest.is_empty() && rest.chars().all(|c| c.is_ascii_alphabetic()) && rest.contains('c')
    })
}

/// Lexically normalize `.` / `..` WITHOUT touching the filesystem (the
/// existence/canonicalize check comes later, in [`skill_script_canonical`]).
/// Needed so `../..` escapes are caught even for paths that do not exist yet.
fn lexical_normalize(path: &std::path::Path) -> std::path::PathBuf {
    use std::path::Component;
    let mut out = std::path::PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// Split a command into whitespace-separated tokens with simple leading /
/// trailing quotes stripped (`"/a/b.sh"` ⇒ `/a/b.sh`). Never returns empty
/// tokens.
fn skill_script_tokens(command: &str) -> Vec<String> {
    command
        .split_whitespace()
        .map(|t| t.trim_matches('"').trim_matches('\'').to_string())
        .filter(|t| !t.is_empty())
        .collect()
}

/// The path-shaped tokens of a command, or `None` when the command is
/// ineligible for the #334 allowance at all (forbidden metacharacter, a
/// `-c`-family flag, no path token, or nothing but whitespace). A "path token"
/// is any token containing `/` or starting with `.` — flags and bare program
/// names are ignored.
fn skill_script_path_tokens(command: &str) -> Option<Vec<String>> {
    if command.trim().is_empty() {
        return None;
    }
    if SKILL_SCRIPT_FORBIDDEN
        .iter()
        .any(|needle| command.contains(needle))
    {
        return None;
    }
    let tokens = skill_script_tokens(command);
    if tokens.iter().any(|t| skill_script_forbidden_flag(t)) {
        return None;
    }
    let paths: Vec<String> = tokens
        .into_iter()
        .filter(|t| t.contains('/') || t.starts_with('.'))
        .collect();
    if paths.is_empty() {
        return None;
    }
    Some(paths)
}

/// Canonical form of `path` for the prefix comparison: lexical `.`/`..`
/// normalization FIRST (so traversal is removed before any filesystem
/// question is asked), then `canonicalize` (so a symlink is resolved and the
/// comparison is against REAL bytes). Returns `None` when the path cannot be
/// canonicalized — i.e. it does not exist — because an unresolvable path can
/// never be proven to be inside the activated skill directory.
fn skill_script_canonical(path: &std::path::Path) -> Option<std::path::PathBuf> {
    lexical_normalize(path).canonicalize().ok()
}

/// #334 (policy B) the whole allowance decision, as a pure function.
///
/// Returns the ACTIVATED skill directory that the command resolves into when
/// the invocation is permitted, `None` when it is not. The caller (the
/// read-only trust-scope gate in [`execute_tool_with_permission`]) skips the
/// denial only on `Some`, and emits one audit event per PERMITTED call —
/// i.e. only once permission resolution has cleared the call for execution
/// (see [`emit_skill_script_allowed`]).
///
/// Rules, all of which must hold:
/// 1. `allow_skill_scripts` (global config, default false) is true;
/// 2. the activated-directory cell is wired and non-empty;
/// 3. the tool is exactly `Bash`;
/// 4. `input.command` carries none of [`SKILL_SCRIPT_FORBIDDEN`] — no `;`,
///    `|`, `&`, `&&`, `||`, `$`, `$(`, backtick, `>`, `<`, `{`, `}`, `\` or
///    newline — and no `-c`-family / `--command` flag;
/// 5. at least one path-shaped token exists and EVERY such token is
///    ABSOLUTE (the `<skill_content>` wrapper hands the model the absolute
///    `Skill directory:` line, so relative paths are a contract violation);
/// 6. every path token canonicalizes to a location under one of the
///    canonicalized activated skill directories (symlink escapes fail here).
pub(crate) fn skill_script_dir_allowed(
    allow_skill_scripts: bool,
    dirs: Option<&crate::tools::builtins::SkillScriptDirs>,
    tool_name: &str,
    input: &Value,
) -> Option<std::path::PathBuf> {
    if !allow_skill_scripts {
        return None;
    }
    let dirs = dirs?;
    if tool_name != "Bash" {
        return None;
    }
    let command = input.get("command").and_then(|v| v.as_str())?;
    let path_tokens = skill_script_path_tokens(command)?;

    // Snapshot + canonicalize the activated directories (insertion already
    // canonicalizes; re-canonicalizing keeps the check correct even if a
    // test/caller seeded the cell by hand).
    let activated: Vec<std::path::PathBuf> = dirs
        .read()
        .map(|set| set.iter().cloned().collect::<Vec<_>>())
        .unwrap_or_default()
        .into_iter()
        .filter_map(|dir| dir.canonicalize().ok())
        .collect();
    if activated.is_empty() {
        return None;
    }

    let mut matched: Option<std::path::PathBuf> = None;
    for token in path_tokens {
        let raw = std::path::Path::new(&token);
        if !raw.is_absolute() {
            // Relative path token: the contract is absolute-only.
            return None;
        }
        let canonical = skill_script_canonical(raw)?;
        let dir = activated
            .iter()
            .find(|dir| canonical.starts_with(dir))
            .cloned()?;
        matched = Some(dir);
    }
    matched
}

/// Emit the #334 `skill.script_allowed` audit record for a call that is
/// ACTUALLY about to execute.
///
/// Deliberately NOT called where the allowance is granted: the allowance only
/// skips the read-only trust-scope denial, so a call can still be denied by a
/// deny rule, a non-interactive bridge, or an operator "no" / ask timeout. The
/// event means "a skill script was permitted to run", so it is emitted from the
/// execution sites — after rule resolution (and, when prompted, after the gate
/// decision) has cleared the call. `audit` is `None` for every non-allowance
/// call and after the first emission, so calling this on any path is a no-op.
fn emit_skill_script_allowed(audit: Option<(std::path::PathBuf, String)>) {
    if let Some((dir, command)) = audit {
        trust::emit_to(
            None,
            trust::skill_script_allowed_event(&dir.to_string_lossy(), &command),
        );
    }
}

/// Execute a single tool with permission checking via PermissionManager and PermissionGate.
///
/// Flow: validate → check PermissionManager → Allow/Deny/Ask branch → call tool.
/// Ask branch: read-only tools proceed without prompting (same as the direct
/// path); mutating tools send a PermissionRequest event and wait on the gate
/// for the user's decision, auto-denying after the context's `ask_timeout_secs`.
pub async fn execute_tool_with_permission(
    tool: &dyn Tool,
    request: &ToolUseRequest,
    context: &ToolContext,
    permission: &PermissionChannels,
    progress: &dyn ProgressSender,
) -> ToolExecutionResult {
    let tool_name = tool.name().to_string();
    let tool_use_id = request.id.clone();

    // Step 1: Validate input
    let validation = tool.validate_input(&request.input, context).await;
    if let ValidationResult::Invalid { message, .. } = validation {
        return ToolExecutionResult {
            tool_use_id,
            tool_name,
            output: Value::String(format!("Validation error: {}", message)),
            is_error: true,
        };
    }

    // Step 2: Check permissions via PermissionManager.
    // The read guard is scoped so it is never held across the await below —
    // the permission/* IPC handlers need the manager's write lock meanwhile.
    let input_description = serde_json::to_string(&request.input).ok();

    // Workspace trust scope (Phase 2): a session seeded `Trusted(ReadOnly)`
    // denies every mutating tool at the permission layer, before rule
    // resolution. `Unchecked` (shadow mode, internal sessions) and
    // `Trusted(Full)` change nothing — zero delta unless the gate enforced
    // and granted read-only. This consult is the whole consumption side of
    // the seed the per-connection gate writes onto the bridge.
    // #334 (policy B): the activated skill directory when `allow_skill_scripts`
    // waved this call past the read-only trust-scope denial, plus the command
    // it matched. `None` = the allowance did not apply. The audit event is NOT
    // emitted here — see `emit_skill_script_allowed`, called at the execution
    // sites so the record means "permitted", not merely "attempted".
    let mut skill_script_audit: Option<(std::path::PathBuf, String)> = None;

    if permission.bridge.trust_scope.enforces_read_only() && !tool.is_read_only(&request.input) {
        // #334 (policy B, operator-approved): `trust_gate.allow_skill_scripts`
        // is an OPT-IN, default-OFF, global (never project-overridable)
        // allowance for Bash invocations that resolve EXCLUSIVELY to paths
        // under an ACTIVATED skill's own directory. When it applies the
        // read-only trust-scope denial is skipped; rule resolution below still
        // runs (allow/deny/ask rules and BypassPermissions are untouched).
        match skill_script_dir_allowed(
            permission.bridge.allow_skill_scripts,
            permission.bridge.skill_script_dirs.as_ref(),
            &tool_name,
            &request.input,
        ) {
            Some(dir) => {
                skill_script_audit = Some((
                    dir,
                    request
                        .input
                        .get("command")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string(),
                ));
            }
            None => {
                return ToolExecutionResult {
                    tool_use_id,
                    tool_name: tool_name.clone(),
                    output: Value::String(format!(
                        "Permission denied: workspace is trusted read-only; tool '{}' mutates state. \
                     Ask the operator to widen the scope with `kervan trust add --scope full '{}'`.",
                        tool_name,
                        context.cwd.display()
                    )),
                    is_error: true,
                };
            }
        }
    }

    let perm_result = {
        let manager = permission.bridge.manager.read().await;
        manager.check_permission(&tool_name, input_description.as_deref())
    };

    match perm_result {
        PermissionResult::Allow => {
            // Direct execution
            emit_skill_script_allowed(skill_script_audit.take());
            call_tool_and_wrap(tool, request, context, progress).await
        }
        PermissionResult::Deny { message } => ToolExecutionResult {
            tool_use_id,
            tool_name,
            output: Value::String(format!("Permission denied: {}", message)),
            is_error: true,
        },
        PermissionResult::Ask { .. } => {
            // Read-only tools are never worth a prompt: the manager defaults
            // to Ask for everything, and prompting for reads would regress
            // the daemon UX (the direct path lets read-only Ask through too).
            //
            // Exception: a Glob/Grep request whose `path` resolves outside
            // the project cwd (and outside the granted/search-allowed dirs)
            // MUST prompt — reads through those tools are how an agent
            // looks around the rest of the filesystem.
            let mut search_grant: Option<std::path::PathBuf> = None;
            let mut write_grant: Option<std::path::PathBuf> = None;
            if tool.is_read_only(&request.input) {
                match out_of_cwd_search_target(&tool_name, &request.input, &context.cwd) {
                    None => {
                        eprintln!(
                            "[permissions] WARN: Ask permission on read-only tool '{}'; proceeding without confirmation",
                            tool_name
                        );
                        emit_skill_script_allowed(skill_script_audit.take());
                        return call_tool_and_wrap(tool, request, context, progress).await;
                    }
                    Some(target) => {
                        // Pre-approved (config knob or a prior Always grant)
                        // → the tool's own validator will accept it; skip
                        // the prompt.
                        if dir_granted(&permission.bridge.granted_dirs, &target) {
                            emit_skill_script_allowed(skill_script_audit.take());
                            return call_tool_and_wrap(tool, request, context, progress).await;
                        }
                        search_grant = Some(target);
                        // Fall through to the interactive prompt below.
                    }
                }
            } else if let Some(target) =
                out_of_cwd_write_target(&tool_name, &request.input, &context.cwd)
            {
                // The write validator would reject this target. Pre-approved
                // (config knob or a prior Always grant) → the tool accepts
                // it; skip the prompt.
                if dir_granted(&permission.bridge.granted_write_dirs, &target) {
                    emit_skill_script_allowed(skill_script_audit.take());
                    return call_tool_and_wrap(tool, request, context, progress).await;
                }
                write_grant = Some(target);
                // Fall through to the interactive prompt below — an
                // out-of-boundary write needs an explicit human decision,
                // which is also the only thing that can extend the write
                // boundary (whole-tool allow rules never do).
            }

            // A headless bridge (only team sub-agents carry one today; cron
            // and background tasks run permission-None on the direct path)
            // has no human to answer a prompt: an uncovered Ask fails
            // closed immediately instead of parking on the gate for
            // ask_timeout_secs. Pre-approved paths (allow rules, granted
            // dirs) never reach this point — they returned above.
            if !permission.bridge.interactive {
                // The remedy differs by ask flavor: a boundary extension
                // (search_grant/write_grant set) can only be widened by a
                // granted dir — a whole-tool allow rule never does.
                let remedy = if search_grant.is_some() || write_grant.is_some() {
                    "Extend the boundary via permissions.additional_search_dirs / permissions.additional_write_dirs"
                } else {
                    "Cover it with an allow rule (permissions.always_allow_rules)"
                };
                return ToolExecutionResult {
                    tool_use_id,
                    tool_name: tool_name.clone(),
                    output: Value::String(format!(
                        "Permission denied: tool '{}' requires user approval and this engine runs non-interactive (no permission prompt channel). {remedy}, or raise teams.tool_permissions to 'inherit' or 'bypass'",
                        tool_name
                    )),
                    is_error: true,
                };
            }

            // Live knob read: every prompt uses the current config values
            // (config `extra["permissions"]`), so setAskTimeout /
            // setPersistGrants take effect without an engine restart.
            let (ask_timeout, persist_grants) = {
                let manager = permission.bridge.manager.read().await;
                let ctx = manager.get_context();
                (ctx.ask_timeout_duration(), ctx.persist_grants)
            };

            // Resolved out-of-boundary target (when the prompt exists because
            // of one) so gateways can show the real path.
            let target_path = search_grant
                .as_ref()
                .or(write_grant.as_ref())
                .map(|p| p.to_string_lossy().to_string());

            // Send PermissionRequest event to clients — carrying the exact
            // auto-deny window this ask is parked under, so gateway prompts
            // can mirror the daemon's schedule instead of guessing.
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

            // Wait for user response, auto-denying after the timeout
            let rx = permission.bridge.gate.request(&tool_use_id);
            let decision = match tokio::time::timeout(ask_timeout, rx).await {
                Ok(Ok(decision)) => decision,
                Ok(Err(_)) => PermissionDecision::Deny, // channel closed
                Err(_) => PermissionDecision::Deny,     // timeout → auto-deny
            };
            match &decision {
                PermissionDecision::Allow => {
                    eprintln!("[permission-gate] tool='{tool_name}' decision=allow");
                }
                PermissionDecision::AllowAlways { rule } => {
                    eprintln!(
                        "[permission-gate] tool='{tool_name}' decision=allow_always rule='{rule:?}'"
                    );
                }
                PermissionDecision::Deny => {
                    eprintln!("[permission-gate] tool='{tool_name}' decision=deny");
                }
            }

            match decision {
                PermissionDecision::Allow => {
                    // One-shot grant: the approved dir is pushed for exactly
                    // this call. The guard removes it BY IDENTITY on drop, so
                    // concurrent one-shot grants (tools run in parallel) can
                    // never pop each other's entry, and a dropped future still
                    // cleans up after itself.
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
                    if let Some(dir) = search_grant.clone() {
                        // Directory-scoped "Always allow": record the granted
                        // dir (live + persisted) instead of the client's
                        // whole-tool rule, so only this directory opens up.
                        // For FileRead the target is a FILE, so grant its
                        // parent directory — sibling reads in the same
                        // location must not re-prompt.
                        let grant_dir = if tool_name == "FileRead" {
                            dir.parent()
                                .map(|p| p.to_path_buf())
                                .unwrap_or_else(|| dir.clone())
                        } else {
                            dir.clone()
                        };
                        push_granted_dir(&permission.bridge.granted_dirs, grant_dir.clone());
                        let dir_str = grant_dir.to_string_lossy().to_string();
                        {
                            let manager = permission.bridge.manager.write().await;
                            manager.update_context(|c| {
                                if !c.additional_search_dirs.contains(&dir_str) {
                                    c.additional_search_dirs.push(dir_str.clone());
                                }
                            });
                            // The write guard doubles as the serialization point
                            // against the permission.* RPC handlers that save
                            // the same file.
                            if persist_grants {
                                crate::permissions::persist_context_to_config(
                                    &manager.get_context(),
                                );
                            }
                        }
                    } else if let Some(dir) = write_grant.clone() {
                        // Directory-scoped "Always allow" for writes: open the
                        // target's PARENT directory (never the whole tool) in
                        // the write-grant list, so an approved location keeps
                        // working while the boundary stays intact elsewhere.
                        let grant_dir = dir
                            .parent()
                            .map(|p| p.to_path_buf())
                            .unwrap_or_else(|| dir.clone());
                        push_granted_dir(&permission.bridge.granted_write_dirs, grant_dir.clone());
                        let dir_str = grant_dir.to_string_lossy().to_string();
                        {
                            let manager = permission.bridge.manager.write().await;
                            manager.update_context(|c| {
                                if !c.additional_write_dirs.contains(&dir_str) {
                                    c.additional_write_dirs.push(dir_str.clone());
                                }
                            });
                            if persist_grants {
                                crate::permissions::persist_context_to_config(
                                    &manager.get_context(),
                                );
                            }
                        }
                    } else {
                        let manager = permission.bridge.manager.write().await;
                        manager.add_allow_always_rule("user", &tool_name, rule);
                        // The write guard doubles as the serialization point
                        // against the permission.* RPC handlers that save
                        // the same file.
                        if persist_grants {
                            crate::permissions::persist_context_to_config(&manager.get_context());
                        }
                    }
                    emit_skill_script_allowed(skill_script_audit.take());
                    call_tool_and_wrap(tool, request, context, progress).await
                }
                PermissionDecision::Deny => ToolExecutionResult {
                    tool_use_id,
                    tool_name,
                    output: Value::String("Permission denied by user".to_string()),
                    is_error: true,
                },
            }
        }
    }
}

/// If `input` asks the Glob/Grep tools to operate outside the project cwd
/// (or FileRead to read outside it), return the lexically-resolved target
/// (directory or file) that a grant would cover. `None` = not an out-of-cwd
/// search/read (no prompt needed for boundary reasons).
fn out_of_cwd_search_target(
    tool_name: &str,
    input: &Value,
    cwd: &std::path::Path,
) -> Option<std::path::PathBuf> {
    if tool_name != "GlobTool" && tool_name != "GrepTool" && tool_name != "FileRead" {
        return None;
    }
    // Glob/Grep take a search `path`; FileRead takes a `file_path`.
    let path = if tool_name == "FileRead" {
        input.get("file_path")?.as_str()?.trim()
    } else {
        input.get("path")?.as_str()?.trim()
    };
    if path.is_empty() {
        return None;
    }
    // The tools' validator rejects anything outside cwd + granted dirs, so
    // "the validator would fail" is exactly the prompt condition. (An `Ok`
    // here means the path is already inside the boundary.)
    match super::builtins::path_utils::resolve_and_validate_path(path, cwd, &[]) {
        Ok(_) => None,
        Err(_) => {
            // Lexical resolve for the grant record; the tool re-runs the full
            // validation (including symlink canonicalization) after approval.
            let joined = cwd.join(path);
            Some(crate::tools::builtins::path_utils::normalize_path(&joined))
        }
    }
}

/// If `input` asks the FileWrite/FileEdit/NotebookEdit tools to write
/// outside the project cwd, return the lexically-resolved target that a
/// grant would cover. `None` = not an out-of-cwd write (no boundary reason
/// to prompt). The write twin of [`out_of_cwd_search_target`]; pre-approved
/// dirs (config knob / prior Always grants) are filtered by the caller's
/// `dir_granted` check, exactly like the search flow.
fn out_of_cwd_write_target(
    tool_name: &str,
    input: &Value,
    cwd: &std::path::Path,
) -> Option<std::path::PathBuf> {
    if tool_name != "FileWrite" && tool_name != "FileEdit" && tool_name != "NotebookEditTool" {
        return None;
    }
    let path = if tool_name == "NotebookEditTool" {
        input.get("notebook_path")?.as_str()?.trim()
    } else {
        input.get("file_path")?.as_str()?.trim()
    };
    if path.is_empty() {
        return None;
    }
    // The tools' validator rejects anything outside cwd + granted write
    // dirs, so "the validator would fail" is exactly the prompt condition.
    match super::builtins::path_utils::resolve_and_validate_path(path, cwd, &[]) {
        Ok(_) => None,
        Err(_) => {
            // Lexical resolve for the grant record; the tool re-runs the full
            // validation (including symlink canonicalization) after approval.
            let joined = cwd.join(path);
            Some(crate::tools::builtins::path_utils::normalize_path(&joined))
        }
    }
}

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
        return ToolExecutionResult {
            tool_use_id,
            tool_name,
            output: serde_json::json!({"error": "Tool execution aborted by user."}),
            is_error: true,
        };
    }

    let call_result = call_tool_with_abort(tool, request, context, progress).await;
    match call_result {
        Ok(result) => {
            let max_size = tool
                .max_result_size_chars()
                .min(crate::config::tool_output_threshold());
            let output = maybe_persist_or_truncate(result.data, max_size, context, &tool_use_id);
            ToolExecutionResult {
                tool_use_id,
                tool_name,
                output,
                is_error: result.is_error,
            }
        }
        Err(err) => ToolExecutionResult {
            tool_use_id,
            tool_name,
            output: Value::String(format!("Tool execution error: {}", err)),
            is_error: true,
        },
    }
}

/// Try to persist large tool results to disk; fall back to truncation.
///
/// If a `ToolResultStore` is available in the context and the serialized
/// output exceeds the threshold, the full content is written to a file and
/// the in-context value is replaced with a `<persisted-output>` block.
/// Otherwise the old truncation logic is used.
fn maybe_persist_or_truncate(
    data: Value,
    max_size_chars: usize,
    context: &ToolContext,
    tool_use_id: &str,
) -> Value {
    let serialized = match serde_json::to_string(&data) {
        Ok(s) => s,
        Err(_) => return data,
    };

    // Under the size limit — no action needed
    if serialized.len() <= max_size_chars {
        return data;
    }

    // Try persisting via ToolResultStore
    if let Some(ref store) = context.tool_result_store {
        // Extract string content from the Value for persistence
        let content_str = match &data {
            Value::String(s) => s.clone(),
            other => serde_json::to_string(other).unwrap_or_default(),
        };

        if let Some(formatted) = store.persist_and_format(&content_str, tool_use_id) {
            return Value::String(formatted);
        }
    }

    // Fallback: truncate
    let truncated: String = serialized.chars().take(max_size_chars).collect();
    Value::String(format!(
        "{}\n\n[Result truncated: output exceeded {} characters]",
        truncated, max_size_chars
    ))
}

/// Execute a single tool via the gated path when permission channels are
/// available, otherwise the direct fail-closed path.
async fn dispatch_tool(
    tool: &dyn Tool,
    request: &ToolUseRequest,
    context: &ToolContext,
    progress: &dyn ProgressSender,
    permission: Option<&PermissionChannels>,
    tool_health: Option<&std::sync::Arc<crate::engine::tool_health::ToolHealthTracker>>,
) -> ToolExecutionResult {
    // Hard-block tools whose status is Disabled after repeated failures.
    // Degraded tools still run — the system-reminder warns the model.
    if let Some(th) = tool_health {
        if !th.is_available(tool.name()) {
            eprintln!("[tool-health] '{}' blocked (disabled)", tool.name());
            return ToolExecutionResult {
                tool_use_id: request.id.clone(),
                tool_name: tool.name().to_string(),
                output: Value::String(format!(
                    "🚫 Tool '{}' is temporarily disabled after repeated failures. Use an alternative tool or try again later.",
                    tool.name()
                )),
                is_error: true,
            };
        }
    }
    match permission {
        Some(p) => execute_tool_with_permission(tool, request, context, p, progress).await,
        None => execute_tool(tool, request, context, progress).await,
    }
}

/// Execute multiple tools, running concurrency-safe tools in parallel
/// and non-concurrency-safe tools sequentially.
pub async fn execute_tools(
    tools: &[Arc<dyn Tool>],
    requests: &[ToolUseRequest],
    context: &ToolContext,
    progress: &dyn ProgressSender,
    permission: Option<&PermissionChannels>,
    tool_health: Option<&std::sync::Arc<crate::engine::tool_health::ToolHealthTracker>>,
) -> Vec<ToolExecutionResult> {
    if requests.is_empty() {
        return vec![];
    }

    let total = requests.len();

    // Build (original_index, request, tool_ref) tuples
    let mut concurrent: Vec<(usize, &ToolUseRequest, &Arc<dyn Tool>)> = Vec::with_capacity(total);
    let mut sequential: Vec<(usize, &ToolUseRequest, &Arc<dyn Tool>)> = Vec::with_capacity(total);
    let mut not_found: Vec<(usize, &ToolUseRequest)> = Vec::with_capacity(total);

    // Fast O(1) indexed lookup when executing multiple tool requests in a batch
    let tool_map = if requests.len() > 1 {
        Some(ToolMap::new(tools))
    } else {
        None
    };

    for (idx, req) in requests.iter().enumerate() {
        let tool = match &tool_map {
            Some(map) => map.get(&req.name),
            None => find_tool(tools, &req.name),
        };
        match tool {
            Some(tool) => {
                if tool.is_concurrency_safe(&req.input) {
                    concurrent.push((idx, req, tool));
                } else {
                    sequential.push((idx, req, tool));
                }
            }
            None => {
                not_found.push((idx, req));
            }
        }
    }

    let mut results: Vec<Option<ToolExecutionResult>> = vec![None; total];

    // Execute concurrent-safe tools in parallel, bounded by the configured
    // parallel-tool cap so a wide batch cannot stampede the system.
    if !concurrent.is_empty() {
        let semaphore = std::sync::Arc::new(tokio::sync::Semaphore::new(
            crate::config::max_parallel_tools(),
        ));
        let futures: Vec<_> = concurrent
            .iter()
            .map(|(idx, req, tool)| {
                let permit = std::sync::Arc::clone(&semaphore).acquire_owned();
                async move {
                    // The semaphore is never closed, so acquiring always
                    // succeeds; on the impossible error path run unbounded.
                    let _permit = permit.await.ok();
                    (
                        idx,
                        dispatch_tool(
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
        let concurrent_results = futures::future::join_all(futures).await;
        for (idx, result) in concurrent_results {
            results[*idx] = Some(result);
        }
    }

    // Execute sequential tools one by one
    for (idx, req, tool) in &sequential {
        let result = dispatch_tool(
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

    // Handle not-found tools
    for (idx, req) in &not_found {
        results[*idx] = Some(ToolExecutionResult {
            tool_use_id: req.id.clone(),
            tool_name: req.name.clone(),
            output: Value::String(format!("Tool '{}' not found", req.name)),
            is_error: true,
        });
    }

    // Collect all results, guaranteeing 1:1 match with requests so LLM API protocol is never violated
    results
        .into_iter()
        .enumerate()
        .map(|(idx, res)| {
            res.unwrap_or_else(|| {
                let req = &requests[idx];
                ToolExecutionResult {
                    tool_use_id: req.id.clone(),
                    tool_name: req.name.clone(),
                    output: Value::String(
                        "Internal error: tool execution slot not filled".to_string(),
                    ),
                    is_error: true,
                }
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
        let mut index = std::collections::HashMap::with_capacity(tools.len() * 2);
        for (i, tool) in tools.iter().enumerate() {
            let primary = tool.name().to_ascii_lowercase();
            index.entry(primary).or_insert(i);
            for alias in tool.aliases() {
                index.entry(alias.to_ascii_lowercase()).or_insert(i);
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

    struct MockProgressSender;

    #[async_trait::async_trait]
    impl ProgressSender for MockProgressSender {
        async fn send_progress(&self, _tool_use_id: &str, _data: Value) {}
    }

    /// A simple mock tool for testing
    struct MockTool {
        tool_name: String,
        tool_aliases: Vec<String>,
        concurrency_safe: bool,
        read_only: bool,
        max_result_size: usize,
        validation_result: std::sync::Mutex<Option<ValidationResult>>,
        permission_result: std::sync::Mutex<Option<ToolPermissionCheckResult>>,
        call_result: std::sync::Mutex<Option<Result<ToolResult, ToolError>>>,
        call_count: AtomicUsize,
    }

    impl MockTool {
        fn new(name: &str) -> Self {
            Self {
                tool_name: name.to_string(),
                tool_aliases: vec![],
                concurrency_safe: false,
                read_only: false,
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

        fn with_validation(self, result: ValidationResult) -> Self {
            *self.validation_result.lock().unwrap() = Some(result);
            self
        }

        fn with_permission(self, result: ToolPermissionCheckResult) -> Self {
            *self.permission_result.lock().unwrap() = Some(result);
            self
        }

        fn with_call_result(self, result: Result<ToolResult, ToolError>) -> Self {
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

    fn make_context() -> ToolContext {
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

    fn make_request(id: &str, name: &str) -> ToolUseRequest {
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
                    gate.respond(&tool_use_id, PermissionDecision::Allow);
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
                gate.respond(&tool_use_id, PermissionDecision::Deny);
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
        tmp: tempfile::TempDir,
        cell: crate::tools::builtins::SkillScriptDirs,
        dir: std::path::PathBuf,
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
        let dir = skill_dir.canonicalize().expect("canonical skill dir");
        cell.write().expect("cell lock").insert(dir.clone());
        ActivatedSkill {
            tmp,
            cell,
            dir,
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

    /// Knob ON + an absolute path under an ACTIVATED dir ⇒ the trust-scope
    /// denial is skipped. The allowance skips ONLY that denial: an explicit
    /// allow rule is still required to execute (defense in depth), which this
    /// test seeds so the execution path itself is observable.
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
    #[test]
    fn allowance_refuses_out_of_contract_invocations() {
        let skill = activated_skill_dir();
        let script = skill.script.clone();
        let cell = Arc::clone(&skill.cell);
        let outside = skill.tmp.path().join("outside.sh");
        std::fs::write(&outside, "echo nope\n").unwrap();
        let outside = outside
            .canonicalize()
            .unwrap()
            .to_string_lossy()
            .to_string();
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
        let outside = skill.tmp.path().join("secret.sh");
        std::fs::write(&outside, "echo secret\n").unwrap();
        let activated = skill.dir.clone();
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
                crate::api::client::ApiClientConfig {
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

        // The AllowAlways rule must make the next check skip the prompt.
        let manager = channels.bridge.manager.read().await;
        assert!(matches!(
            manager.check_permission("Bash", Some("anything")),
            PermissionResult::Allow
        ));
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
        let tool = MockTool::new("GlobTool").with_read_only(true);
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
                    gate.respond(&tool_use_id, PermissionDecision::Allow);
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
        let tool = MockTool::new("GrepTool").with_read_only(true);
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
        let tool = MockTool::new("GlobTool").with_read_only(true);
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
                gate.respond(&tool_use_id, PermissionDecision::AllowAlways { rule: None });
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
        let tool = MockTool::new("GlobTool").with_read_only(true);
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
                gate.respond(&tool_use_id, PermissionDecision::Deny);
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
        let tool = MockTool::new("FileWrite");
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
                    gate.respond(&tool_use_id, PermissionDecision::Allow);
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
        let tool = MockTool::new("FileEdit");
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
        let tool = MockTool::new("FileRead").with_read_only(true);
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
                    gate.respond(&tool_use_id, PermissionDecision::Allow);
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
        let tool = MockTool::new("FileRead").with_read_only(true);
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

    #[tokio::test]
    async fn test_file_read_in_cwd_auto_proceeds_without_prompt() {
        let tool = MockTool::new("FileRead").with_read_only(true);
        let ctx = make_context();
        let progress = MockProgressSender;
        let mut request = make_request("req-read-3", "FileRead");
        request.input = json!({"file_path": "/tmp/in-cwd.txt"});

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
        let tool = MockTool::new("NotebookEditTool");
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
                    gate.respond(&tool_use_id, PermissionDecision::Allow);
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
    async fn test_out_of_cwd_notebook_edit_allow_always_records_parent_dir() {
        let tool = MockTool::new("NotebookEditTool");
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
                gate.respond(&tool_use_id, PermissionDecision::AllowAlways { rule: None });
            }
        });

        let result =
            execute_tool_with_permission(&tool, &request, &ctx, &channels, &progress).await;
        responder.await.unwrap();

        assert!(!result.is_error);
        // The target's PARENT dir is granted (not the whole tool)...
        assert!(channels
            .bridge
            .granted_write_dirs
            .read()
            .unwrap()
            .contains(&PathBuf::from("/etc/conf")));
        let ctx_now = channels.bridge.manager.read().await.get_context();
        assert!(ctx_now
            .additional_write_dirs
            .iter()
            .any(|d| d == "/etc/conf"));
        // Directory scoping means NO whole-tool rule is recorded.
        assert!(ctx_now.always_allow_rules.is_empty());
    }

    #[tokio::test]
    async fn test_out_of_cwd_notebook_edit_deny_blocks_tool() {
        let tool = MockTool::new("NotebookEditTool");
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
                gate.respond(&tool_use_id, PermissionDecision::Deny);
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
    async fn test_out_of_cwd_write_allow_always_records_parent_dir() {
        let tool = MockTool::new("FileWrite");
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
                gate.respond(&tool_use_id, PermissionDecision::AllowAlways { rule: None });
            }
        });

        let result =
            execute_tool_with_permission(&tool, &request, &ctx, &channels, &progress).await;
        responder.await.unwrap();

        assert!(!result.is_error);
        // The target's PARENT dir is granted (not the whole tool)...
        assert!(channels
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
            .any(|d| d == "/etc/conf"));
        // Directory scoping means NO whole-tool rule is recorded — an
        // "always allow" on one directory must not open every path.
        assert!(ctx_now.always_allow_rules.is_empty());
    }

    #[tokio::test]
    async fn test_out_of_cwd_write_deny_blocks_tool() {
        let tool = MockTool::new("FileWrite");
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
                gate.respond(&tool_use_id, PermissionDecision::Deny);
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
        let tool = MockTool::new("FileWrite");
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
            .contains("interactive permission channel not available"));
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
        let tool = MockTool::new("FileWrite");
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
        let tool = MockTool::new("GlobTool").with_read_only(true);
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
        let tool = MockTool::new("FileWrite");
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
    async fn headless_read_only_out_of_cwd_granted_runs_without_prompt() {
        // A directory granted interactively in the main session (the bridge
        // shares the daemon's granted-dir lists) keeps working headless.
        let tool = MockTool::new("GrepTool").with_read_only(true);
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
}
