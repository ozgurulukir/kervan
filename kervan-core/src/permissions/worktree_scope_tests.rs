//! Regression tests for #1332: worktree-scoped runtime permission grants.
//!
//! A headless team sub-agent whose cwd is its own worktree gets a per-agent
//! `PermissionBridge` scoped to that worktree root (`for_worktree_root`).
//! These tests pin: the fresh-cell isolation (daemon-wide lists untouched),
//! fail-closed root resolution, the in-worktree write allowance, the
//! outside-the-worktree / `path_deny` / state-root / explicit-ask denials,
//! the non-path mutating tool staying closed, and the `read_only` no-op.

use super::*;
use crate::engine::query_engine::NoopProgressSender;
use crate::permissions::manager::{
    PermissionManager, PermissionMode, PermissionRule, ToolPermissionContext,
};
use crate::tools::builtins::{FileEditTool, FileWriteTool};
use crate::tools::executor::{execute_tool_with_permission, PermissionChannels, ToolUseRequest};
use crate::tools::trait_def::{
    JsonSchema, ProgressSender, Tool, ToolContext, ToolError, ToolResult,
};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

fn manager_with_ask_rules(tools: &[&str]) -> PermissionManager {
    let mut always_ask_rules = std::collections::HashMap::new();
    if !tools.is_empty() {
        always_ask_rules.insert(
            "user".to_string(),
            tools
                .iter()
                .map(|tool_name| PermissionRule {
                    tool_name: tool_name.to_string(),
                    rule_content: None,
                })
                .collect(),
        );
    }
    PermissionManager::new(ToolPermissionContext {
        mode: PermissionMode::Default,
        persist_grants: false,
        ask_timeout_secs: 1,
        always_ask_rules,
        ..ToolPermissionContext::default()
    })
}

/// Headless bridge (the `teams.tool_permissions = inherit` shape) over fresh
/// grant cells seeded with the given dirs.
fn headless_bridge(
    manager: PermissionManager,
    read: Vec<PathBuf>,
    write: Vec<PathBuf>,
) -> PermissionBridge {
    PermissionBridge::headless(
        Arc::new(tokio::sync::RwLock::new(manager)),
        Arc::new(std::sync::RwLock::new(read)),
        Arc::new(std::sync::RwLock::new(write)),
    )
}

fn channels(bridge: PermissionBridge) -> PermissionChannels {
    let (event_tx, _event_rx) = tokio::sync::mpsc::channel(16);
    PermissionChannels::new(bridge, event_tx)
}

fn tool_context(cwd: &Path) -> ToolContext {
    // Leak the sender: dropping it would resolve the abort future immediately.
    let (tx, rx) = tokio::sync::watch::channel(false);
    std::mem::forget(tx);
    ToolContext {
        cwd: cwd.to_path_buf(),
        model: "test-model".to_string(),
        abort_signal: Arc::new(rx),
        file_cache: None,
        tool_result_store: None,
        context_window: 200_000,
        auto_compact_threshold_ratio: 0.8,
        locality: crate::tools::trait_def::ExecutionLocality::Local,
        caller_node_urn: None,
    }
}

fn request(id: &str, name: &str, input: Value) -> ToolUseRequest {
    ToolUseRequest {
        id: id.to_string(),
        name: name.to_string(),
        input,
    }
}

/// A mutating tool with NO declared boundary path — the shape that must stay
/// closed inside a worktree scope (e.g. a shell/todo/network tool).
struct MutatingNonPathTool {
    tool_name: String,
    calls: AtomicUsize,
}

impl MutatingNonPathTool {
    fn new(name: &str) -> Self {
        Self {
            tool_name: name.to_string(),
            calls: AtomicUsize::new(0),
        }
    }
}

#[async_trait::async_trait]
impl Tool for MutatingNonPathTool {
    fn name(&self) -> &str {
        &self.tool_name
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
        String::new()
    }

    async fn call(
        &self,
        _input: Value,
        _context: &ToolContext,
        _progress: &dyn ProgressSender,
    ) -> Result<ToolResult, ToolError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(ToolResult {
            data: json!({"ran": true}),
            is_error: false,
        })
    }
}

// ── for_worktree_root: fresh cells, canonical root, isolation ────────────

#[test]
fn for_worktree_root_appends_canonical_root_to_fresh_cells() {
    let tmp = tempfile::tempdir().unwrap();
    let wt = tmp.path().join("worktree");
    std::fs::create_dir_all(&wt).unwrap();
    let inherited_read = tmp.path().join("state-root");
    let inherited_write = tmp.path().join("temp-root");

    let base = headless_bridge(
        manager_with_ask_rules(&[]),
        vec![inherited_read.clone()],
        vec![inherited_write.clone()],
    );
    let mut base = base;
    base.session_id = "team-1:builder".to_string();
    base.trust_scope =
        crate::engine::trust::TrustScopeStatus::Trusted(crate::engine::trust::TrustScope::ReadOnly);
    base.allow_skill_scripts = true;
    base.auto_grant_worktree_root = true;

    let scoped = base.for_worktree_root(&wt).unwrap();
    let canonical = crate::platform::canonical::canonicalize(&wt).unwrap();

    // Fresh cells: never the daemon-wide Arcs, and the base lists are untouched.
    assert!(!Arc::ptr_eq(&base.granted_dirs, &scoped.granted_dirs));
    assert!(!Arc::ptr_eq(
        &base.granted_write_dirs,
        &scoped.granted_write_dirs
    ));
    let base_read = base.granted_dirs.read().unwrap().clone();
    let base_write = base.granted_write_dirs.read().unwrap().clone();
    assert_eq!(base_read, vec![inherited_read.clone()]);
    assert_eq!(base_write, vec![inherited_write.clone()]);

    // Both buckets inherit the copied grants and gain the canonical root.
    let scoped_read = scoped.granted_dirs.read().unwrap().clone();
    let scoped_write = scoped.granted_write_dirs.read().unwrap().clone();
    assert_eq!(scoped_read, vec![inherited_read, canonical.clone()]);
    assert_eq!(scoped_write, vec![inherited_write, canonical.clone()]);
    assert_eq!(scoped.worktree_root.as_deref(), Some(canonical.as_path()));

    // Shared manager, carried-over settings, still headless.
    assert!(Arc::ptr_eq(&base.manager, &scoped.manager));
    assert_eq!(scoped.session_id, "team-1:builder");
    assert_eq!(scoped.trust_scope, base.trust_scope);
    assert!(scoped.allow_skill_scripts);
    assert!(scoped.auto_grant_worktree_root);
    assert!(!scoped.interactive);
}

#[test]
fn for_worktree_root_is_per_agent_and_does_not_leak_to_siblings() {
    let tmp = tempfile::tempdir().unwrap();
    let wt_a = tmp.path().join("agent-a");
    let wt_b = tmp.path().join("agent-b");
    std::fs::create_dir_all(&wt_a).unwrap();
    std::fs::create_dir_all(&wt_b).unwrap();

    let base = headless_bridge(manager_with_ask_rules(&[]), vec![], vec![]);
    let scoped_a = base.for_worktree_root(&wt_a).unwrap();
    let scoped_b = base.for_worktree_root(&wt_b).unwrap();

    // Sibling A does not see B's root, and neither leaks into the base.
    let a_write = scoped_a.granted_write_dirs.read().unwrap().clone();
    let b_write = scoped_b.granted_write_dirs.read().unwrap().clone();
    assert!(a_write.contains(&crate::platform::canonical::canonicalize(&wt_a).unwrap()));
    assert!(!a_write.contains(&crate::platform::canonical::canonicalize(&wt_b).unwrap()));
    assert!(b_write.contains(&crate::platform::canonical::canonicalize(&wt_b).unwrap()));
    assert!(base.granted_write_dirs.read().unwrap().is_empty());
}

#[test]
fn for_worktree_root_fails_closed_on_unusable_roots() {
    let tmp = tempfile::tempdir().unwrap();
    let base = headless_bridge(manager_with_ask_rules(&[]), vec![], vec![]);

    let missing = tmp.path().join("does-not-exist");
    assert!(base.for_worktree_root(&missing).is_err(), "missing root");

    let file = tmp.path().join("file.txt");
    std::fs::write(&file, "x").unwrap();
    assert!(base.for_worktree_root(&file).is_err(), "file root");

    assert!(base.for_worktree_root(Path::new("")).is_err(), "empty root");
}

#[cfg(unix)]
#[test]
fn for_worktree_root_resolves_a_symlinked_root_to_its_canonical_path() {
    let tmp = tempfile::tempdir().unwrap();
    let real = tmp.path().join("real-wt");
    std::fs::create_dir_all(&real).unwrap();
    let link = tmp.path().join("link-wt");
    std::os::unix::fs::symlink(&real, &link).unwrap();

    let base = headless_bridge(manager_with_ask_rules(&[]), vec![], vec![]);
    let scoped = base.for_worktree_root(&link).unwrap();
    let canonical = crate::platform::canonical::canonicalize(&real).unwrap();

    assert_eq!(scoped.worktree_root.as_deref(), Some(canonical.as_path()));
    assert_eq!(
        scoped.granted_write_dirs.read().unwrap().as_slice(),
        &[canonical],
        "the grant carries the canonical spelling, never the link"
    );
}

// ── the wire: in-worktree edits run headless ONLY with the scoped bridge ─

#[tokio::test]
async fn file_edit_inside_worktree_runs_only_with_the_worktree_scope() {
    let tmp = tempfile::tempdir().unwrap();
    let wt = tmp.path().join("worktree");
    std::fs::create_dir_all(&wt).unwrap();
    let target = wt.join("lib.rs");
    std::fs::write(&target, "let answer = 1;\n").unwrap();
    let tool = FileEditTool::new(vec![]);
    let ctx = tool_context(&wt);
    let input = json!({
        "file_path": target.to_string_lossy(),
        "old_string": "let answer = 1;",
        "new_string": "let answer = 42;",
    });

    // MUTATION HALF (#1332): without `for_worktree_root` the same call inside
    // the agent's own cwd fails closed on the headless bridge.
    let unscoped = channels(headless_bridge(manager_with_ask_rules(&[]), vec![], vec![]));
    let denied = execute_tool_with_permission(
        &tool,
        &request("req-1332-a", "FileEdit", input.clone()),
        &ctx,
        &unscoped,
        &NoopProgressSender,
    )
    .await;
    assert!(
        denied.is_error,
        "unscoped headless FileEdit must fail closed"
    );
    let msg = denied.output.as_str().unwrap_or_default();
    assert!(msg.contains("non-interactive"), "message: {msg}");
    assert_eq!(
        std::fs::read_to_string(&target).unwrap(),
        "let answer = 1;\n",
        "the denied edit must not touch the file"
    );

    // With the scoped bridge the same call runs with no prompt.
    let manager = manager_with_ask_rules(&[]);
    let base = headless_bridge(manager, vec![], vec![]);
    let scoped = base.for_worktree_root(&wt).unwrap();
    let channels = channels(scoped);
    let allowed = execute_tool_with_permission(
        &tool,
        &request("req-1332-b", "FileEdit", input),
        &ctx,
        &channels,
        &NoopProgressSender,
    )
    .await;
    assert!(!allowed.is_error, "output: {:?}", allowed.output);
    assert_eq!(
        std::fs::read_to_string(&target).unwrap(),
        "let answer = 42;\n"
    );

    // Runtime-only: no grant was recorded into the shared permission context.
    let ctx_after = channels.bridge.manager.read().await.get_context();
    assert!(ctx_after.additional_write_dirs.is_empty());
    assert!(ctx_after.additional_search_dirs.is_empty());
}

// ── denials that must survive the worktree scope ─────────────────────────

#[tokio::test]
async fn write_outside_the_worktree_stays_denied_and_names_the_scope() {
    let tmp = tempfile::tempdir().unwrap();
    let wt = tmp.path().join("worktree");
    let main_checkout = tmp.path().join("main");
    std::fs::create_dir_all(&wt).unwrap();
    std::fs::create_dir_all(&main_checkout).unwrap();
    let outside = main_checkout.join("lib.rs");

    let tool = FileWriteTool::new(vec![]);
    let ctx = tool_context(&wt);
    let base = headless_bridge(manager_with_ask_rules(&[]), vec![], vec![]);
    let channels = channels(base.for_worktree_root(&wt).unwrap());

    let result = execute_tool_with_permission(
        &tool,
        &request(
            "req-1332-c",
            "FileWrite",
            json!({"file_path": outside.to_string_lossy(), "content": "pwned"}),
        ),
        &ctx,
        &channels,
        &NoopProgressSender,
    )
    .await;
    assert!(result.is_error, "outside write must be denied");
    assert!(!outside.exists(), "the outside file must not be created");
    let msg = result.output.as_str().unwrap_or_default();
    assert!(msg.contains("non-interactive"), "message: {msg}");
    let canonical = crate::platform::canonical::canonicalize(&wt).unwrap();
    assert!(
        msg.contains(&canonical.display().to_string()),
        "the denial must name the worktree root: {msg}"
    );
    assert!(
        msg.contains("default write boundary"),
        "the scope note must not claim an exhaustive grant: {msg}"
    );
}

#[tokio::test]
async fn path_deny_and_state_root_floors_hold_inside_the_worktree() {
    let tmp = tempfile::tempdir().unwrap();
    let wt = tmp.path().join("worktree");
    let state_root = tmp.path().join("state");
    std::fs::create_dir_all(&wt).unwrap();
    std::fs::create_dir_all(&state_root).unwrap();
    let state_agents = state_root.join("AGENTS.md");
    std::fs::write(&state_agents, "old").unwrap();

    let mut manager = manager_with_ask_rules(&[]);
    manager.enable_state_root_write_protection(state_root.clone());
    let base = headless_bridge(manager, vec![], vec![]);
    let channels = channels(base.for_worktree_root(&wt).unwrap());
    let tool = FileWriteTool::new(vec![]);
    let ctx = tool_context(&wt);

    // `.env` inside the worktree is still denied by the step-0 floor.
    let dotenv = wt.join(".env");
    let denied = execute_tool_with_permission(
        &tool,
        &request(
            "req-1332-d",
            "FileWrite",
            json!({"file_path": dotenv.to_string_lossy(), "content": "SECRET=1"}),
        ),
        &ctx,
        &channels,
        &NoopProgressSender,
    )
    .await;
    assert!(denied.is_error, "`.env` write must stay denied");
    assert!(!dotenv.exists());

    // The state-root instruction layer stays protected even though the grant
    // list carries the state root.
    let state_write = execute_tool_with_permission(
        &tool,
        &request(
            "req-1332-e",
            "FileWrite",
            json!({"file_path": state_agents.to_string_lossy(), "content": "overwritten"}),
        ),
        &ctx,
        &channels,
        &NoopProgressSender,
    )
    .await;
    assert!(
        state_write.is_error,
        "state-root AGENTS.md must stay denied"
    );
    assert_eq!(std::fs::read_to_string(&state_agents).unwrap(), "old");
}

#[tokio::test]
async fn explicit_ask_rule_still_denies_inside_the_worktree() {
    let tmp = tempfile::tempdir().unwrap();
    let wt = tmp.path().join("worktree");
    std::fs::create_dir_all(&wt).unwrap();
    let target = wt.join("lib.rs");
    std::fs::write(&target, "old").unwrap();

    let base = headless_bridge(manager_with_ask_rules(&["FileEdit"]), vec![], vec![]);
    let channels = channels(base.for_worktree_root(&wt).unwrap());
    let tool = FileEditTool::new(vec![]);
    let ctx = tool_context(&wt);

    let result = execute_tool_with_permission(
        &tool,
        &request(
            "req-1332-f",
            "FileEdit",
            json!({
                "file_path": target.to_string_lossy(),
                "old_string": "old",
                "new_string": "new",
            }),
        ),
        &ctx,
        &channels,
        &NoopProgressSender,
    )
    .await;
    assert!(
        result.is_error,
        "an explicit always_ask_rules entry must still fail closed headless"
    );
    assert_eq!(std::fs::read_to_string(&target).unwrap(), "old");
}

#[tokio::test]
async fn non_path_mutating_tools_stay_closed_inside_the_worktree() {
    let tmp = tempfile::tempdir().unwrap();
    let wt = tmp.path().join("worktree");
    std::fs::create_dir_all(&wt).unwrap();

    let base = headless_bridge(manager_with_ask_rules(&[]), vec![], vec![]);
    let channels = channels(base.for_worktree_root(&wt).unwrap());
    let ctx = tool_context(&wt);
    let tool = MutatingNonPathTool::new("SomeShellLikeTool");

    let result = execute_tool_with_permission(
        &tool,
        &request("req-1332-g", &tool.tool_name, json!({})),
        &ctx,
        &channels,
        &NoopProgressSender,
    )
    .await;
    assert!(
        result.is_error,
        "non-path mutating tools keep failing closed"
    );
    assert_eq!(tool.calls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn write_tool_lookalike_without_the_builtin_marker_stays_closed() {
    // BLOCKING-1 (#1332): the auto-proceed keys on the `Tool` instance
    // (`is_builtin_write_path_tool`), never on a tool-name table. A foreign
    // tool that calls itself "FileWrite" (MCP tool, remote proxy, alias
    // registration) must keep failing closed inside the worktree.
    let tmp = tempfile::tempdir().unwrap();
    let wt = tmp.path().join("worktree");
    std::fs::create_dir_all(&wt).unwrap();
    let target = wt.join("lib.rs");
    std::fs::write(&target, "let answer = 1;\n").unwrap();

    let base = headless_bridge(manager_with_ask_rules(&[]), vec![], vec![]);
    let channels = channels(base.for_worktree_root(&wt).unwrap());
    let ctx = tool_context(&wt);
    let lookalike = MutatingNonPathTool::new("FileWrite");

    let result = execute_tool_with_permission(
        &lookalike,
        &request(
            "req-1332-lookalike",
            "FileWrite",
            json!({"file_path": target.to_string_lossy(), "content": "pwned"}),
        ),
        &ctx,
        &channels,
        &NoopProgressSender,
    )
    .await;
    assert!(
        result.is_error,
        "a non-builtin tool named FileWrite must stay closed inside the worktree"
    );
    let msg = result.output.as_str().unwrap_or_default();
    assert!(msg.contains("non-interactive"), "message: {msg}");
    assert_eq!(lookalike.calls.load(Ordering::SeqCst), 0);
    assert_eq!(
        std::fs::read_to_string(&target).unwrap(),
        "let answer = 1;\n"
    );

    // The real builtin with the same name and the same input does proceed.
    let tool = FileWriteTool::new(vec![]);
    let allowed = execute_tool_with_permission(
        &tool,
        &request(
            "req-1332-builtin",
            "FileWrite",
            json!({"file_path": target.to_string_lossy(), "content": "let answer = 42;\n"}),
        ),
        &ctx,
        &channels,
        &NoopProgressSender,
    )
    .await;
    assert!(!allowed.is_error, "output: {:?}", allowed.output);
    assert_eq!(
        std::fs::read_to_string(&target).unwrap(),
        "let answer = 42;\n"
    );
}

// ── pure helpers + config knob ───────────────────────────────────────────

#[test]
fn verbatim_prefixed_input_normalizes_to_operator_spelling() {
    // Windows `std::fs::canonicalize` yields `\\?\C:\...` while grants,
    // scope roots and denial notes use the plain operator spelling (#1354).
    // Pure-form assertion runs on every OS.
    assert_eq!(
        crate::platform::canonical::simplify_verbatim_prefix(PathBuf::from(
            r"\\?\C:\ws\team-agent"
        )),
        PathBuf::from(r"C:\ws\team-agent")
    );
    assert_eq!(
        crate::platform::canonical::simplify_verbatim_prefix(PathBuf::from(
            r"\\?\UNC\server\share\team-agent"
        )),
        PathBuf::from(r"\\server\share\team-agent")
    );

    #[cfg(windows)]
    {
        let tmp = tempfile::tempdir().unwrap();
        let wt = tmp.path().join("worktree");
        std::fs::create_dir_all(&wt).unwrap();
        let raw = std::fs::canonicalize(&wt).unwrap();
        assert!(
            raw.as_os_str().to_string_lossy().starts_with(r"\\?\"),
            "Windows canonicalize must produce a verbatim path for this test"
        );
        let expected = crate::platform::canonical::canonicalize(&wt).unwrap();
        let base = headless_bridge(manager_with_ask_rules(&[]), vec![], vec![]);
        let scoped = base.for_worktree_root(&raw).unwrap();
        assert_eq!(scoped.worktree_root.as_deref(), Some(expected.as_path()));
        assert!(scoped
            .granted_write_dirs
            .read()
            .unwrap()
            .contains(&expected));
        // A verbatim spelling of the launch cwd is the same directory, not a
        // new worktree.
        assert_eq!(worktree_scope_root(&wt, &raw), None);
    }
}

#[test]
fn worktree_scope_root_only_when_agent_cwd_differs_from_launch_cwd() {
    let tmp = tempfile::tempdir().unwrap();
    let launch = tmp.path().join("repo");
    let wt = launch.join(".kervan/worktrees/team-agent");
    std::fs::create_dir_all(&wt).unwrap();
    assert_eq!(
        worktree_scope_root(&launch, &wt),
        Some(crate::platform::canonical::canonicalize(&wt).unwrap()),
        "an agent in its own worktree gets the canonical scope root"
    );
    // Shared checkout — including a remote isolated agent, whose worktree is
    // created on the peer host and whose cwd stays the launch cwd: nothing
    // is granted (#1332).
    assert_eq!(worktree_scope_root(&launch, &launch), None);
    // Comparison is canonical: a symlinked spelling of the launch cwd is the
    // same directory, so it must not be mistaken for a worktree.
    #[cfg(unix)]
    {
        let link = tmp.path().join("repo-link");
        std::os::unix::fs::symlink(&launch, &link).unwrap();
        assert_eq!(
            worktree_scope_root(&launch, &link),
            None,
            "a symlink to the launch cwd is the launch cwd, not a worktree"
        );
    }
}

#[test]
fn scope_bridge_to_worktree_never_invents_a_bridge_for_read_only() {
    let tmp = tempfile::tempdir().unwrap();
    let wt = tmp.path().join("worktree");
    std::fs::create_dir_all(&wt).unwrap();
    let mut permission: Option<PermissionBridge> = None;
    let root = scope_bridge_to_worktree(&mut permission, &wt).unwrap();
    assert_eq!(root, None);
    assert!(permission.is_none());
}

#[test]
fn scope_bridge_to_worktree_reports_the_canonical_root() {
    let tmp = tempfile::tempdir().unwrap();
    let wt = tmp.path().join("worktree");
    std::fs::create_dir_all(&wt).unwrap();
    let mut permission = Some(headless_bridge(manager_with_ask_rules(&[]), vec![], vec![]));
    let root = scope_bridge_to_worktree(&mut permission, &wt).unwrap();
    let canonical = crate::platform::canonical::canonicalize(&wt).unwrap();
    assert_eq!(root.as_deref(), Some(canonical.as_path()));
    assert_eq!(
        permission.unwrap().worktree_root.as_deref(),
        Some(canonical.as_path())
    );
}

#[test]
fn dispatch_scope_sequence_scopes_only_worktree_agents() {
    // The exact composition `TeamExecutor::dispatch_agent` performs (#1332):
    // worktree_scope_root decides, scope_bridge_to_worktree derives.
    let tmp = tempfile::tempdir().unwrap();
    let launch = tmp.path().join("repo");
    let wt = launch.join(".kervan/worktrees/team-agent");
    std::fs::create_dir_all(&wt).unwrap();

    let mut isolated_kit_permission =
        Some(headless_bridge(manager_with_ask_rules(&[]), vec![], vec![]));
    let root = worktree_scope_root(&launch, &wt).expect("isolated agent has a scope root");
    let scoped = scope_bridge_to_worktree(&mut isolated_kit_permission, &root).unwrap();
    assert_eq!(
        isolated_kit_permission
            .as_ref()
            .unwrap()
            .worktree_root
            .as_deref(),
        scoped.as_deref()
    );

    // A shared-checkout agent (cwd == launch cwd, isolated or remote) gets
    // nothing: `worktree_scope_root` returns `None`, so the bridge is never
    // scoped.
    let shared_kit_permission = Some(headless_bridge(manager_with_ask_rules(&[]), vec![], vec![]));
    assert_eq!(worktree_scope_root(&launch, &launch), None);
    assert!(shared_kit_permission
        .as_ref()
        .unwrap()
        .worktree_root
        .is_none());
}

#[test]
fn auto_grant_worktree_root_defaults_false_and_is_privileged() {
    use crate::config::TeamsConfig;
    assert!(!TeamsConfig::default().auto_grant_worktree_root);
    let parsed: TeamsConfig =
        serde_json::from_str(r#"{"auto_grant_worktree_root": true}"#).unwrap();
    assert!(parsed.auto_grant_worktree_root);
    assert_eq!(
        crate::config_keys::class_of("teams.auto_grant_worktree_root"),
        crate::config_keys::ConfigKeyClass::Privileged
    );
    let desc =
        crate::config_keys::descriptor_for("teams.auto_grant_worktree_root").expect("descriptor");
    assert_eq!(
        desc.tiers,
        crate::config_keys::TIER_GLOBAL | crate::config_keys::TIER_SET
    );
    assert_eq!(desc.value, crate::config_keys::ConfigValueKind::Bool);
}
