//! Execution-kind attribution tests for #893. Sibling file so the inline
//! `executor.rs` test module stays at/below its file-length ratchet.

use super::tests::{make_context, make_request, MockProgressSender, MockTool};
use super::{call_tool_and_wrap, execute_tool};
use crate::tools::execution_result::ToolExecutionKind;
use crate::tools::trait_def::{
    ToolContext, ToolError, ToolPermissionCheckResult, ValidationResult,
};
use std::path::PathBuf;
use std::sync::atomic::Ordering;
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
async fn genuine_tool_error_stays_normal() {
    let tool = MockTool::new("BrokenTool")
        .with_call_result(Err(ToolError::ExecutionFailed("boom".into())));
    let ctx = make_context();
    let request = make_request("req-genuine-error", "BrokenTool");

    let result = execute_tool(&tool, &request, &ctx, &MockProgressSender).await;

    assert!(result.is_error);
    assert_eq!(result.kind, ToolExecutionKind::Normal);
}
