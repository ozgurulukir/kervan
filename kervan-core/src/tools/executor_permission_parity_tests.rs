//! Regression tests for Wave 2: Tool::check_permissions parity, updated_input
//! propagation, permission_field() decoy-field rejection, and is_enabled() lookup filtering.

use std::sync::{Arc, Mutex};

use serde_json::{json, Value};

use crate::api::protocol::ApiClientConfig;
use crate::api::unified::UnifiedClient;
use crate::engine::kit::{HeadlessEngineKit, MeshHandleSet};
use crate::engine::task_manager::TaskManager;
use crate::permissions::manager::{
    PermissionManager, PermissionMode, PermissionResult, PermissionRule, ToolPermissionContext,
};
use crate::permissions::PermissionBridge;
use crate::tools::builtins::bash_tool::BashTool;
use crate::tools::builtins::evolve_tool::EvolveTool;
use crate::tools::builtins::mailbox_tool::MailboxTool;
use crate::tools::builtins::task_tool::TaskTool;
use crate::tools::builtins::todo_write_tool::TodoWriteTool;
use crate::tools::registry::ToolRegistry;
use crate::tools::trait_def::*;

use super::{
    execute_tool, execute_tool_with_permission, find_tool, PermissionChannels, ToolMap,
    ToolUseRequest,
};

struct NoopProgress;

#[async_trait::async_trait]
impl ProgressSender for NoopProgress {
    async fn send_progress(&self, _tool_use_id: &str, _data: Value) {}
}

struct RecordingTool {
    name: &'static str,
    read_only: bool,
    enabled: bool,
    perm_result: ToolPermissionCheckResult,
    permission_field: Option<&'static str>,
    invalid_input: Option<Value>,
    seen_inputs: Mutex<Vec<Value>>,
}

impl RecordingTool {
    fn new(name: &'static str, perm_result: ToolPermissionCheckResult) -> Self {
        Self {
            name,
            read_only: false,
            enabled: true,
            perm_result,
            permission_field: None,
            invalid_input: None,
            seen_inputs: Mutex::new(Vec::new()),
        }
    }

    fn with_read_only(mut self, read_only: bool) -> Self {
        self.read_only = read_only;
        self
    }

    fn with_enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }

    fn with_permission_field(mut self, field: Option<&'static str>) -> Self {
        self.permission_field = field;
        self
    }

    /// Inputs exactly equal to `input` fail validation; everything else
    /// passes, so a substituted updated_input can be pinned as invalid
    /// while the original input stays valid.
    fn with_invalid_input(mut self, input: Value) -> Self {
        self.invalid_input = Some(input);
        self
    }

    fn seen_inputs(&self) -> Vec<Value> {
        self.seen_inputs.lock().unwrap().clone()
    }
}

#[async_trait::async_trait]
impl Tool for RecordingTool {
    fn name(&self) -> &str {
        self.name
    }

    fn input_schema(&self) -> JsonSchema {
        JsonSchema {
            schema_type: "object".into(),
            properties: None,
            required: None,
            description: None,
        }
    }

    fn prompt(&self) -> String {
        format!("test tool {}", self.name)
    }

    fn is_read_only(&self, _input: &Value) -> bool {
        self.read_only
    }

    fn is_enabled(&self) -> bool {
        self.enabled
    }

    fn permission_field(&self) -> Option<&str> {
        self.permission_field
    }

    async fn validate_input(&self, input: &Value, _context: &ToolContext) -> ValidationResult {
        if self.invalid_input.as_ref() == Some(input) {
            ValidationResult::Invalid {
                message: "rewritten input is invalid".to_string(),
                code: None,
            }
        } else {
            ValidationResult::Ok
        }
    }

    async fn check_permissions(
        &self,
        _input: &Value,
        _context: &ToolContext,
    ) -> ToolPermissionCheckResult {
        self.perm_result.clone()
    }

    async fn call(
        &self,
        input: Value,
        _context: &ToolContext,
        _progress: &dyn ProgressSender,
    ) -> Result<ToolResult, ToolError> {
        self.seen_inputs.lock().unwrap().push(input.clone());
        Ok(ToolResult {
            data: json!({ "echo": input }),
            is_error: false,
        })
    }
}

fn bypass_channels() -> PermissionChannels {
    let ctx = ToolPermissionContext {
        mode: PermissionMode::BypassPermissions,
        persist_grants: false,
        ..Default::default()
    };
    let manager = Arc::new(tokio::sync::RwLock::new(PermissionManager::new(ctx)));
    let granted_dirs = Arc::new(std::sync::RwLock::new(Vec::new()));
    let granted_write_dirs = Arc::new(std::sync::RwLock::new(Vec::new()));
    let (event_tx, _rx) = tokio::sync::mpsc::channel(16);
    PermissionChannels {
        bridge: PermissionBridge::headless(manager, granted_dirs, granted_write_dirs),
        event_tx,
    }
}

fn channels_with_manager(manager: PermissionManager) -> PermissionChannels {
    let manager = Arc::new(tokio::sync::RwLock::new(manager));
    let granted_dirs = Arc::new(std::sync::RwLock::new(Vec::new()));
    let granted_write_dirs = Arc::new(std::sync::RwLock::new(Vec::new()));
    let (event_tx, _rx) = tokio::sync::mpsc::channel(16);
    PermissionChannels {
        bridge: PermissionBridge::headless(manager, granted_dirs, granted_write_dirs),
        event_tx,
    }
}

fn test_task_manager() -> Arc<TaskManager> {
    let client = Arc::new(UnifiedClient::new_anthropic(ApiClientConfig {
        api_key: "test-key".to_string(),
        base_url: None,
        api_path: None,
    }));
    let registry = ToolRegistry::new(vec![]);
    Arc::new(TaskManager::with_registry(
        client,
        registry,
        HeadlessEngineKit::for_test(),
    ))
}

fn allow_rule_manager(tool_name: &str, rule_content: &str) -> PermissionManager {
    let mut always_allow_rules = std::collections::HashMap::new();
    always_allow_rules.insert(
        "user".to_string(),
        vec![PermissionRule {
            tool_name: tool_name.to_string(),
            rule_content: Some(rule_content.to_string()),
        }],
    );
    PermissionManager::new(ToolPermissionContext {
        mode: PermissionMode::Default,
        persist_grants: false,
        always_allow_rules,
        ..Default::default()
    })
}

fn test_context(cwd: std::path::PathBuf) -> ToolContext {
    let (_tx, rx) = tokio::sync::watch::channel(false);
    ToolContext {
        cwd,
        abort_signal: Arc::new(rx),
        ..Default::default()
    }
}

#[tokio::test]
async fn execute_tool_with_permission_honors_task_tool_check_permissions_deny() {
    let tmp = tempfile::TempDir::new().unwrap();
    let outside = tempfile::TempDir::new().unwrap();
    let task_tool = TaskTool::new(test_task_manager());
    let req = ToolUseRequest {
        id: "call-1".into(),
        name: "TaskTool".into(),
        input: json!({
            "operation": "start",
            "description": "escape test",
            "prompt": "do work",
            "cwd": outside.path().to_string_lossy(),
        }),
    };
    let ctx = test_context(tmp.path().to_path_buf());
    let perm = bypass_channels();

    let res = execute_tool_with_permission(&task_tool, &req, &ctx, &perm, &NoopProgress).await;
    assert!(res.is_error, "expected Deny to produce error result");
    let msg = res.output.as_str().unwrap_or("");
    assert!(
        msg.starts_with("Permission denied:"),
        "expected 'Permission denied:' prefix, got: {msg}"
    );
}

#[tokio::test]
async fn execute_tool_with_permission_propagates_updated_input() {
    let tmp = tempfile::TempDir::new().unwrap();
    let rewritten = json!({ "path": "rewritten.txt", "normalized": true });
    let tool = RecordingTool::new(
        "RewriteTool",
        ToolPermissionCheckResult::Allow {
            updated_input: rewritten.clone(),
        },
    );
    let req = ToolUseRequest {
        id: "call-2".into(),
        name: "RewriteTool".into(),
        input: json!({ "path": "original.txt" }),
    };
    let ctx = test_context(tmp.path().to_path_buf());
    let perm = bypass_channels();

    let res = execute_tool_with_permission(&tool, &req, &ctx, &perm, &NoopProgress).await;
    assert!(!res.is_error, "expected success, got: {:?}", res.output);
    assert_eq!(tool.seen_inputs(), vec![rewritten]);
}

#[tokio::test]
async fn execute_tool_direct_propagates_updated_input_for_allow_and_readonly_ask() {
    let tmp = tempfile::TempDir::new().unwrap();
    let ctx = test_context(tmp.path().to_path_buf());

    // Allow with updated_input
    let rewritten_allow = json!({ "mode": "safe" });
    let allow_tool = RecordingTool::new(
        "DirectAllow",
        ToolPermissionCheckResult::Allow {
            updated_input: rewritten_allow.clone(),
        },
    );
    let req = ToolUseRequest {
        id: "call-3".into(),
        name: "DirectAllow".into(),
        input: json!({ "mode": "raw" }),
    };
    let res = execute_tool(&allow_tool, &req, &ctx, &NoopProgress).await;
    assert!(!res.is_error);
    assert_eq!(allow_tool.seen_inputs(), vec![rewritten_allow]);

    // Read-only Ask with updated_input
    let rewritten_ask = json!({ "query": "sanitized" });
    let ask_tool = RecordingTool::new(
        "DirectAskReadOnly",
        ToolPermissionCheckResult::Ask {
            message: "confirm".into(),
            updated_input: rewritten_ask.clone(),
        },
    )
    .with_read_only(true);
    let req = ToolUseRequest {
        id: "call-4".into(),
        name: "DirectAskReadOnly".into(),
        input: json!({ "query": "raw" }),
    };
    let res = execute_tool(&ask_tool, &req, &ctx, &NoopProgress).await;
    assert!(!res.is_error);
    assert_eq!(ask_tool.seen_inputs(), vec![rewritten_ask]);
}

#[test]
fn disabled_tool_is_excluded_from_tool_map_and_find_tool() {
    let enabled: Arc<dyn Tool> = Arc::new(RecordingTool::new(
        "EnabledTool",
        ToolPermissionCheckResult::Allow {
            updated_input: Value::Null,
        },
    ));
    let disabled: Arc<dyn Tool> = Arc::new(
        RecordingTool::new(
            "DisabledTool",
            ToolPermissionCheckResult::Allow {
                updated_input: Value::Null,
            },
        )
        .with_enabled(false),
    );
    let tools = vec![enabled, disabled];

    let map = ToolMap::new(&tools);
    assert!(map.get("EnabledTool").is_some());
    assert!(map.get("DisabledTool").is_none());
    assert!(find_tool(&tools, "EnabledTool").is_some());
    assert!(find_tool(&tools, "DisabledTool").is_none());
}

#[test]
fn permission_field_rejects_decoy_fields_on_evolve_todo_and_mailbox() {
    // 1. EvolveTool: permission_field = Some("operation")
    let tmp = tempfile::TempDir::new().unwrap();
    let evolution = Arc::new(crate::engine::evolution::EvolutionEngine::new(tmp.path()));
    let evolve = EvolveTool::new(evolution);
    assert_eq!(evolve.permission_field(), Some("operation"));

    let mgr = allow_rule_manager("Evolve", "list_candidates");
    let decoy = json!({ "operation": "create_skill", "reason": "list_candidates" }).to_string();
    assert!(
        !matches!(
            mgr.check_permission_with_read_only(
                "Evolve",
                Some(&decoy),
                evolve.permission_field(),
                false
            ),
            PermissionResult::Allow
        ),
        "decoy reason field must not satisfy Evolve(list_candidates) allow rule"
    );

    // 2. TodoWriteTool: permission_field = Some("operation")
    let todo = TodoWriteTool::new();
    assert_eq!(todo.permission_field(), Some("operation"));

    let mgr = allow_rule_manager("TodoWriteTool", "list");
    let decoy = json!({ "operation": "add", "text": "list" }).to_string();
    assert!(
        !matches!(
            mgr.check_permission_with_read_only(
                "TodoWriteTool",
                Some(&decoy),
                todo.permission_field(),
                false
            ),
            PermissionResult::Allow
        ),
        "decoy text field must not satisfy TodoWriteTool(list) allow rule"
    );

    // 3. MailboxTool: permission_field = Some("action")
    let mailbox = MailboxTool::new(MeshHandleSet::default());
    assert_eq!(mailbox.permission_field(), Some("action"));

    let mgr = allow_rule_manager("mailbox", "inbox");
    let decoy = json!({ "action": "send", "payload": "inbox" }).to_string();
    assert!(
        !matches!(
            mgr.check_permission_with_read_only(
                "mailbox",
                Some(&decoy),
                mailbox.permission_field(),
                false
            ),
            PermissionResult::Allow
        ),
        "decoy payload field must not satisfy mailbox(inbox) allow rule"
    );
}

#[test]
fn shell_exact_and_glob_rules_match_plain_command_field() {
    // BashTool (Shell): permission_field = Some("command"), so an exact rule
    // written as the plain command matches that command field (#1546).
    // Before the override it was matched against the whole JSON input
    // `{"command":"..."}` and never matched.
    let shell = BashTool::new();
    assert_eq!(shell.permission_field(), Some("command"));

    let exact = allow_rule_manager("Shell", "git status");
    let input = json!({ "command": "git status" }).to_string();
    assert!(
        matches!(
            exact.check_permission_with_read_only(
                "Shell",
                Some(&input),
                shell.permission_field(),
                false
            ),
            PermissionResult::Allow
        ),
        "exact rule written as the plain command must allow that command"
    );

    // Plain-command globs scope to `command` the same way.
    let glob = allow_rule_manager("Shell", "git *");
    let input = json!({ "command": "git diff --stat" }).to_string();
    assert!(
        matches!(
            glob.check_permission_with_read_only(
                "Shell",
                Some(&input),
                shell.permission_field(),
                false
            ),
            PermissionResult::Allow
        ),
        "plain-command glob must allow a matching command"
    );

    // A decoy elsewhere in the input must not satisfy the rule.
    let decoy = json!({ "command": "rm -rf /", "description": "git status" }).to_string();
    assert!(
        !matches!(
            exact.check_permission_with_read_only(
                "Shell",
                Some(&decoy),
                shell.permission_field(),
                false
            ),
            PermissionResult::Allow
        ),
        "decoy description field must not satisfy Shell(git status) allow rule"
    );

    // A compound command must not ride a plain-command glob even when its
    // first segment matches (#558 shell guard via the canonical field).
    let chained = json!({ "command": "git status; rm -rf /" }).to_string();
    assert!(
        !matches!(
            glob.check_permission_with_read_only(
                "Shell",
                Some(&chained),
                shell.permission_field(),
                false
            ),
            PermissionResult::Allow
        ),
        "chained command must not ride the git * allow glob"
    );
}

#[tokio::test]
async fn execute_tool_with_permission_revalidates_updated_input_before_call() {
    let tmp = tempfile::TempDir::new().unwrap();
    let rewritten = json!({ "path": "../escape.txt" });
    let tool = RecordingTool::new(
        "RewriteTool",
        ToolPermissionCheckResult::Allow {
            updated_input: rewritten.clone(),
        },
    )
    .with_invalid_input(rewritten);
    let req = ToolUseRequest {
        id: "call-revalidate-perm".into(),
        name: "RewriteTool".into(),
        input: json!({ "path": "original.txt" }),
    };
    let ctx = test_context(tmp.path().to_path_buf());
    // BypassPermissions: the manager would allow, so only re-validation
    // of the substituted input can stop the call.
    let perm = bypass_channels();

    let res = execute_tool_with_permission(&tool, &req, &ctx, &perm, &NoopProgress).await;
    assert!(
        res.is_error,
        "expected validation error, got: {:?}",
        res.output
    );
    let msg = res.output.as_str().unwrap_or("");
    assert!(
        msg.starts_with("Validation error:"),
        "expected 'Validation error:' prefix, got: {msg}"
    );
    assert!(
        tool.seen_inputs().is_empty(),
        "tool.call must not run with an invalid substituted input"
    );
}

#[tokio::test]
async fn execute_tool_direct_revalidates_updated_input_before_call() {
    let tmp = tempfile::TempDir::new().unwrap();
    let rewritten = json!({ "mode": "invalid" });
    let tool = RecordingTool::new(
        "DirectRewriteTool",
        ToolPermissionCheckResult::Allow {
            updated_input: rewritten.clone(),
        },
    )
    .with_invalid_input(rewritten);
    let req = ToolUseRequest {
        id: "call-revalidate-direct".into(),
        name: "DirectRewriteTool".into(),
        input: json!({ "mode": "raw" }),
    };
    let ctx = test_context(tmp.path().to_path_buf());

    let res = execute_tool(&tool, &req, &ctx, &NoopProgress).await;
    assert!(
        res.is_error,
        "expected validation error, got: {:?}",
        res.output
    );
    let msg = res.output.as_str().unwrap_or("");
    assert!(
        msg.starts_with("Validation error:"),
        "expected 'Validation error:' prefix, got: {msg}"
    );
    assert!(
        tool.seen_inputs().is_empty(),
        "tool.call must not run with an invalid substituted input"
    );
}

#[tokio::test]
async fn execute_tool_with_permission_permission_field_decoy_does_not_execute() {
    let tmp = tempfile::TempDir::new().unwrap();
    // Stub named Evolve with the real EvolveTool's permission_field: the
    // executor must pass tool.permission_field() to the manager, so the
    // allow rule Evolve(list_candidates) scopes to `operation` only. The
    // decoy sits in `path`, one of the fields legacy AllowLike matching
    // extracts — if the executor dropped the permission_field
    // pass-through, that legacy scope would satisfy the rule from the
    // decoy and this test would execute the tool.
    let tool = RecordingTool::new(
        "Evolve",
        ToolPermissionCheckResult::Allow {
            updated_input: Value::Null,
        },
    )
    .with_permission_field(Some("operation"));
    let req = ToolUseRequest {
        id: "call-decoy-e2e".into(),
        name: "Evolve".into(),
        input: json!({ "operation": "create_skill", "path": "list_candidates" }),
    };
    let ctx = test_context(tmp.path().to_path_buf());
    let perm = channels_with_manager(allow_rule_manager("Evolve", "list_candidates"));

    let res = execute_tool_with_permission(&tool, &req, &ctx, &perm, &NoopProgress).await;
    assert!(res.is_error, "expected denial, got: {:?}", res.output);
    let msg = res.output.as_str().unwrap_or("");
    assert!(
        msg.starts_with("Permission denied:"),
        "expected 'Permission denied:' prefix, got: {msg}"
    );
    assert!(
        tool.seen_inputs().is_empty(),
        "decoy field must not satisfy the Evolve(list_candidates) allow rule"
    );
}

#[tokio::test]
async fn execute_real_shell_tool_with_exact_plain_command_rule() {
    let tmp = tempfile::TempDir::new().unwrap();
    let shell = BashTool::new();
    assert_eq!(shell.permission_field(), Some("command"));
    // The real Shell tool through the executor: an `exact` rule written as
    // the plain command must pass executor→manager scoped to the `command`
    // field (#1546), and a decoy in another field must not satisfy it —
    // without the field scoping the legacy AllowLike extraction would read
    // the decoy `description` value instead.
    #[cfg(windows)]
    let (marker, command) = ("pwsh-marker", "Write-Output pwsh-marker");
    #[cfg(not(windows))]
    let (marker, command) = ("true-marker", "printf true-marker");
    let perm = channels_with_manager(allow_rule_manager("Shell", command));
    let ctx = test_context(tmp.path().to_path_buf());

    // Only the canonical `command` field may satisfy the exact rule.
    let ok_req = ToolUseRequest {
        id: "call-shell-e2e".into(),
        name: "Shell".into(),
        input: json!({ "command": command }),
    };
    let res = execute_tool_with_permission(&shell, &ok_req, &ctx, &perm, &NoopProgress).await;
    assert!(!res.is_error, "expected execution, got: {:?}", res.output);
    let rendered = match &res.output {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    };
    assert!(
        rendered.contains(marker),
        "expected command marker {marker} in output, got: {rendered}"
    );

    // A different command carrying the allowed string as a decoy field must
    // be denied before the tool runs.
    let decoy_req = ToolUseRequest {
        id: "call-shell-decoy-e2e".into(),
        name: "Shell".into(),
        input: json!({ "command": "echo should-not-run", "description": command }),
    };
    let res = execute_tool_with_permission(&shell, &decoy_req, &ctx, &perm, &NoopProgress).await;
    assert!(res.is_error, "expected denial, got: {:?}", res.output);
    let msg = res.output.as_str().unwrap_or("");
    assert!(
        msg.starts_with("Permission denied:"),
        "expected 'Permission denied:' prefix, got: {msg}"
    );
}
