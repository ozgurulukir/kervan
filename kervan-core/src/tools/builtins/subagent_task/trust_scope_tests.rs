//! Regression tests for #1394: originating workspace trust scope carried to
//! the executing node and stamped onto the worker bridge kit.

use super::*;
use crate::engine::query_engine::NoopProgressSender;
use crate::engine::trust::{TrustScope, TrustScopeStatus};
use crate::permissions::manager::{PermissionManager, ToolPermissionContext};
use crate::tools::executor::{execute_tool_with_permission, PermissionChannels, ToolUseRequest};
use crate::tools::trait_def::{JsonSchema, ProgressSender};
use std::sync::Mutex as StdMutex;
use tempfile::TempDir;

struct ScopeCaptureRunner {
    seen: StdMutex<Option<SubagentRunSpec>>,
}

#[async_trait]
impl SubagentRunner for ScopeCaptureRunner {
    async fn run(
        &self,
        spec: SubagentRunSpec,
        _abort_rx: watch::Receiver<bool>,
    ) -> Result<AgentResult, TeamError> {
        *self.seen.lock().unwrap() = Some(spec);
        Ok(AgentResult::success("agent-1", "ok".to_string()))
    }
}

fn scope_request_input() -> Value {
    serde_json::json!({
        "agent_id": "agent-1",
        "prompt": "build the widget",
        "model": "test-model",
        "cwd": "/caller-machine/home/proj",
        "session_id": "team-1-agent-1",
        "team_id": "team-1",
    })
}

fn kit_with_headless_bridge() -> HeadlessEngineKit {
    let mut kit = HeadlessEngineKit::for_test();
    kit.permission = Some(crate::permissions::PermissionBridge::headless(
        Arc::new(tokio::sync::RwLock::new(PermissionManager::new(
            ToolPermissionContext::default(),
        ))),
        Arc::new(std::sync::RwLock::new(vec![PathBuf::from("/host-state")])),
        Arc::new(std::sync::RwLock::new(vec![PathBuf::from("/host-state")])),
    ));
    kit
}

#[test]
fn parse_trust_scope_fails_closed_on_absent_or_malformed_values() {
    assert_eq!(
        parse_trust_scope(&serde_json::json!({})).expect("absent clamps"),
        TrustScopeStatus::Trusted(TrustScope::ReadOnly)
    );
    assert_eq!(
        parse_trust_scope(&serde_json::json!({ "trust_scope": null })).expect("null clamps"),
        TrustScopeStatus::Trusted(TrustScope::ReadOnly)
    );
    for (wire, expected) in [
        ("read-only", TrustScopeStatus::Trusted(TrustScope::ReadOnly)),
        ("full", TrustScopeStatus::Trusted(TrustScope::Full)),
        ("unchecked", TrustScopeStatus::Unchecked),
    ] {
        assert_eq!(
            parse_trust_scope(&serde_json::json!({ "trust_scope": wire }))
                .expect("valid wire spelling"),
            expected
        );
    }
    for bad in ["admin", "ReadOnly", ""] {
        assert!(
            parse_trust_scope(&serde_json::json!({ "trust_scope": bad })).is_err(),
            "'{bad}' must be refused"
        );
    }
    assert!(parse_trust_scope(&serde_json::json!({ "trust_scope": 1 })).is_err());
}

#[test]
fn sandbox_kit_for_cwd_stamps_trust_scope_without_leaking_to_host_kit() {
    let sandbox = TempDir::new().unwrap();
    let kit = kit_with_headless_bridge();
    let scoped = sandbox_kit_for_cwd(
        &kit,
        sandbox.path(),
        TrustScopeStatus::Trusted(TrustScope::ReadOnly),
    );
    let bridge = scoped.permission.expect("scoped bridge");
    assert_eq!(
        bridge.trust_scope,
        TrustScopeStatus::Trusted(TrustScope::ReadOnly)
    );
    assert!(bridge.trust_scope.enforces_read_only());
    assert_eq!(
        kit.permission.as_ref().expect("host bridge").trust_scope,
        TrustScopeStatus::Unchecked,
        "the shared host kit must never inherit a remote run's scope"
    );
}

/// Mutating tool with no boundary path: under `Trusted(ReadOnly)` the
/// trust-scope check must refuse it before the permission manager or `call`.
struct MutatingTool {
    calls: StdMutex<usize>,
}

#[async_trait]
impl Tool for MutatingTool {
    fn name(&self) -> &str {
        "MutatingTool"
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
        false
    }
    fn prompt(&self) -> String {
        "mutates state".to_string()
    }
    async fn call(
        &self,
        _input: Value,
        _context: &ToolContext,
        _progress: &dyn ProgressSender,
    ) -> Result<ToolResult, ToolError> {
        *self.calls.lock().unwrap() += 1;
        Ok(ToolResult {
            data: serde_json::json!({ "ran": true }),
            is_error: false,
        })
    }
}

#[tokio::test]
async fn sandbox_kit_read_only_trust_scope_denies_mutating_tool() {
    let sandbox = TempDir::new().unwrap();
    let kit = kit_with_headless_bridge();
    let mut scoped = sandbox_kit_for_cwd(
        &kit,
        sandbox.path(),
        TrustScopeStatus::Trusted(TrustScope::ReadOnly),
    );
    // Even a global allow rule cannot override the read-only trust scope.
    scoped
        .permission
        .as_mut()
        .expect("scoped bridge")
        .manager
        .write()
        .await
        .set_mode(crate::permissions::manager::PermissionMode::BypassPermissions);

    let tool = MutatingTool {
        calls: StdMutex::new(0),
    };
    let (event_tx, _event_rx) = tokio::sync::mpsc::channel(8);
    let channels = PermissionChannels::new(scoped.permission.unwrap(), event_tx);
    let ctx = ToolContext {
        cwd: sandbox.path().to_path_buf(),
        ..Default::default()
    };
    let req = ToolUseRequest {
        id: "req-read-only".to_string(),
        name: "MutatingTool".to_string(),
        input: serde_json::json!({}),
    };
    let result =
        execute_tool_with_permission(&tool, &req, &ctx, &channels, &NoopProgressSender).await;
    assert!(
        result.is_error,
        "read-only scope must deny the mutating tool"
    );
    let msg = result.output.as_str().unwrap_or_default();
    assert!(
        msg.contains("workspace is trusted read-only"),
        "denial must name the trust scope: {msg}"
    );
    assert_eq!(*tool.calls.lock().unwrap(), 0, "tool must never be called");
}

#[tokio::test]
async fn subagent_task_tool_forwards_validated_trust_scope_to_runner() {
    let sandbox = TempDir::new().unwrap();
    let runner = Arc::new(ScopeCaptureRunner {
        seen: StdMutex::new(None),
    });
    let tool = SubagentTaskTool::with_runner(runner.clone(), None);
    let ctx = ToolContext {
        cwd: sandbox.path().to_path_buf(),
        ..Default::default()
    };
    let mut input = scope_request_input();
    input["trust_scope"] = serde_json::json!("read-only");
    let out = tool
        .call(input, &ctx, &NoopProgressSender)
        .await
        .expect("valid scope runs");
    assert!(!out.is_error);
    assert_eq!(
        runner
            .seen
            .lock()
            .unwrap()
            .as_ref()
            .expect("runner")
            .trust_scope,
        TrustScopeStatus::Trusted(TrustScope::ReadOnly)
    );

    // Absent scope clamps to read-only, never an implicit unchecked grant.
    let out = tool
        .call(scope_request_input(), &ctx, &NoopProgressSender)
        .await
        .expect("absent scope clamps to read-only");
    assert!(!out.is_error);
    assert_eq!(
        runner
            .seen
            .lock()
            .unwrap()
            .as_ref()
            .expect("runner")
            .trust_scope,
        TrustScopeStatus::Trusted(TrustScope::ReadOnly)
    );

    // Malformed scope fails closed before the runner is invoked.
    let mut bad = scope_request_input();
    bad["trust_scope"] = serde_json::json!("admin");
    let err = tool
        .call(bad, &ctx, &NoopProgressSender)
        .await
        .expect_err("malformed scope refused");
    assert!(err.to_string().contains("invalid 'trust_scope'"));
}
