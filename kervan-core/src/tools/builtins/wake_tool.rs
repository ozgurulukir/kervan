use async_trait::async_trait;
use serde_json::{json, Value};
use std::sync::Arc;

use crate::engine::wake::{WakeManager, WakeSubscription, HISTORY_RESULT_SNIPPET_CHARS};
use crate::tools::trait_def::*;

/// Built-in tool for event-driven wake subscriptions.
///
/// Exposes the daemon's persistent [`WakeManager`] (`~/.kervan/wake.json`)
/// to autonomous AI agents so they can register "when X happens, run this
/// prompt" subscriptions — team/task completion, catalog artifacts, cron
/// finishes, and webhooks — instead of polling for results.
pub struct WakeTool {
    wake: Arc<WakeManager>,
}

impl WakeTool {
    pub fn new(wake: Arc<WakeManager>) -> Self {
        Self { wake }
    }

    /// Resolve a subscription by exact ID, case-insensitive ID, prefix
    /// (>= 4 chars), or unique name.
    async fn resolve_subscription(&self, query: &str) -> Result<WakeSubscription, String> {
        self.wake.resolve_subscription(query).await
    }
}

#[async_trait]
impl Tool for WakeTool {
    fn name(&self) -> &str {
        "WakeTool"
    }

    fn permission_field(&self) -> Option<&str> {
        Some("operation")
    }

    fn aliases(&self) -> Vec<&str> {
        vec![
            "wake",
            "wakeup",
            "event_subscription",
            "WakeSubscriptionTool",
        ]
    }

    fn input_schema(&self) -> JsonSchema {
        JsonSchema {
            schema_type: "object".to_string(),
            properties: Some(json!({
                "operation": {
                    "type": "string",
                    "enum": ["list", "get", "add", "remove", "toggle", "history"],
                    "description": "Wake operation: 'list' (view all subscriptions), 'get' (lookup by ID/name), 'add' (create a subscription), 'remove' (delete), 'toggle' (enable/disable), 'history' (recent fired/skipped wake log)"
                },
                "name": {
                    "type": "string",
                    "description": "Short unique name for the subscription (required for 'add'; completion hooks resolve by this name)"
                },
                "event_pattern": {
                    "type": "string",
                    "description": "Comma-separated event patterns (required for 'add'): exact kinds like 'team.completed', 'task.completed', 'artifact.created', 'cron.job_finished', prefix wildcards like 'task.*', or '*' for every event"
                },
                "prompt": {
                    "type": "string",
                    "description": "The exact prompt instructions the woken session will execute; the event payload is appended as context (required for 'add')"
                },
                "cwd": {
                    "type": "string",
                    "description": "Workspace directory to run the woken session in (defaults to $HOME)"
                },
                "min_interval_secs": {
                    "type": "number",
                    "description": "Optional per-subscription rate limit in seconds between fires (defaults to the daemon's wake.default_min_interval_secs; 0 disables)"
                },
                "dedup_window_secs": {
                    "type": "number",
                    "description": "Optional dedup window: identical event summaries within this many seconds are skipped"
                },
                "quiet_hours": {
                    "type": "string",
                    "description": "Optional quiet window 'HH:MM-HH:MM' (UTC, may span midnight, e.g. '23:00-07:00') during which events are skipped"
                },
                "subscription_id": {
                    "type": "string",
                    "description": "The subscription ID or name (required for 'get', 'remove', and 'toggle')"
                },
                "query": {
                    "type": "string",
                    "description": "Optional search filter for 'list'"
                }
            })),
            required: Some(vec!["operation".to_string()]),
            description: Some(
                "Subscribe agent sessions to daemon events so they start automatically when teams, tasks, artifacts, cron jobs, or webhooks fire".to_string(),
            ),
        }
    }

    fn prompt(&self) -> String {
        format!(
            "Subscribe agent sessions to daemon events (event-driven wake-ups). \
             Use operation 'add' with a unique name, an event_pattern (e.g. 'team.completed', 'task.completed', 'artifact.created', 'cron.job_finished', 'task.*', or '*'), and a prompt; \
             when a matching event fires, a fresh session runs that prompt with the event payload as context and the result is broadcast to all clients. \
             Use 'list' to view subscriptions, 'get' to inspect one, 'history' to see recent fired/skipped wakes, \
             'toggle' to enable/disable, and 'remove' to delete by subscription_id or name. \
             Envelope: subscriptions inherit a {default_interval} s default rate limit (min_interval_secs: 0 disables it; a per-subscription value overrides) and identical summaries inside a subscription's dedup window (dedup_window_secs, unset = off) are suppressed. Wake history and last_result truncate results to {HISTORY_RESULT_SNIPPET_CHARS} chars — read full verdicts from the deliverable file the woken session writes. Guard skips (rate limit, dedup, quiet hours, concurrency cap) are recorded in history and emitted as wake.skipped feed events; woken turns carry origin=wake in telemetryStats.",
            default_interval =
                crate::config::WakeConfig::default().default_min_interval_secs,
            HISTORY_RESULT_SNIPPET_CHARS = HISTORY_RESULT_SNIPPET_CHARS
        )
    }

    fn is_read_only(&self, input: &Value) -> bool {
        input
            .get("operation")
            .and_then(|v| v.as_str())
            .map(|op| {
                let op = op.trim();
                op.eq_ignore_ascii_case("list")
                    || op.eq_ignore_ascii_case("get")
                    || op.eq_ignore_ascii_case("history")
            })
            .unwrap_or(false)
    }

    fn is_concurrency_safe(&self, input: &Value) -> bool {
        self.is_read_only(input)
    }

    async fn check_permissions(
        &self,
        input: &Value,
        _context: &ToolContext,
    ) -> ToolPermissionCheckResult {
        if self.is_read_only(input) {
            ToolPermissionCheckResult::Allow {
                updated_input: input.clone(),
            }
        } else {
            let op = input
                .get("operation")
                .and_then(|v| v.as_str())
                .unwrap_or("unknown");
            ToolPermissionCheckResult::Ask {
                message: format!("Modify wake subscriptions: operation '{}'", op),
                updated_input: input.clone(),
            }
        }
    }

    async fn call(
        &self,
        input: Value,
        context: &ToolContext,
        _progress: &dyn ProgressSender,
    ) -> Result<ToolResult, ToolError> {
        let raw_operation = input
            .get("operation")
            .and_then(|v| v.as_str())
            .ok_or_else(|| {
                ToolError::ExecutionFailed(
                    "Missing 'operation' parameter. Supported operations: 'list', 'get', 'add', 'remove', 'toggle', 'history'".to_string(),
                )
            })?;
        let operation = raw_operation.trim().to_ascii_lowercase();

        match operation.as_str() {
            "list" => {
                let mut subscriptions = self.wake.list_subscriptions().await;
                if let Some(query) = input
                    .get("query")
                    .or_else(|| input.get("name"))
                    .and_then(|v| v.as_str())
                    .map(|s| s.trim())
                    .filter(|s| !s.is_empty())
                {
                    let q = query.to_ascii_lowercase();
                    subscriptions.retain(|s| {
                        s.id.to_ascii_lowercase().contains(&q)
                            || s.name.to_ascii_lowercase().contains(&q)
                            || s.prompt.to_ascii_lowercase().contains(&q)
                            || s.event_pattern.to_ascii_lowercase().contains(&q)
                    });
                }
                Ok(ToolResult {
                    data: json!({
                        "count": subscriptions.len(),
                        "subscriptions": subscriptions,
                    }),
                    is_error: false,
                })
            }
            "get" => {
                let query = input
                    .get("subscription_id")
                    .or_else(|| input.get("id"))
                    .or_else(|| input.get("query"))
                    .or_else(|| input.get("name"))
                    .and_then(|v| v.as_str())
                    .map(|s| s.trim())
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| {
                        ToolError::ExecutionFailed(
                            "Missing 'subscription_id' or 'query' parameter for operation 'get'."
                                .to_string(),
                        )
                    })?;
                match self.resolve_subscription(query).await {
                    Ok(sub) => Ok(ToolResult {
                        data: json!({ "found": true, "subscription": sub }),
                        is_error: false,
                    }),
                    Err(err) => Err(ToolError::ExecutionFailed(err)),
                }
            }
            "add" => {
                let name = required_str(&input, &["name", "subscription_name"], "add")?;
                let event_pattern = required_str(
                    &input,
                    &["event_pattern", "pattern", "event", "events"],
                    "add",
                )?;
                let prompt = required_str(&input, &["prompt", "instructions", "task"], "add")?;
                let cwd = input
                    .get("cwd")
                    .or_else(|| input.get("path"))
                    .or_else(|| input.get("project"))
                    .and_then(|v| v.as_str())
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    // Same default as CronTool: the caller's workspace.
                    .or_else(|| Some(context.cwd.to_string_lossy().to_string()));
                let min_interval_secs = input
                    .get("min_interval_secs")
                    .and_then(|v| v.as_u64());
                let dedup_window_secs = input
                    .get("dedup_window_secs")
                    .and_then(|v| v.as_u64());
                let quiet_hours = input
                    .get("quiet_hours")
                    .and_then(|v| v.as_str())
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty());

                match self
                    .wake
                    .add_subscription(
                        name.to_string(),
                        event_pattern.to_string(),
                        prompt.to_string(),
                        cwd,
                        min_interval_secs,
                        dedup_window_secs,
                        quiet_hours,
                    )
                    .await
                {
                    Ok(sub) => Ok(ToolResult {
                        data: json!({
                            "created": true,
                            "subscription_id": sub.id,
                            "subscription": sub,
                        }),
                        is_error: false,
                    }),
                    Err(err) => Err(ToolError::ExecutionFailed(format!(
                        "Failed to create wake subscription: {err}. Event kinds: \
                         team.completed, task.completed, artifact.created, artifact.updated, \
                         cron.job_finished, webhook"
                    ))),
                }
            }
            "remove" => {
                let raw_id = required_str(
                    &input,
                    &["subscription_id", "id", "name"],
                    "remove",
                )?;
                let sub = self.resolve_subscription(raw_id).await.map_err(ToolError::ExecutionFailed)?;
                if self.wake.remove_subscription(&sub.id).await {
                    Ok(ToolResult {
                        data: json!({
                            "removed": true,
                            "subscription_id": sub.id,
                            "name": sub.name,
                        }),
                        is_error: false,
                    })
                } else {
                    Err(ToolError::ExecutionFailed(format!(
                        "No wake subscription found with ID '{}'. Use WakeTool(operation: 'list') to view subscriptions.",
                        raw_id
                    )))
                }
            }
            "toggle" => {
                let raw_id = required_str(
                    &input,
                    &["subscription_id", "id", "name"],
                    "toggle",
                )?;
                let sub = self.resolve_subscription(raw_id).await.map_err(ToolError::ExecutionFailed)?;
                match self.wake.toggle_subscription(&sub.id).await {
                    Some(enabled) => Ok(ToolResult {
                        data: json!({
                            "toggled": true,
                            "subscription_id": sub.id,
                            "name": sub.name,
                            "enabled": enabled,
                        }),
                        is_error: false,
                    }),
                    None => Err(ToolError::ExecutionFailed(format!(
                        "No wake subscription found with ID '{}'. Use WakeTool(operation: 'list') to view subscriptions.",
                        raw_id
                    ))),
                }
            }
            "history" => {
                let status = self.wake.status().await;
                Ok(ToolResult {
                    data: json!({
                        "fired_total": status.fired_total,
                        "skipped_total": status.skipped_total,
                        "wake_slots_available": status.wake_slots_available,
                        "history": status.history,
                    }),
                    is_error: false,
                })
            }
            other => Err(ToolError::ExecutionFailed(format!(
                "Unknown operation '{}'. Supported operations: 'list', 'get', 'add', 'remove', 'toggle', 'history'",
                other
            ))),
        }
    }
}

/// First present, non-empty string parameter (trimmed), or a missing-param
/// error naming the operation and the accepted keys.
fn required_str<'a>(
    input: &'a Value,
    keys: &[&str],
    operation: &str,
) -> Result<&'a str, ToolError> {
    for key in keys {
        if let Some(value) = input.get(*key).and_then(|v| v.as_str()) {
            let trimmed = value.trim();
            if !trimmed.is_empty() {
                return Ok(trimmed);
            }
        }
    }
    Err(ToolError::ExecutionFailed(format!(
        "Missing required string parameter (one of: {}) for operation '{}'.",
        keys.join(", "),
        operation
    )))
}
