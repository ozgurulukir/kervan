//! Regression tests for #872: "Always allow" must stop the prompting it
//! promised to stop - and must never widen past what the operator approved.
//!
//! The defect had two halves, both visible only through the executor:
//!
//! * Every surface asks for a WHOLE-TOOL grant (CLI `[a] Always`,
//!   gateways "always allow this tool") and the executor
//!   threw that away, persisting the approved input's exact JSON instead. For
//!   a tool whose input is unique per call - `MemoryTool`'s `content` - that
//!   rule could never match again, so "always" re-prompted forever and left a
//!   dead rule in config.json per save.
//! * An input the deriver refused to scope (`*`, `?`, null) was recorded as
//!   `rule_content: None`, which the matcher reads as "every invocation of
//!   this tool" - so approving `Bash` for `ls *` granted all of `Bash`.
//!
//! These tests assert on the RESOLUTION (does a prompt event appear? does the
//! tool run?), never on log lines. `persist_grants` stays false throughout so
//! no test can write to the developer's real `~/.kervan/config.json`.
//!
//! Lives in its own file to keep `tools/executor.rs` inside its file-length
//! ratchet; it is a child module of `tools::executor`, so it uses the private
//! executor plumbing exactly as the inline tests do.

use super::*;
use crate::permissions::gate::PermissionGate;
use crate::permissions::manager::{PermissionManager, PermissionMode, ToolPermissionContext};
use crate::tools::builtins::memory_tool::MemoryTool;
use serde_json::json;
use std::sync::atomic::{AtomicUsize, Ordering};
use tempfile::tempdir;

// --- Test doubles -----------------------------------------------------------

struct NoopProgress;

#[async_trait::async_trait]
impl ProgressSender for NoopProgress {
    async fn send_progress(&self, _tool_use_id: &str, _data: Value) {}
}

/// A mutating tool that records whether it ran, for the cases whose real
/// implementation is irrelevant to the grant under test.
struct StubTool {
    tool_name: String,
    calls: AtomicUsize,
}

impl StubTool {
    fn new(name: &str) -> Self {
        Self {
            tool_name: name.to_string(),
            calls: AtomicUsize::new(0),
        }
    }
}

#[async_trait::async_trait]
impl Tool for StubTool {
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

// --- Fixtures ---------------------------------------------------------------

/// A manager that prompts for mutating tools and persists nothing.
fn prompting_manager() -> PermissionManager {
    PermissionManager::new(ToolPermissionContext {
        mode: PermissionMode::Default,
        persist_grants: false,
        ask_timeout_secs: 5,
        ..ToolPermissionContext::default()
    })
}

/// Interactive channels: the operator CAN answer, so "was I asked?" is
/// observable as an emitted `PermissionRequest`.
fn interactive_channels(
    manager: PermissionManager,
) -> (PermissionChannels, tokio::sync::mpsc::Receiver<EngineEvent>) {
    let (event_tx, event_rx) = tokio::sync::mpsc::channel::<EngineEvent>(16);
    let bridge = crate::permissions::PermissionBridge {
        manager: Arc::new(tokio::sync::RwLock::new(manager)),
        gate: PermissionGate::new(),
        session_id: String::new(),
        granted_dirs: crate::permissions::GrantedSearchDirs::default(),
        granted_write_dirs: crate::permissions::GrantedWriteDirs::default(),
        interactive: true,
        trust_scope: crate::engine::trust::TrustScopeStatus::Unchecked,
        allow_skill_scripts: false,
        skill_script_dirs: None,
        auto_grant_worktree_root: false,
        worktree_root: None,
    };
    (PermissionChannels::new(bridge, event_tx), event_rx)
}

fn tool_context(cwd: std::path::PathBuf) -> ToolContext {
    // The sender is leaked on purpose: dropping it would trip the abort future.
    let (tx, rx) = tokio::sync::watch::channel(false);
    std::mem::forget(tx);
    ToolContext {
        cwd,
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

fn request(id: &str, tool_name: &str, input: Value) -> ToolUseRequest {
    ToolUseRequest {
        id: id.to_string(),
        name: tool_name.to_string(),
        input,
    }
}

/// Answer the next permission prompt with `decision`, handing the event
/// receiver back so the caller can prove whether another prompt followed.
fn answer_next(
    channels: &PermissionChannels,
    event_rx: tokio::sync::mpsc::Receiver<EngineEvent>,
    decision: PermissionDecision,
) -> tokio::task::JoinHandle<tokio::sync::mpsc::Receiver<EngineEvent>> {
    let gate = channels.bridge.gate.clone();
    tokio::spawn(async move {
        let mut event_rx = event_rx;
        let event = tokio::time::timeout(std::time::Duration::from_secs(2), event_rx.recv())
            .await
            .expect("timed out waiting for PermissionRequest")
            .expect("event channel closed");
        if let EngineEvent::PermissionRequest { tool_use_id, .. } = event {
            gate.respond("", &tool_use_id, decision);
        }
        event_rx
    })
}

/// Every recorded allow rule, flattened across sources as `tool::content`.
async fn recorded_allow_rules(channels: &PermissionChannels) -> Vec<String> {
    let manager = channels.bridge.manager.read().await;
    let rules = manager.get_context().always_allow_rules;
    rules
        .values()
        .flatten()
        .map(|rule| format!("{}::{:?}", rule.tool_name, rule.rule_content))
        .collect()
}

// --- The reported defect ----------------------------------------------------

#[tokio::test]
async fn always_allow_on_a_memory_save_stops_asking_for_the_next_save() {
    let dir = tempdir().unwrap();
    let store = Arc::new(crate::engine::memory::MemoryStore::load_with_path(
        dir.path().join("memory.jsonl"),
    ));
    let tool = MemoryTool::new(store);
    let ctx = tool_context(dir.path().to_path_buf());
    let progress = NoopProgress;
    let (channels, event_rx) = interactive_channels(prompting_manager());

    // The operator answers "always allow this tool", exactly as every surface
    // sends it: the tool name from the prompt, not a wildcard.
    let responder = answer_next(
        &channels,
        event_rx,
        PermissionDecision::AllowAlways {
            rule: Some("MemoryTool".to_string()),
        },
    );
    let first = request(
        "mem-1",
        "MemoryTool",
        json!({"content": "user prefers tabs", "category": "preference"}),
    );
    let result = execute_tool_with_permission(&tool, &first, &ctx, &channels, &progress).await;
    let mut event_rx = responder.await.unwrap();
    assert!(!result.is_error, "the approved save must run: {result:?}");

    // A SECOND save with different content - a different input, which is the
    // whole point of the tool - must not ask again.
    let second = request(
        "mem-2",
        "MemoryTool",
        json!({"content": "user prefers spaces", "category": "preference"}),
    );
    let result = execute_tool_with_permission(&tool, &second, &ctx, &channels, &progress).await;
    assert!(!result.is_error, "the covered save must run: {result:?}");
    assert!(
        event_rx.try_recv().is_err(),
        "an operator who chose 'always allow this tool' must not be asked again"
    );
    assert_eq!(
        recorded_allow_rules(&channels).await,
        vec!["MemoryTool::None".to_string()],
        "one whole-tool grant, not a dead exact-input rule per save"
    );
}

#[tokio::test]
async fn an_unscopable_input_is_a_one_shot_grant_not_a_blanket() {
    let dir = tempdir().unwrap();
    let tool = StubTool::new("BashTool");
    let ctx = tool_context(dir.path().to_path_buf());
    let progress = NoopProgress;
    let (channels, event_rx) = interactive_channels(prompting_manager());

    // `cargo test` style rule-less answer: the grant must come from the input,
    // and this input cannot be turned into a rule safely.
    let responder = answer_next(
        &channels,
        event_rx,
        PermissionDecision::AllowAlways { rule: None },
    );
    let wildcard = request("bash-1", "BashTool", json!({"cmd": "ls *"}));
    let result = execute_tool_with_permission(&tool, &wildcard, &ctx, &channels, &progress).await;
    responder.await.unwrap();
    assert!(!result.is_error, "must run: {result:?}");

    assert!(
        recorded_allow_rules(&channels).await.is_empty(),
        "an input carrying '*' cannot be scoped, so NOTHING may be persisted - \
         a bare `rule_content: None` means every future invocation"
    );
    let manager = channels.bridge.manager.read().await;
    assert!(
        !matches!(
            manager.check_permission("BashTool", Some("{\"cmd\":\"rm -rf /tmp/x\"}")),
            PermissionResult::Allow
        ),
        "approving one wildcard command must not grant the whole tool"
    );
}

#[tokio::test]
async fn a_wire_rule_naming_another_tool_grants_only_the_approved_input() {
    let dir = tempdir().unwrap();
    let tool = StubTool::new("MemoryTool");
    let ctx = tool_context(dir.path().to_path_buf());
    let progress = NoopProgress;
    let (channels, event_rx) = interactive_channels(prompting_manager());

    // #442: a surface cannot mint a grant it was not asked about.
    let responder = answer_next(
        &channels,
        event_rx,
        PermissionDecision::AllowAlways {
            rule: Some("*".to_string()),
        },
    );
    let approved = request(
        "mem-1",
        "MemoryTool",
        json!({"content": "a fact", "category": "fact"}),
    );
    let result = execute_tool_with_permission(&tool, &approved, &ctx, &channels, &progress).await;
    responder.await.unwrap();
    assert!(!result.is_error);
    assert_eq!(
        recorded_allow_rules(&channels).await,
        vec![format!(
            "MemoryTool::{:?}",
            Some(serde_json::to_string(&approved.input).unwrap())
        )],
        "the grant stays scoped to the input the operator saw"
    );
}
