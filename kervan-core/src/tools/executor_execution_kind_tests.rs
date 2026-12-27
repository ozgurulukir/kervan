//! Execution-kind attribution tests for #893. Sibling file so the inline
//! `executor.rs` test module stays at/below its file-length ratchet.

use super::tests::{make_context, make_request, MockProgressSender, MockTool};
use super::{call_tool_and_wrap, execute_tool};
use crate::tools::execution_result::ToolExecutionKind;
use crate::tools::trait_def::{
    JsonSchema, ProgressSender, Tool, ToolContext, ToolError, ToolPermissionCheckResult,
    ToolResult, ValidationResult,
};
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

fn make_aborted_context() -> ToolContext {
    let (tx, rx) = tokio::sync::watch::channel(true);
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

#[tokio::test]
async fn aborted_err_sets_aborted_kind() {
    let tool = MockTool::new("AbortingTool").with_call_result(Err(ToolError::Aborted));
    let ctx = make_context();
    let request = make_request("req-abort", "AbortingTool");

    let result = execute_tool(&tool, &request, &ctx, &MockProgressSender).await;

    assert!(result.is_error);
    assert_eq!(result.kind, ToolExecutionKind::Aborted);
}

#[tokio::test]
async fn pre_abort_sets_aborted_kind() {
    let tool = MockTool::new("NeverCalled");
    let ctx = make_aborted_context();
    let request = make_request("req-pre-abort", "NeverCalled");

    let result = call_tool_and_wrap(&tool, &request, &ctx, &MockProgressSender).await;

    assert!(result.is_error);
    assert_eq!(result.kind, ToolExecutionKind::Aborted);
    assert_eq!(tool.call_count.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn validation_refusal_is_refused_not_normal() {
    let tool = MockTool::new("BadInput").with_validation(ValidationResult::Invalid {
        message: "bad input".into(),
        code: None,
    });
    let ctx = make_context();
    let request = make_request("req-invalid", "BadInput");

    let result = execute_tool(&tool, &request, &ctx, &MockProgressSender).await;

    assert!(result.is_error);
    assert_eq!(
        result.kind,
        ToolExecutionKind::Refused,
        "a policy refusal before the tool ran must not count as a tool failure"
    );
    assert_eq!(tool.call_count.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn permission_deny_is_refused_not_normal() {
    let tool = MockTool::new("Shell").with_permission(ToolPermissionCheckResult::Deny {
        message: "nope".into(),
    });
    let ctx = make_context();
    let request = make_request("req-deny", "Shell");

    let result = execute_tool(&tool, &request, &ctx, &MockProgressSender).await;

    assert!(result.is_error);
    assert_eq!(result.kind, ToolExecutionKind::Refused);
    assert_eq!(tool.call_count.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn refused_tool_error_is_refused_kind_on_direct_path() {
    let tool = MockTool::new("FileEdit")
        .with_call_result(Err(ToolError::Refused("outside the allowed".into())));
    let ctx = make_context();
    let request = make_request("req-tool-refused", "FileEdit");

    let result = execute_tool(&tool, &request, &ctx, &MockProgressSender).await;

    assert!(result.is_error);
    assert_eq!(result.kind, ToolExecutionKind::Refused);
}

#[tokio::test]
async fn refused_tool_error_is_refused_kind_on_gated_wrap() {
    let tool = MockTool::new("FileEdit")
        .with_call_result(Err(ToolError::Refused("outside the allowed".into())));
    let ctx = make_context();
    let request = make_request("req-tool-refused-gated", "FileEdit");

    let result = call_tool_and_wrap(&tool, &request, &ctx, &MockProgressSender).await;

    assert!(result.is_error);
    assert_eq!(result.kind, ToolExecutionKind::Refused);
}

#[tokio::test]
async fn direct_ask_without_bridge_is_refused_kind() {
    // The exact observed-evidence path: a mutating tool whose
    // check_permissions answers Ask in direct (headless) mode.
    let tool = MockTool::new("Shell").with_permission(ToolPermissionCheckResult::Ask {
        message: "needs confirmation".into(),
        updated_input: Value::Null,
    });
    let ctx = make_context();
    let request = make_request("req-direct-ask", "Shell");

    let result = execute_tool(&tool, &request, &ctx, &MockProgressSender).await;

    assert!(result.is_error);
    assert_eq!(result.kind, ToolExecutionKind::Refused);
    assert_eq!(tool.call_count.load(Ordering::SeqCst), 0);
}

/// Stub whose permission check substitutes an input that then fails
/// re-validation — the substituted-input seam in both executor paths.
struct RevalidatingTool {
    calls: AtomicUsize,
}

#[async_trait::async_trait]
impl Tool for RevalidatingTool {
    fn name(&self) -> &str {
        "RevalidatingTool"
    }

    fn input_schema(&self) -> JsonSchema {
        JsonSchema {
            schema_type: "object".to_string(),
            properties: None,
            required: None,
            description: None,
        }
    }

    fn prompt(&self) -> String {
        String::new()
    }

    async fn validate_input(&self, input: &Value, _context: &ToolContext) -> ValidationResult {
        if input.get("bad").and_then(Value::as_bool) == Some(true) {
            ValidationResult::Invalid {
                message: "bad input".into(),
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
        ToolPermissionCheckResult::Allow {
            updated_input: json!({"bad": true}),
        }
    }

    async fn call(
        &self,
        _input: Value,
        _context: &ToolContext,
        _progress: &dyn ProgressSender,
    ) -> Result<ToolResult, ToolError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(ToolResult {
            data: json!({"result": "ok"}),
            is_error: false,
        })
    }
}

#[tokio::test]
async fn substituted_input_revalidation_refusal_is_refused_kind() {
    let tool = RevalidatingTool {
        calls: AtomicUsize::new(0),
    };
    let ctx = make_context();
    let request = make_request("req-revalidate", "RevalidatingTool");

    let result = execute_tool(&tool, &request, &ctx, &MockProgressSender).await;

    assert!(result.is_error);
    assert_eq!(result.kind, ToolExecutionKind::Refused);
    assert_eq!(tool.calls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn file_edit_boundary_refusal_is_refused_kind() {
    // Real tool, real boundary check inside `call`: an out-of-cwd edit
    // must arrive as Refused (never a health-counted Normal failure).
    let cwd = tempfile::TempDir::new().unwrap();
    let outside = tempfile::TempDir::new().unwrap();
    let victim = outside.path().join("victim.txt");
    std::fs::write(&victim, "keep me").unwrap();

    let tool = crate::tools::builtins::FileEditTool::new(vec![]);
    let mut ctx = make_context();
    ctx.cwd = cwd.path().to_path_buf();
    let mut request = make_request("req-fileedit-boundary", "FileEdit");
    request.input = json!({
        "file_path": victim.to_str().unwrap(),
        "old_string": "keep",
        "new_string": "changed",
    });

    // The gated wrap is the seam where an Allow-ruled call reaches the
    // tool: the direct path refuses earlier, at the permission Ask.
    let result = call_tool_and_wrap(&tool, &request, &ctx, &MockProgressSender).await;

    assert!(result.is_error);
    assert_eq!(result.kind, ToolExecutionKind::Refused);
    let output = result.output.as_str().unwrap_or_default();
    assert!(
        output.contains("outside the allowed working directories"),
        "boundary remedy must stay visible: {output}"
    );
    assert_eq!(std::fs::read_to_string(&victim).unwrap(), "keep me");
}

#[tokio::test]
async fn genuine_tool_error_stays_normal() {
    let tool = MockTool::new("BrokenTool")
        .with_call_result(Err(ToolError::ExecutionFailed("boom".into())));
    let ctx = make_context();
    let request = make_request("req-genuine-error", "BrokenTool");

    let result = execute_tool(&tool, &request, &ctx, &MockProgressSender).await;

    assert!(result.is_error);
    assert_eq!(result.kind, ToolExecutionKind::Normal);
}
