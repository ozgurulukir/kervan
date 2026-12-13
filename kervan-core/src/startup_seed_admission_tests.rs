//! End-to-end seed-to-admission coverage for the temp scratch grant
//! (#1100): extracted from `startup.rs` so the production file-length
//! cap is untouched. Production code is unchanged by the move.

use super::*;

use super::seed_granted_dirs_in;
use kervan_core::engine::query_engine::EngineEvent;
use kervan_core::permissions;
use kervan_core::permissions::manager::{PermissionManager, PermissionMode, ToolPermissionContext};
use kervan_core::permissions::PermissionBridge;
use kervan_core::tools::executor::{
    execute_tool_with_permission, PermissionChannels, ToolUseRequest,
};
use kervan_core::tools::trait_def::{
    BoundaryAccess, JsonSchema, ProgressSender, Tool, ToolContext, ToolError,
    ToolPermissionCheckResult, ToolResult, ValidationResult,
};
use serde_json::{json, Value};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

/// Minimal write tool mirroring the boundary contract of a real
/// path-taking write builtin (#963): `boundary_target` runs the
/// shared `out_of_cwd_target` helper over `file_path`.
struct ProbeTool {
    calls: AtomicUsize,
}

#[async_trait::async_trait]
impl Tool for ProbeTool {
    fn name(&self) -> &str {
        "FileWrite"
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
        String::new()
    }
    fn is_read_only(&self, _input: &Value) -> bool {
        false
    }
    fn boundary_target(
        &self,
        input: &Value,
        cwd: &std::path::Path,
    ) -> Option<(BoundaryAccess, PathBuf)> {
        let path = input.get("file_path")?.as_str()?;
        kervan_core::tools::builtins::path_utils::out_of_cwd_target(
            path,
            cwd,
            BoundaryAccess::Write,
        )
        .map(|t| (BoundaryAccess::Write, t))
    }
    async fn validate_input(&self, _input: &Value, _context: &ToolContext) -> ValidationResult {
        ValidationResult::Ok
    }
    async fn check_permissions(
        &self,
        _input: &Value,
        _context: &ToolContext,
    ) -> ToolPermissionCheckResult {
        ToolPermissionCheckResult::Allow {
            updated_input: Value::Null,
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

struct NoopProgress;

#[async_trait::async_trait]
impl ProgressSender for NoopProgress {
    async fn send_progress(&self, _tool_use_id: &str, _data: Value) {}
}

fn headless_manager(allow_temp_scratch_writes: bool) -> PermissionManager {
    PermissionManager::new(ToolPermissionContext {
        mode: PermissionMode::Default,
        additional_search_dirs: Vec::new(),
        additional_write_dirs: Vec::new(),
        always_allow_rules: std::collections::HashMap::new(),
        always_deny_rules: std::collections::HashMap::new(),
        always_ask_rules: std::collections::HashMap::new(),
        auto_allow_channels: std::collections::HashMap::new(),
        ask_timeout_secs: 5,
        allow_temp_scratch_writes,
        persist_grants: false,
    })
}

/// #1100: the composition neither half-test could prove alone —
/// `seed_granted_dirs_in` (bin seam) seeds the bridge's
/// `GrantedWriteDirs`, then a headless write under the injected temp
/// root executes through the public executor entry without a prompt.
/// With the knob off the same write fails closed.
#[tokio::test]
async fn seeded_temp_grant_admits_headless_write_end_to_end() {
    let cwd = tempfile::tempdir().expect("cwd tempdir");
    let scratch = tempfile::tempdir().expect("scratch tempdir");
    let scratch_root = scratch.path().to_path_buf();
    let probe = scratch_root.join("probe.txt");

    let search: permissions::GrantedSearchDirs = Arc::new(std::sync::RwLock::new(Vec::new()));
    let write: permissions::GrantedWriteDirs = Arc::new(std::sync::RwLock::new(Vec::new()));
    seed_granted_dirs_in(None, &scratch_root, true, &search, &write, &[], &[]);
    assert_eq!(
        write.read().unwrap_or_else(|e| e.into_inner()).as_slice(),
        std::slice::from_ref(&scratch_root),
        "knob on: exactly the temp root is seeded for writes"
    );
    assert!(
        search.read().unwrap_or_else(|e| e.into_inner()).is_empty(),
        "the temp seed is write-only"
    );

    let bridge = PermissionBridge::headless(
        Arc::new(tokio::sync::RwLock::new(headless_manager(true))),
        search,
        write,
    );
    let (event_tx, _event_rx) = tokio::sync::mpsc::channel::<EngineEvent>(16);
    let channels = PermissionChannels::new(bridge, event_tx);
    let (_tx, rx) = tokio::sync::watch::channel(false);
    let ctx = ToolContext {
        cwd: cwd.path().to_path_buf(),
        ..ToolContext::default()
    };
    std::mem::forget(_tx);
    let tool = ProbeTool {
        calls: AtomicUsize::new(0),
    };
    let request = ToolUseRequest {
        id: "seed-admission-1".to_string(),
        name: "FileWrite".to_string(),
        input: json!({
            "file_path": probe.to_string_lossy(),
            "content": "x",
        }),
    };
    let result =
        execute_tool_with_permission(&tool, &request, &ctx, &channels, &NoopProgress).await;
    assert!(
        !result.is_error,
        "seeded temp grant must admit the headless write: {:?}",
        result.output
    );
    assert_eq!(tool.calls.load(Ordering::SeqCst), 1);
    drop(rx);
}

/// The knob-off half of the composition: nothing seeded, so the same
/// headless write fails closed immediately (no prompt, no call).
#[tokio::test]
async fn knob_off_seed_denies_headless_write_fail_closed() {
    let cwd = tempfile::tempdir().expect("cwd tempdir");
    let scratch = tempfile::tempdir().expect("scratch tempdir");
    let scratch_root = scratch.path().to_path_buf();
    let probe = scratch_root.join("probe.txt");

    let search: permissions::GrantedSearchDirs = Arc::new(std::sync::RwLock::new(Vec::new()));
    let write: permissions::GrantedWriteDirs = Arc::new(std::sync::RwLock::new(Vec::new()));
    seed_granted_dirs_in(None, &scratch_root, false, &search, &write, &[], &[]);
    assert!(write.read().unwrap_or_else(|e| e.into_inner()).is_empty());

    // Manager flag deliberately off here so the denial is proven
    // seed-driven (knob off => no seed => deny), not flag-driven.
    let bridge = PermissionBridge::headless(
        Arc::new(tokio::sync::RwLock::new(headless_manager(false))),
        search,
        write,
    );
    let (event_tx, _event_rx) = tokio::sync::mpsc::channel::<EngineEvent>(16);
    let channels = PermissionChannels::new(bridge, event_tx);
    let ctx = ToolContext {
        cwd: cwd.path().to_path_buf(),
        ..ToolContext::default()
    };
    let tool = ProbeTool {
        calls: AtomicUsize::new(0),
    };
    let request = ToolUseRequest {
        id: "seed-admission-2".to_string(),
        name: "FileWrite".to_string(),
        input: json!({
            "file_path": probe.to_string_lossy(),
            "content": "x",
        }),
    };
    let result =
        execute_tool_with_permission(&tool, &request, &ctx, &channels, &NoopProgress).await;
    assert!(result.is_error, "unseeded scratch must fail closed");
    assert_eq!(
        tool.calls.load(Ordering::SeqCst),
        0,
        "the tool must never run"
    );
}
