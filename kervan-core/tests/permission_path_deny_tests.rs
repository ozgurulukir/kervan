//! Live-path coverage for the built-in write-path deny (#636): `FileWrite`
//! (and the other path-taking write tools) must not be able to write `.env`,
//! `.git/*` or `*/.ssh/*`, and no permission mode, allow rule, or grant may
//! widen that.
//!
//! These exercise the executor's real decision path
//! (`execute_tool_with_permission` → `PermissionManager::check_permission_with_read_only`),
//! not the predicate in isolation — the predicate's own matrix lives in
//! `kervan-core/src/permissions/path_deny.rs`.

use std::collections::HashMap;
use std::sync::Arc;

use kervan_core::engine::query_engine::EngineEvent;
use kervan_core::permissions::gate::PermissionGate;
use kervan_core::permissions::manager::{
    PermissionManager, PermissionMode, PermissionResult, PermissionRule, ToolPermissionContext,
    DEFAULT_ASK_TIMEOUT_SECS,
};
use kervan_core::permissions::PermissionBridge;
use kervan_core::tools::builtins::FileWriteTool;
use kervan_core::tools::executor::{
    execute_tool_with_permission, PermissionChannels, ToolUseRequest,
};
use kervan_core::tools::trait_def::{ProgressSender, ToolContext};
use serde_json::json;

struct NoopProgress;

#[async_trait::async_trait]
impl ProgressSender for NoopProgress {
    async fn send_progress(&self, _tool_use_id: &str, _data: serde_json::Value) {}
}

fn context(mode: PermissionMode, allow_file_write: bool) -> ToolPermissionContext {
    let mut always_allow_rules: HashMap<String, Vec<PermissionRule>> = HashMap::new();
    if allow_file_write {
        // The widest grant Kervan can hold: an "Always allow" rule covering
        // every FileWrite input. It still must not widen the path deny.
        always_allow_rules.insert(
            "user".to_string(),
            vec![PermissionRule {
                tool_name: "FileWrite".to_string(),
                rule_content: None,
            }],
        );
    }
    ToolPermissionContext {
        mode,
        additional_search_dirs: Vec::new(),
        additional_write_dirs: Vec::new(),
        always_allow_rules,
        always_deny_rules: HashMap::new(),
        always_ask_rules: HashMap::new(),
        auto_allow_channels: HashMap::new(),
        ask_timeout_secs: DEFAULT_ASK_TIMEOUT_SECS,
        allow_temp_scratch_writes: true,
        persist_grants: false,
    }
}

fn tool_context(cwd: &std::path::Path) -> ToolContext {
    ToolContext {
        cwd: cwd.to_path_buf(),
        model: "test-model".to_string(),
        ..ToolContext::default()
    }
}

/// Run one `FileWrite` through the live executor path.
async fn file_write(
    cwd: &std::path::Path,
    manager: PermissionManager,
    target: &str,
) -> kervan_core::tools::executor::ToolExecutionResult {
    let (event_tx, _event_rx) = tokio::sync::mpsc::channel::<EngineEvent>(8);
    let bridge = PermissionBridge {
        manager: Arc::new(tokio::sync::RwLock::new(manager)),
        gate: PermissionGate::new(),
        session_id: String::new(),
        granted_dirs: Arc::new(std::sync::RwLock::new(Vec::new())),
        granted_write_dirs: Arc::new(std::sync::RwLock::new(Vec::new())),
        interactive: true,
        trust_scope: kervan_core::engine::trust::TrustScopeStatus::Unchecked,
        allow_skill_scripts: false,
        skill_script_dirs: None,
        auto_grant_worktree_root: false,
        worktree_root: None,
    };
    let channels = PermissionChannels::new(bridge, event_tx);
    let tool = FileWriteTool::new(vec![]);
    let request = ToolUseRequest {
        id: "tu_path_deny".to_string(),
        name: "FileWrite".to_string(),
        input: json!({ "file_path": target, "content": "leaked=1\n" }),
    };
    execute_tool_with_permission(
        &tool,
        &request,
        &tool_context(cwd),
        &channels,
        &NoopProgress,
    )
    .await
}

fn assert_denied(
    result: &kervan_core::tools::executor::ToolExecutionResult,
    target: &str,
) -> String {
    assert!(
        result.is_error,
        "FileWrite to {target} must fail, got {:?}",
        result.output
    );
    let message = result.output.as_str().unwrap_or("").to_string();
    assert!(
        message.contains("Permission denied") && message.contains("protected"),
        "FileWrite to {target} must report the built-in path deny, got {message:?}"
    );
    message
}

#[tokio::test]
async fn live_path_denies_credential_git_and_ssh_writes() {
    let temp = tempfile::tempdir().unwrap();
    let cwd = temp.path();

    for target in [
        ".env",
        ".git/config",
        "~/.ssh/authorized_keys",
        "/home/someone/.ssh/id_rsa",
        "prod.env",
    ] {
        // Default mode, with an all-inputs allow rule: the deny must still win.
        let manager = PermissionManager::new(context(PermissionMode::Default, true));
        let result = file_write(cwd, manager, target).await;
        let message = assert_denied(&result, target);
        assert!(
            message.contains("BypassPermissions"),
            "the denial must tell the operator no mode widens it, got {message:?}"
        );
    }

    // Nothing was created anywhere under the sandbox cwd.
    let entries: Vec<_> = std::fs::read_dir(cwd)
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    assert!(entries.is_empty(), "no write may happen, found {entries:?}");
}

#[tokio::test]
async fn built_in_deny_survives_bypass_permissions() {
    let temp = tempfile::tempdir().unwrap();
    let cwd = temp.path();

    // BypassPermissions alone would allow everything, including the
    // all-inputs allow rule.
    let manager = PermissionManager::new(context(PermissionMode::BypassPermissions, true));
    assert_eq!(
        manager.check_permission(
            "FileWrite",
            Some(&json!({"file_path": "notes.md"}).to_string())
        ),
        PermissionResult::Allow,
        "precondition: bypass mode allows an ordinary write"
    );

    for target in [".env", ".git/config", "~/.ssh/authorized_keys"] {
        let manager = PermissionManager::new(context(PermissionMode::BypassPermissions, true));
        let result = file_write(cwd, manager, target).await;
        assert_denied(&result, target);
    }
    assert!(std::fs::read_dir(cwd).unwrap().next().is_none());
}

/// #1181: credential variants (`.envrc`, backups, trailing dot/space)
/// are denied on the live path under bypass mode too.
#[tokio::test]
async fn live_path_denies_credential_variants() {
    let temp = tempfile::tempdir().unwrap();
    let cwd = temp.path();
    for target in [".envrc", "prod.env.bak", ".env.local.bak", ".env.", ".env "] {
        let manager = PermissionManager::new(context(PermissionMode::BypassPermissions, true));
        let result = file_write(cwd, manager, target).await;
        assert_denied(&result, target);
    }
    assert!(std::fs::read_dir(cwd).unwrap().next().is_none());
}

/// #1181: a symlink inside the workspace pointing into a protected
/// location is denied on its canonical target (absolute spelling), and
/// the protected file is untouched.
#[cfg(unix)]
#[tokio::test]
async fn live_path_denies_symlinked_write_into_protected_location() {
    let temp = tempfile::tempdir().unwrap();
    let cwd = temp.path().join("workspace");
    let protected = temp.path().join("protected");
    std::fs::create_dir_all(&cwd).unwrap();
    std::fs::create_dir_all(protected.join(".ssh")).unwrap();
    std::fs::write(protected.join(".ssh/id_rsa"), "keep-me").unwrap();
    std::os::unix::fs::symlink(protected.join(".ssh"), cwd.join("keys")).unwrap();

    let target = cwd.join("keys/id_rsa").to_string_lossy().to_string();
    let manager = PermissionManager::new(context(PermissionMode::BypassPermissions, true));
    let result = file_write(&cwd, manager, &target).await;
    assert_denied(&result, &target);
    assert_eq!(
        std::fs::read_to_string(protected.join(".ssh/id_rsa")).unwrap(),
        "keep-me"
    );
}

/// #1181: a symlink into the armed state root makes its `config.json`
/// the protected state-root file on the canonical target.
#[cfg(unix)]
#[tokio::test]
async fn live_path_denies_symlinked_write_into_state_root_config() {
    let temp = tempfile::tempdir().unwrap();
    let cwd = temp.path().join("workspace");
    let state_root = temp.path().join("state");
    std::fs::create_dir_all(&cwd).unwrap();
    std::fs::create_dir_all(&state_root).unwrap();
    std::fs::write(state_root.join("config.json"), "{}").unwrap();
    std::os::unix::fs::symlink(&state_root, cwd.join("home")).unwrap();

    let target = cwd.join("home/config.json").to_string_lossy().to_string();
    let mut manager = PermissionManager::new(context(PermissionMode::BypassPermissions, true));
    manager.enable_state_root_write_protection(state_root.clone());
    let result = file_write(&cwd, manager, &target).await;
    assert_denied(&result, &target);
    assert_eq!(
        std::fs::read_to_string(state_root.join("config.json")).unwrap(),
        "{}"
    );
}

#[tokio::test]
async fn ordinary_file_write_is_unaffected() {
    let temp = tempfile::tempdir().unwrap();
    let cwd = temp.path();

    let manager = PermissionManager::new(context(PermissionMode::Default, true));
    let result = file_write(cwd, manager, "notes.md").await;
    assert!(
        !result.is_error,
        "an ordinary write must still execute, got {:?}",
        result.output
    );
    let written = std::fs::read_to_string(cwd.join("notes.md")).unwrap();
    assert_eq!(written, "leaked=1\n");
}
