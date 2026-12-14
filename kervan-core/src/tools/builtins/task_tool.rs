use async_trait::async_trait;
use serde_json::{json, Value};
use std::sync::Arc;

use crate::engine::task_manager::{BackgroundTask, TaskManager};
use crate::engine::wake::FOLLOWUP_SNIPPET_CHARS;
use crate::tools::trait_def::*;

/// Built-in tool for managing asynchronous background tasks.
///
/// Exposes the daemon's [`TaskManager`] to autonomous AI agents so they can
/// launch long-running builds, benchmarks, and tests in the background while
/// continuing the user conversation, inspect status/results, or cancel jobs.
pub struct TaskTool {
    task_manager: Arc<TaskManager>,
}

impl TaskTool {
    pub fn new(task_manager: Arc<TaskManager>) -> Self {
        Self { task_manager }
    }

    /// Resolve a task by exact ID, stripped prefix (`task-`, `task_`, `#`),
    /// case-insensitive ID, prefix (>= 4 chars), or unique task description.
    async fn resolve_task(&self, query: &str) -> Result<BackgroundTask, String> {
        let query_trimmed = query.trim().trim_start_matches('#');
        let query_lower = query_trimmed.to_ascii_lowercase();
        let clean = if query_lower.starts_with("task-") || query_lower.starts_with("task_") {
            &query_trimmed[5..]
        } else {
            query_trimmed
        };
        let tasks = self.task_manager.list_tasks().await;

        // 1. Exact match by ID
        if let Some(t) = tasks.iter().find(|t| t.id == clean) {
            return Ok(t.clone());
        }
        // 2. Case-insensitive ID match
        if let Some(t) = tasks.iter().find(|t| t.id.eq_ignore_ascii_case(clean)) {
            return Ok(t.clone());
        }
        // 3. Prefix match by ID (if query is at least 4 characters)
        if clean.len() >= 4 {
            let prefix_matches: Vec<_> = tasks
                .iter()
                .filter(|t| {
                    t.id.to_ascii_lowercase()
                        .starts_with(&clean.to_ascii_lowercase())
                })
                .collect();
            if prefix_matches.len() == 1 {
                return Ok(prefix_matches[0].clone());
            } else if prefix_matches.len() > 1 {
                return Err(format!(
                    "Ambiguous task ID prefix '{}' matches multiple tasks: {}",
                    clean,
                    prefix_matches
                        .iter()
                        .map(|t| t.id.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                ));
            }
        }
        // 4. Exact/case-insensitive match by task description
        let desc_matches: Vec<_> = tasks
            .iter()
            .filter(|t| t.description.eq_ignore_ascii_case(query.trim()))
            .collect();
        if desc_matches.len() == 1 {
            return Ok(desc_matches[0].clone());
        } else if desc_matches.len() > 1 {
            return Err(format!(
                "Ambiguous task description '{}' matches multiple tasks: {}",
                query,
                desc_matches
                    .iter()
                    .map(|t| format!("{} ({})", t.description, t.id))
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }

        Err(format!(
            "No background task found with ID or description '{}'. Use TaskTool(operation: 'list') to view active tasks.",
            query
        ))
    }
}

#[async_trait]
impl Tool for TaskTool {
    fn name(&self) -> &str {
        "TaskTool"
    }

    fn permission_field(&self) -> Option<&str> {
        Some("operation")
    }

    fn aliases(&self) -> Vec<&str> {
        vec!["task", "bg_task", "background_task", "BackgroundTaskTool"]
    }

    fn input_schema(&self) -> JsonSchema {
        JsonSchema {
            schema_type: "object".to_string(),
            properties: Some(json!({
                "operation": {
                    "type": "string",
                    "enum": ["start", "status", "list", "stop"],
                    "description": "Operation: 'start' (launch background task), 'status' (check task progress/output), 'list' (list all background tasks), 'stop' (cancel/abort task)"
                },
                "task_id": {
                    "type": "string",
                    "description": "Task identifier returned by 'start' or discovered via 'list' (required for 'status' and 'stop')"
                },
                "description": {
                    "type": "string",
                    "description": "Short human-readable label for the task (required for 'start')"
                },
                "prompt": {
                    "type": "string",
                    "description": "The exact prompt instructions to run in the background QueryEngine (required for 'start')"
                },
                "cwd": {
                    "type": "string",
                    "description": "Workspace working directory to execute in (optional, defaults to caller's cwd)"
                },
                "model": {
                    "type": "string",
                    "description": "Optional model override for the background task (defaults to caller's model)"
                },
                "on_completion": {
                    "type": "string",
                    "description": "Optional completion hook for 'start': the name of an existing wake subscription to trigger at terminal status, OR any other text, which runs as a follow-up prompt in a fresh session seeded with the task output. Replaces poll-status loops."
                },
                "query": {
                    "type": "string",
                    "description": "Optional search filter for operation 'list'"
                }
            })),
            required: Some(vec!["operation".to_string()]),
            description: Some(
                "Launch, monitor, and manage asynchronous background tasks in the Kervan daemon"
                    .to_string(),
            ),
        }
    }

    fn prompt(&self) -> String {
        format!(
            "Launch and manage asynchronous background tasks in the Kervan daemon. \
             Use operation 'start' with 'description' and 'prompt' to offload long-running builds, tests, or benchmarks to the background without blocking conversation. \
             Pass 'on_completion' (a wake subscription name or a follow-up prompt) so a fresh session reacts to the result automatically instead of polling status. \
             Use 'status' with 'task_id' to inspect execution state and retrieve final output. \
             Use 'list' to see all active and completed background tasks. \
             Use 'stop' with 'task_id' to abort a running task. \
             Chaining envelope: results travel as files, not prompt text — an on_completion follow-up prompt is seeded with only the first {FOLLOWUP_SNIPPET_CHARS} characters of the result (a pointer, not the payload), so have the task write its full verdict/report to a deliverable file and name that file in its output; the follow-up session reads the file. Example chain: Task 'review PR #N, write the verdict to verdict.md' with on_completion 'read verdict.md; if APPROVE, merge; otherwise start a follow-up Task to fix and re-review — stop after 3 rounds'. Declare a max-rounds budget in the chain prompt and stop at it; an unbounded self-chain burns budget forever. Lifecycle is observable: task.started/task.completed events in the events feed, and origin=task turns in telemetryStats.",
            FOLLOWUP_SNIPPET_CHARS = FOLLOWUP_SNIPPET_CHARS
        )
    }

    fn is_read_only(&self, input: &Value) -> bool {
        input
            .get("operation")
            .and_then(|v| v.as_str())
            .map(|op| {
                let op = op.trim();
                op.eq_ignore_ascii_case("list")
                    || op.eq_ignore_ascii_case("status")
                    || op.eq_ignore_ascii_case("get")
                    || op.eq_ignore_ascii_case("info")
                    || op.eq_ignore_ascii_case("inspect")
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
                message: format!("Background task management: operation '{}'", op),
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
                    "Missing 'operation' parameter. Supported operations: 'start', 'status', 'list', 'stop'".to_string(),
                )
            })?;

        match raw_operation.trim().to_ascii_lowercase().as_str() {
            "start" | "create" | "run" => {
                let description = input
                    .get("description")
                    .or_else(|| input.get("name"))
                    .or_else(|| input.get("title"))
                    .and_then(|v| v.as_str())
                    .map(|s| s.trim())
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| {
                        ToolError::ExecutionFailed(
                            "Missing required parameter 'description' for operation 'start'"
                                .to_string(),
                        )
                    })?;
                let prompt = input
                    .get("prompt")
                    .or_else(|| input.get("command"))
                    .or_else(|| input.get("task"))
                    .and_then(|v| v.as_str())
                    .map(|s| s.trim())
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| {
                        ToolError::ExecutionFailed(
                            "Missing required parameter 'prompt' for operation 'start'".to_string(),
                        )
                    })?;
                let cwd = input
                    .get("cwd")
                    .or_else(|| input.get("path"))
                    .or_else(|| input.get("project"))
                    .and_then(|v| v.as_str())
                    .map(|s| {
                        let p = std::path::PathBuf::from(s.trim());
                        if p.is_relative() {
                            context.cwd.join(p)
                        } else {
                            p
                        }
                    })
                    .unwrap_or_else(|| context.cwd.clone());
                let model = input
                    .get("model")
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string())
                    .unwrap_or_else(|| context.model.clone());
                let on_completion = input
                    .get("on_completion")
                    .or_else(|| input.get("on_finish"))
                    .and_then(|v| v.as_str())
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty());

                let task_id = self
                    .task_manager
                    .create_task_with_hook(
                        description.to_string(),
                        prompt.to_string(),
                        cwd,
                        model,
                        on_completion,
                    )
                    .await;

                Ok(ToolResult {
                    data: json!({
                        "started": true,
                        "task_id": task_id,
                        "description": description,
                        "message": format!(
                            "Background task '{}' ({}) started. Use TaskTool(operation: 'status', task_id: '{}') to inspect progress.",
                            description, task_id, task_id
                        )
                    }),
                    is_error: false,
                })
            }
            "status" | "get" | "info" | "inspect" => {
                let id_query = input
                    .get("task_id")
                    .or_else(|| input.get("id"))
                    .or_else(|| input.get("job_id"))
                    .or_else(|| input.get("query"))
                    .and_then(|v| v.as_str())
                    .map(|s| s.trim())
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| {
                        ToolError::ExecutionFailed(
                            "Missing required parameter 'task_id' for operation 'status'"
                                .to_string(),
                        )
                    })?;
                let task = self
                    .resolve_task(id_query)
                    .await
                    .map_err(ToolError::ExecutionFailed)?;

                Ok(ToolResult {
                    data: json!({
                        "task": task,
                        "id": task.id,
                        "description": task.description,
                        "status": task.status,
                        "created_at": task.created_at,
                        "completed_at": task.completed_at,
                        "result": task.result,
                    }),
                    is_error: false,
                })
            }
            "list" => {
                let query = input
                    .get("query")
                    .or_else(|| input.get("filter"))
                    .and_then(|v| v.as_str())
                    .map(|s| s.trim().to_ascii_lowercase())
                    .filter(|s| !s.is_empty());
                // Result-free projection (#424): the full output is
                // retrievable per task via the 'status' operation.
                let tasks = self.task_manager.list_tasks_summary().await;
                let filtered: Vec<_> = if let Some(q) = query {
                    tasks
                        .into_iter()
                        .filter(|t| {
                            t.id.to_ascii_lowercase().contains(&q)
                                || t.description.to_ascii_lowercase().contains(&q)
                                || format!("{:?}", t.status).to_ascii_lowercase().contains(&q)
                        })
                        .collect()
                } else {
                    tasks
                };
                let count = filtered.len();

                Ok(ToolResult {
                    data: json!({
                        "tasks": filtered,
                        "count": count,
                    }),
                    is_error: false,
                })
            }
            "stop" | "cancel" | "kill" | "abort" => {
                let id_query = input
                    .get("task_id")
                    .or_else(|| input.get("id"))
                    .or_else(|| input.get("job_id"))
                    .or_else(|| input.get("query"))
                    .and_then(|v| v.as_str())
                    .map(|s| s.trim())
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| {
                        ToolError::ExecutionFailed(
                            "Missing required parameter 'task_id' for operation 'stop'".to_string(),
                        )
                    })?;
                let task = self
                    .resolve_task(id_query)
                    .await
                    .map_err(ToolError::ExecutionFailed)?;
                let stopped = self.task_manager.stop_task(&task.id).await;

                Ok(ToolResult {
                    data: json!({
                        "stopped": stopped,
                        "task_id": task.id,
                        "description": task.description,
                        "message": if stopped {
                            format!("Background task '{}' ({}) stopped.", task.description, task.id)
                        } else {
                            format!("Background task '{}' ({}) was not running.", task.description, task.id)
                        }
                    }),
                    is_error: false,
                })
            }
            _ => Err(ToolError::ExecutionFailed(format!(
                "Unknown operation '{}'. Supported operations: 'start', 'status', 'list', 'stop'",
                raw_operation
            ))),
        }
    }
}
