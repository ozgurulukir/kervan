//! Integration test for Home Base workspace isolation and write permission scoping.
//!
//! Verifies:
//! 1. Home Base default workspace is created under `~/.kervan/workspace/` with `.gitignore`.
//! 2. Mutating writes targeting paths outside the home workspace are denied when permissions
//!    are restricted to the home workspace boundaries.

use std::sync::Arc;
use tokio::sync::mpsc;

use kervan_core::permissions::gate::PermissionGate;
use kervan_core::permissions::manager::PermissionManager;
use kervan_core::permissions::PermissionBridge;
use kervan_core::tools::builtins::FileWriteTool;
use kervan_core::tools::executor::{
    execute_tool_with_permission, PermissionChannels, ToolUseRequest,
};
use kervan_core::tools::trait_def::{ProgressSender, ToolContext};

struct NoopProgress;

#[async_trait::async_trait]
impl ProgressSender for NoopProgress {
    async fn send_progress(&self, _tool_use_id: &str, _data: serde_json::Value) {}
}

#[tokio::test]
async fn test_home_workspace_write_boundary_enforcement() {
    let temp_root = tempfile::tempdir().unwrap();
    let kervan_dir = temp_root.path().join(".kervan");
    let home_workspace =
        kervan_core::engine::session_persistence::default_home_workspace_dir_in(&kervan_dir);

    // Verify workspace directory and .gitignore creation
    assert!(home_workspace.exists());
    assert!(home_workspace.is_dir());
    assert!(home_workspace.join(".gitignore").exists());

    let outside_dir = temp_root.path().join("user_home_outside");
    std::fs::create_dir_all(&outside_dir).unwrap();
    let outside_file = outside_dir.join("polluted_file.txt");

    // Scoped write boundaries: only home workspace and .kervan
    let granted_write_dirs = Arc::new(std::sync::RwLock::new(vec![
        home_workspace.clone(),
        kervan_dir.clone(),
    ]));

    let (event_tx, mut event_rx) = mpsc::channel(100);
    let gate = PermissionGate::new();

    let tool = FileWriteTool::new(vec![]).with_granted_dirs(Arc::clone(&granted_write_dirs));

    let bridge = PermissionBridge {
        manager: Arc::new(tokio::sync::RwLock::new(PermissionManager::default())),
        gate: gate.clone(),
        session_id: String::new(),
        granted_dirs: Arc::new(std::sync::RwLock::new(Vec::new())),
        granted_write_dirs,
        interactive: true,
        trust_scope: kervan_core::engine::trust::TrustScopeStatus::Unchecked,
        allow_skill_scripts: false,
        skill_script_dirs: None,
        auto_grant_worktree_root: false,
        worktree_root: None,
    };
    let channels = PermissionChannels::new(bridge, event_tx);

    let (_tx, rx) = tokio::sync::watch::channel(false);
    let context = ToolContext {
        cwd: home_workspace.clone(),
        model: "test-model".to_string(),
        abort_signal: Arc::new(rx),
        file_cache: None,
        tool_result_store: None,
        context_window: 200_000,
        auto_compact_threshold_ratio: 0.7,
        locality: Default::default(),
        caller_node_urn: None,
    };

    let request = ToolUseRequest {
        id: "call_outside_write_1".to_string(),
        name: "FileWriteTool".to_string(),
        input: serde_json::json!({
            "file_path": outside_file.to_string_lossy().to_string(),
            "content": "malicious or accidental content"
        }),
    };

    // Spawn respondent that denies any permission prompt
    let gate_responder = gate.clone();
    tokio::spawn(async move {
        while let Some(event) = event_rx.recv().await {
            if let kervan_core::engine::query_engine::EngineEvent::PermissionRequest {
                tool_use_id,
                ..
            } = event
            {
                gate_responder.respond(
                    "",
                    &tool_use_id,
                    kervan_core::permissions::gate::PermissionDecision::Deny,
                );
            }
        }
    });

    let progress = NoopProgress;
    let result =
        execute_tool_with_permission(&tool, &request, &context, &channels, &progress).await;

    // Out-of-boundary write was intercepted and denied
    assert!(result.is_error);
    let output_str = result.output.as_str().unwrap_or("");
    assert!(
        output_str.contains("Permission denied") || output_str.contains("denied"),
        "Expected permission denial output, got: {}",
        output_str
    );
    assert!(
        !outside_file.exists(),
        "File outside home workspace should not have been created"
    );
}
