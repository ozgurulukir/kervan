//! Regression tests for #635: an operator-configured `always_ask_rules` entry
//! must reach the prompt even for a READ-ONLY tool.
//!
//! The defect: the manager answers `Ask` for an explicit ask rule, and the
//! executor used to turn any `Ask` on a read-only tool whose target stayed
//! inside the project boundary into "run it without asking" — so
//! `always_ask_rules: [{"tool_name": "WebFetch"}]` never prompted. These
//! tests assert on the RESOLUTION (did the tool run? was a PermissionRequest
//! raised?), never on the absence of the WARN log line.
//!
//! Lives in its own file to keep `tools/executor.rs` inside its file-length
//! ratchet; it is a child module of `tools::executor`, so it uses the
//! private executor plumbing exactly as the inline tests do.

use super::*;
use crate::permissions::gate::PermissionGate;
use crate::permissions::manager::{
    PermissionManager, PermissionMode, PermissionRule, ToolPermissionContext,
};
use serde_json::json;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

// --- Test doubles -----------------------------------------------------------

struct NoopProgress;

#[async_trait::async_trait]
impl ProgressSender for NoopProgress {
    async fn send_progress(&self, _tool_use_id: &str, _data: Value) {}
}

/// A read-only tool that records whether it actually ran. That call count is
/// the assertion surface: "proceeded directly" runs it, "prompt required on a
/// headless bridge" fails closed without ever running it.
struct CountedReadOnlyTool {
    tool_name: String,
    calls: AtomicUsize,
}

impl CountedReadOnlyTool {
    fn new(name: &str) -> Self {
        Self {
            tool_name: name.to_string(),
            calls: AtomicUsize::new(0),
        }
    }

    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

#[async_trait::async_trait]
impl Tool for CountedReadOnlyTool {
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
        true
    }

    fn is_concurrency_safe(&self, _input: &Value) -> bool {
        true
    }

    fn boundary_target(
        &self,
        input: &Value,
        cwd: &std::path::Path,
    ) -> Option<(BoundaryAccess, PathBuf)> {
        // Mirror FileRead: the real helper over `file_path`, so an in-cwd
        // path returns None exactly as the production tool does (#963).
        let path = input.get("file_path")?.as_str()?;
        crate::tools::builtins::path_utils::out_of_cwd_target(path, cwd, BoundaryAccess::Read)
            .map(|t| (BoundaryAccess::Read, t))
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

/// Manager whose `always_ask_rules` ("user" source) name exactly `tools`.
/// `persist_grants` stays false so no test can write to the developer's real
/// `~/.kervan/config.json`.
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

fn tool_context() -> ToolContext {
    let (tx, rx) = tokio::sync::watch::channel(false);
    // Keep tx alive — dropping it would resolve the abort future immediately.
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

/// Channels for a headless engine: nobody can answer a prompt, so a resolver
/// that answers `PromptRequired` fails closed immediately instead of parking
/// on the gate. That makes "did it prompt?" observable in microseconds.
fn headless_channels(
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

/// Channels for an interactive session: a prompt is answered over the gate.
fn interactive_channels(
    manager: PermissionManager,
) -> (PermissionChannels, tokio::sync::mpsc::Receiver<EngineEvent>) {
    let (event_tx, event_rx) = tokio::sync::mpsc::channel::<EngineEvent>(16);
    (interactive_channels_from_tx(manager, event_tx), event_rx)
}

fn interactive_channels_from_tx(
    manager: PermissionManager,
    event_tx: tokio::sync::mpsc::Sender<EngineEvent>,
) -> PermissionChannels {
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
    PermissionChannels::new(bridge, event_tx)
}

fn manager_with_ask_timeout(tools: &[&str], ask_timeout_secs: u64) -> PermissionManager {
    let manager = manager_with_ask_rules(tools);
    manager.update_context(|ctx| ctx.ask_timeout_secs = ask_timeout_secs);
    manager
}

fn request(id: &str, tool_name: &str, input: Value) -> ToolUseRequest {
    ToolUseRequest {
        id: id.to_string(),
        name: tool_name.to_string(),
        input,
    }
}

fn assert_prompt_required(result: &ToolExecutionResult, tool: &CountedReadOnlyTool) {
    assert!(
        result.is_error,
        "an explicit ask rule must prompt, not run silently — got {:?}",
        result.output
    );
    let message = result.output.as_str().unwrap_or_default();
    assert!(
        message.contains("requires user approval"),
        "expected the fail-closed prompt error, got {:?}",
        result.output
    );
    assert_eq!(
        tool.calls(),
        0,
        "the tool must not run when the operator asked to be prompted"
    );
}

// --- Tests ------------------------------------------------------------------

/// #635 main repro, from the issue: `always_ask_rules: [WebFetch]` plus an
/// out-of-cwd-bypassing read-only tool. `WebFetch` has no boundary target at
/// all, so the old code printed a WARN and fetched anyway.
#[tokio::test]
async fn explicit_ask_rule_on_read_only_webfetch_requires_prompt() {
    let tool = CountedReadOnlyTool::new("WebFetch");
    let (channels, _events) = headless_channels(manager_with_ask_rules(&["WebFetch"]));

    let result = execute_tool_with_permission(
        &tool,
        &request(
            "req-635-webfetch",
            "WebFetch",
            json!({"url": "http://169.254.169.254/latest/meta-data/"}),
        ),
        &tool_context(),
        &channels,
        &NoopProgress,
    )
    .await;

    assert_prompt_required(&result, &tool);
}

/// Same defect inside the project boundary: an in-cwd `FileRead` matched by an
/// ask rule used to take the read-only shortcut (`boundary_target`
/// returns `None` for an in-cwd path).
#[tokio::test]
async fn explicit_ask_rule_on_in_cwd_fileread_requires_prompt() {
    let tool = CountedReadOnlyTool::new("FileRead");
    let (channels, _events) = headless_channels(manager_with_ask_rules(&["FileRead"]));

    let result = execute_tool_with_permission(
        &tool,
        &request(
            "req-635-fileread",
            "FileRead",
            json!({"file_path": "/tmp/notes.txt"}),
        ),
        &tool_context(),
        &channels,
        &NoopProgress,
    )
    .await;

    assert_prompt_required(&result, &tool);
}

/// The read-only ergonomics must survive: with no ask rule the read-only tool
/// still runs without prompting (this is why the shortcut exists).
#[tokio::test]
async fn read_only_tool_without_ask_rule_proceeds_directly() {
    let tool = CountedReadOnlyTool::new("WebFetch");
    let (channels, _events) = headless_channels(manager_with_ask_rules(&[]));

    let result = execute_tool_with_permission(
        &tool,
        &request(
            "req-635-no-rule",
            "WebFetch",
            json!({"url": "https://example.com"}),
        ),
        &tool_context(),
        &channels,
        &NoopProgress,
    )
    .await;

    assert!(!result.is_error, "unexpected error: {:?}", result.output);
    assert_eq!(tool.calls(), 1, "read-only fall-through must still run");
}

/// An ask rule that matches a DIFFERENT tool leaves behaviour unchanged.
#[tokio::test]
async fn non_matching_ask_rule_keeps_the_read_only_shortcut() {
    let tool = CountedReadOnlyTool::new("WebFetch");
    let (channels, _events) = headless_channels(manager_with_ask_rules(&["BashTool"]));

    let result = execute_tool_with_permission(
        &tool,
        &request(
            "req-635-other-rule",
            "WebFetch",
            json!({"url": "https://example.com"}),
        ),
        &tool_context(),
        &channels,
        &NoopProgress,
    )
    .await;

    assert!(!result.is_error, "unexpected error: {:?}", result.output);
    assert_eq!(tool.calls(), 1, "a non-matching ask rule must not prompt");
}

/// The user-facing promise: an interactive session actually SEES the prompt
/// for a read-only tool, and answering it runs the tool.
#[tokio::test]
async fn explicit_ask_rule_prompts_an_interactive_session() {
    let tool = CountedReadOnlyTool::new("WebFetch");
    let (channels, mut events) = interactive_channels(manager_with_ask_rules(&["WebFetch"]));
    let gate = channels.bridge.gate.clone();
    let responder = tokio::spawn(async move {
        let event = tokio::time::timeout(Duration::from_secs(2), events.recv())
            .await
            .expect("no PermissionRequest was raised for the ask-ruled read-only tool")
            .expect("event channel closed");
        match event {
            EngineEvent::PermissionRequest {
                tool_use_id,
                tool_name,
                ..
            } => {
                assert_eq!(tool_name, "WebFetch");
                gate.respond("", &tool_use_id, PermissionDecision::Allow);
            }
            other => panic!("unexpected event: {other:?}"),
        }
    });

    let result = execute_tool_with_permission(
        &tool,
        &request(
            "req-635-interactive",
            "WebFetch",
            json!({"url": "https://example.com"}),
        ),
        &tool_context(),
        &channels,
        &NoopProgress,
    )
    .await;
    responder.await.expect("responder task failed");

    assert!(
        !result.is_error,
        "approving the prompt must run the tool: {:?}",
        result.output
    );
    assert_eq!(tool.calls(), 1);
}

// --- #1396: pending gate entry cleanup on future cancellation -----------------

/// Cancellation while `event_tx.send().await` is parked on a full bounded
/// channel must retire the pending entry registered before the send.
#[tokio::test]
async fn cancelled_while_sending_permission_request_cleans_up_pending_gate_entry() {
    let tool = CountedReadOnlyTool::new("WebFetch");
    let (event_tx, _event_rx) = tokio::sync::mpsc::channel::<EngineEvent>(1);
    // Pre-fill the only slot so the PermissionRequest send parks.
    event_tx
        .send(EngineEvent::Progress {
            tool_use_id: "filler".to_string(),
            data: json!({}),
        })
        .await
        .unwrap();
    let channels =
        interactive_channels_from_tx(manager_with_ask_timeout(&["WebFetch"], 30), event_tx);
    let gate = channels.bridge.gate.clone();

    let handle = tokio::spawn(async move {
        execute_tool_with_permission(
            &tool,
            &request(
                "req-1396-send",
                "WebFetch",
                json!({"url": "https://example.com"}),
            ),
            &tool_context(),
            &channels,
            &NoopProgress,
        )
        .await
    });

    for _ in 0..100 {
        if gate.pending_count() == 1 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert_eq!(
        gate.pending_count(),
        1,
        "prompt must be registered before send"
    );

    handle.abort();
    let _ = handle.await;
    assert_eq!(
        gate.pending_count(),
        0,
        "cancelled send must not orphan the pending gate entry"
    );
}

/// Cancellation while awaiting the operator decision must also retire the
/// pending entry (the pre-#1387 leak during the timeout await).
#[tokio::test]
async fn cancelled_while_awaiting_decision_cleans_up_pending_gate_entry() {
    let tool = CountedReadOnlyTool::new("WebFetch");
    let (channels, mut events) = interactive_channels(manager_with_ask_timeout(&["WebFetch"], 30));
    let gate = channels.bridge.gate.clone();

    let handle = tokio::spawn(async move {
        execute_tool_with_permission(
            &tool,
            &request(
                "req-1396-await",
                "WebFetch",
                json!({"url": "https://example.com"}),
            ),
            &tool_context(),
            &channels,
            &NoopProgress,
        )
        .await
    });

    let event = tokio::time::timeout(Duration::from_secs(2), events.recv())
        .await
        .expect("no PermissionRequest raised")
        .expect("event channel closed");
    assert!(matches!(event, EngineEvent::PermissionRequest { .. }));
    assert_eq!(gate.pending_count(), 1);

    handle.abort();
    let _ = handle.await;
    assert_eq!(
        gate.pending_count(),
        0,
        "cancelled decision await must not orphan the pending gate entry"
    );
}

/// A resolved prompt disarms the guard so its drop cannot retire a newer
/// pending entry that reuses the same `(session_id, tool_use_id)` key.
#[tokio::test]
async fn approved_prompt_does_not_cancel_a_later_prompt_with_same_key() {
    let tool = CountedReadOnlyTool::new("WebFetch");
    let (channels, mut events) = interactive_channels(manager_with_ask_timeout(&["WebFetch"], 30));
    let gate = channels.bridge.gate.clone();
    let responder_gate = gate.clone();
    let responder = tokio::spawn(async move {
        let event = tokio::time::timeout(Duration::from_secs(2), events.recv())
            .await
            .expect("no PermissionRequest raised")
            .expect("event channel closed");
        match event {
            EngineEvent::PermissionRequest { tool_use_id, .. } => {
                assert!(responder_gate.respond("", &tool_use_id, PermissionDecision::Allow));
                let _later = responder_gate.request("", &tool_use_id);
            }
            other => panic!("unexpected event: {other:?}"),
        }
    });

    let result = execute_tool_with_permission(
        &tool,
        &request(
            "req-1396-shared",
            "WebFetch",
            json!({"url": "https://example.com"}),
        ),
        &tool_context(),
        &channels,
        &NoopProgress,
    )
    .await;
    responder.await.expect("responder task failed");
    assert!(!result.is_error, "unexpected error: {:?}", result.output);
    assert_eq!(
        gate.pending_count(),
        1,
        "disarmed guard must leave the later prompt intact"
    );
}
