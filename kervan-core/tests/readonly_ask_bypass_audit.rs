//! #1194: an Ask bypass on a self-declared read-only tool must land in the
//! process-global event feed. Dedicated integration binary: the feed is
//! first-install-wins, so this process installs it once at a tempdir and
//! reads the resulting `live.jsonl` directly (never the real home feed).

use async_trait::async_trait;
use kervan_core::mesh::events_feed::{init_global_at, FEED_FILE_NAME};
use kervan_core::permissions::manager::{PermissionManager, PermissionRule, ToolPermissionContext};
use kervan_core::permissions::PermissionBridge;
use kervan_core::tools::executor::{
    execute_tool, execute_tool_with_permission, PermissionChannels, ToolUseRequest,
};
use kervan_core::tools::trait_def::*;
use serde_json::{json, Value};
use std::path::Path;
use std::sync::Arc;

const TOOL_NAME: &str = "AuditReadOnlyProbe";

/// Self-declared read-only tool whose tool-level permission check is the
/// default `Ask` (the direct executor path's bypass trigger).
struct ReadOnlyProbe;

#[async_trait]
impl Tool for ReadOnlyProbe {
    fn name(&self) -> &str {
        TOOL_NAME
    }
    fn is_read_only(&self, _input: &Value) -> bool {
        true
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
        "read-only audit probe".into()
    }
    async fn call(
        &self,
        input: Value,
        _context: &ToolContext,
        _progress: &dyn ProgressSender,
    ) -> Result<ToolResult, ToolError> {
        Ok(ToolResult {
            data: input,
            is_error: false,
        })
    }
}

struct NoopProgress;
#[async_trait]
impl ProgressSender for NoopProgress {
    async fn send_progress(&self, _id: &str, _data: Value) {}
}

fn channels(ctx: ToolPermissionContext) -> PermissionChannels {
    let manager = Arc::new(tokio::sync::RwLock::new(PermissionManager::new(ctx)));
    let bridge = PermissionBridge::headless(
        manager,
        Arc::new(std::sync::RwLock::new(Vec::new())),
        Arc::new(std::sync::RwLock::new(Vec::new())),
    );
    let (tx, _rx) = tokio::sync::mpsc::channel(8);
    PermissionChannels::new(bridge, tx)
}

fn feed_lines(path: &Path) -> Vec<Value> {
    std::fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect()
}

fn bypass<'a>(lines: &'a [Value], tool_use_id: &str) -> Option<&'a Value> {
    lines.iter().find(|line| {
        line["kind"] == "permission.read_only_ask_bypass" && line["correlation_id"] == tool_use_id
    })
}

fn request(id: &str) -> ToolUseRequest {
    ToolUseRequest {
        id: id.to_string(),
        name: TOOL_NAME.to_string(),
        input: json!({ "query": id }),
    }
}

#[tokio::test]
async fn read_only_ask_bypasses_are_audited_on_both_paths() {
    let feed_dir = tempfile::tempdir().expect("feed tempdir");
    let feed_path = feed_dir.path().join(FEED_FILE_NAME);
    init_global_at(feed_dir.path().to_path_buf());
    let tool = ReadOnlyProbe;
    let context = ToolContext {
        cwd: feed_dir.path().to_path_buf(),
        ..Default::default()
    };
    let progress = NoopProgress;

    // 1. Direct executor: the tool's own Ask is bypassed for read-only tools.
    let direct = execute_tool(&tool, &request("audit-direct"), &context, &progress).await;
    assert!(!direct.is_error, "read-only direct bypass must execute");

    // 2. Bridged executor with no rule: the manager's default Ask fall-through
    // is bypassed for a self-declared read-only tool.
    let bridged = execute_tool_with_permission(
        &tool,
        &request("audit-fallthrough"),
        &context,
        &channels(ToolPermissionContext::default()),
        &progress,
    )
    .await;
    assert!(
        !bridged.is_error,
        "read-only fall-through bypass must execute"
    );

    // 3. Permitted path: an explicit allow rule never raises Ask, so there is
    // no bypass to audit.
    let mut allow_ctx = ToolPermissionContext::default();
    allow_ctx.always_allow_rules.insert(
        "test".into(),
        vec![PermissionRule {
            tool_name: TOOL_NAME.into(),
            rule_content: None,
        }],
    );
    let allowed = execute_tool_with_permission(
        &tool,
        &request("audit-allowed"),
        &context,
        &channels(allow_ctx),
        &progress,
    )
    .await;
    assert!(!allowed.is_error);

    // 4. An operator-configured Ask rule is NOT bypassed (#635): the
    // headless bridge fails closed and no audit line claims a bypass.
    let mut ask_ctx = ToolPermissionContext::default();
    ask_ctx.always_ask_rules.insert(
        "test".into(),
        vec![PermissionRule {
            tool_name: TOOL_NAME.into(),
            rule_content: None,
        }],
    );
    let forced = execute_tool_with_permission(
        &tool,
        &request("audit-explicit-ask"),
        &context,
        &channels(ask_ctx),
        &progress,
    )
    .await;
    assert!(
        forced.is_error,
        "explicit Ask must not be silently bypassed"
    );

    let lines = feed_lines(&feed_path);
    let direct_line = bypass(&lines, "audit-direct").expect("direct bypass emit");
    assert_eq!(direct_line["agent"], TOOL_NAME);
    assert_eq!(direct_line["cause"], "direct");
    let fallthrough_line = bypass(&lines, "audit-fallthrough").expect("fall-through bypass emit");
    assert_eq!(fallthrough_line["cause"], "fall_through");
    assert!(
        bypass(&lines, "audit-allowed").is_none(),
        "permitted path must not emit a bypass"
    );
    assert!(
        bypass(&lines, "audit-explicit-ask").is_none(),
        "explicit operator Ask must prompt, never bypass"
    );
}
