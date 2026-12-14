use crate::engine::cron::{CronJob, CronManager};
use crate::tools::trait_def::*;
use async_trait::async_trait;
use serde_json::{json, Value};
use std::sync::Arc;

/// Built-in tool for scheduling and managing periodic background jobs.
/// Exposes the daemon's persistent [`CronManager`] (`~/.kervan/cron.json`)
/// to autonomous AI agents so they can schedule recurring tasks, periodic checks,
/// and audits on behalf of the user.
pub struct CronTool {
    cron: Arc<CronManager>,
}

impl Default for CronTool {
    fn default() -> Self {
        Self::new(Arc::new(CronManager::new()))
    }
}

impl CronTool {
    pub fn new(cron: Arc<CronManager>) -> Self {
        Self { cron }
    }

    /// Resolve a job by exact ID, case-insensitive ID, prefix (>= 4 chars), or unique job name.
    async fn resolve_job(&self, query: &str) -> Result<CronJob, String> {
        let clean = query.trim().trim_start_matches('#');
        let jobs = self.cron.list_jobs().await;

        if let Some(j) = jobs.iter().find(|j| j.id == clean) {
            return Ok(j.clone());
        }
        if let Some(j) = jobs.iter().find(|j| j.id.eq_ignore_ascii_case(clean)) {
            return Ok(j.clone());
        }
        if clean.len() >= 4 {
            let prefix_matches: Vec<_> = jobs
                .iter()
                .filter(|j| {
                    j.id.to_ascii_lowercase()
                        .starts_with(&clean.to_ascii_lowercase())
                })
                .collect();
            if prefix_matches.len() == 1 {
                return Ok(prefix_matches[0].clone());
            } else if prefix_matches.len() > 1 {
                return Err(format!(
                    "Ambiguous job ID prefix '{}' matches multiple jobs: {}",
                    clean,
                    prefix_matches
                        .iter()
                        .map(|j| j.id.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                ));
            }
        }
        let name_matches: Vec<_> = jobs
            .iter()
            .filter(|j| j.name.eq_ignore_ascii_case(clean))
            .collect();
        if name_matches.len() == 1 {
            return Ok(name_matches[0].clone());
        } else if name_matches.len() > 1 {
            return Err(format!(
                "Ambiguous job name '{}' matches multiple jobs: {}",
                clean,
                name_matches
                    .iter()
                    .map(|j| format!("{} ({})", j.name, j.id))
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }

        Err(format!(
            "No cron job found with ID or name '{}'. Use CronTool(operation: 'list') to view active jobs.",
            query
        ))
    }
}

#[async_trait]
impl Tool for CronTool {
    fn name(&self) -> &str {
        "CronTool"
    }

    fn permission_field(&self) -> Option<&str> {
        Some("operation")
    }

    fn aliases(&self) -> Vec<&str> {
        vec!["cron", "schedule", "reminder", "ScheduleTool"]
    }

    fn input_schema(&self) -> JsonSchema {
        JsonSchema {
            schema_type: "object".to_string(),
            properties: Some(json!({
                "operation": {
                    "type": "string",
                    "enum": ["list", "get", "add", "remove", "toggle"],
                    "description": "Cron operation: 'list' (view all jobs), 'get' (lookup by ID/name), 'add' (create new job), 'remove' (delete job), 'toggle' (enable/disable)"
                },
                "name": {
                    "type": "string",
                    "description": "Short descriptive name for the job (required for 'add')"
                },
                "prompt": {
                    "type": "string",
                    "description": "The exact prompt instructions the autonomous engine will execute on each tick (required for 'add')"
                },
                "schedule": {
                    "type": "string",
                    "description": "Schedule pattern: 'every 30m', 'every 2h', 'daily 09:00', 'weekly mon 09:00' (required for 'add')"
                },
                "job_id": {
                    "type": "string",
                    "description": "The job ID or name (required for 'get', 'remove', and 'toggle')"
                },
                "query": {
                    "type": "string",
                    "description": "Optional search filter for 'list' or lookup query for 'get'"
                },
                "cwd": {
                    "type": "string",
                    "description": "Workspace directory path to execute the job in (defaults to caller's cwd if omitted)"
                }
            })),
            required: Some(vec!["operation".to_string()]),
            description: Some(
                "Schedule and manage periodic background jobs and reminders in Kervan".to_string(),
            ),
        }
    }

    fn prompt(&self) -> String {
        "Schedule and manage periodic background jobs and reminders in Kervan. \
         Use operation 'list' to view scheduled jobs, \
         'get' to inspect a specific job by ID or name, \
         'add' to create a recurring job with name, schedule ('every 30m', 'every 2h', 'daily 09:00', 'weekly mon 09:00'), and prompt, \
         'remove' to delete a job by job_id or name, or \
         'toggle' to enable or disable an existing job by job_id or name. \
         All wall-clock schedules (daily, weekly) run in UTC - state the \
         timezone when telling the operator when a job will fire. Every job \
         needs an existing working directory (defaults to the caller's cwd); \
         daily and weekly windows catch up once if their scheduled time was \
         missed. \
         Unattended queues: a cron prompt can itself start a background Task \
         with an on_completion chain — the durable way to run a multi-step \
         queue, since each cron run is a fresh session with no memory of the \
         last; carry queue state in files (e.g. the todo list), not in the \
         prompt. Cron lifecycles emit cron.run.start/end/skip feed events \
         (skips name the refusal: concurrency cap or missing working \
         directory), and cron turns carry origin=cron in telemetryStats."
            .to_string()
    }

    fn is_read_only(&self, input: &Value) -> bool {
        input
            .get("operation")
            .and_then(|v| v.as_str())
            .map(|op| {
                let op = op.trim();
                op.eq_ignore_ascii_case("list") || op.eq_ignore_ascii_case("get")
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
                message: format!("Modify cron schedule: operation '{}'", op),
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
                    "Missing 'operation' parameter. Supported operations: 'list', 'get', 'add', 'remove', 'toggle'".to_string(),
                )
            })?;
        let operation = raw_operation.trim().to_ascii_lowercase();

        match operation.as_str() {
            "list" => {
                let mut jobs = self.cron.list_jobs().await;
                if let Some(query) = input
                    .get("query")
                    .or_else(|| input.get("name"))
                    .and_then(|v| v.as_str())
                    .map(|s| s.trim())
                    .filter(|s| !s.is_empty())
                {
                    let q = query.to_ascii_lowercase();
                    jobs.retain(|j| {
                        j.id.to_ascii_lowercase().contains(&q)
                            || j.name.to_ascii_lowercase().contains(&q)
                            || j.prompt.to_ascii_lowercase().contains(&q)
                            || j.schedule.to_ascii_lowercase().contains(&q)
                    });
                }
                Ok(ToolResult {
                    data: json!({
                        "count": jobs.len(),
                        "jobs": jobs,
                    }),
                    is_error: false,
                })
            }
            "get" => {
                let query = input
                    .get("job_id")
                    .or_else(|| input.get("id"))
                    .or_else(|| input.get("query"))
                    .or_else(|| input.get("name"))
                    .and_then(|v| v.as_str())
                    .map(|s| s.trim())
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| {
                        ToolError::ExecutionFailed(
                            "Missing 'job_id' or 'query' parameter for operation 'get'.".to_string(),
                        )
                    })?;

                match self.resolve_job(query).await {
                    Ok(job) => Ok(ToolResult {
                        data: json!({
                            "found": true,
                            "job": job,
                        }),
                        is_error: false,
                    }),
                    Err(err) => Err(ToolError::ExecutionFailed(err)),
                }
            }
            "add" => {
                let name = input
                    .get("name")
                    .or_else(|| input.get("job_name"))
                    .and_then(|v| v.as_str())
                    .map(|s| s.trim())
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| {
                        ToolError::ExecutionFailed(
                            "Missing 'name' parameter for operation 'add'.".to_string(),
                        )
                    })?;

                let prompt = input
                    .get("prompt")
                    .or_else(|| input.get("instructions"))
                    .or_else(|| input.get("task"))
                    .or_else(|| input.get("command"))
                    .and_then(|v| v.as_str())
                    .map(|s| s.trim())
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| {
                        ToolError::ExecutionFailed(
                            "Missing 'prompt' parameter for operation 'add'.".to_string(),
                        )
                    })?;

                let schedule = input
                    .get("schedule")
                    .or_else(|| input.get("cron"))
                    .or_else(|| input.get("interval"))
                    .or_else(|| input.get("time"))
                    .and_then(|v| v.as_str())
                    .map(|s| s.trim())
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| {
                        ToolError::ExecutionFailed(
                            "Missing 'schedule' parameter for operation 'add'. Expected format: 'every <duration>', 'daily <HH:MM>', or 'weekly <day> <HH:MM>'.".to_string(),
                        )
                    })?;

                let cwd = input
                    .get("cwd")
                    .or_else(|| input.get("path"))
                    .or_else(|| input.get("project"))
                    .and_then(|v| v.as_str())
                    .map(|s| s.trim())
                    .filter(|s| !s.is_empty())
                    .map(|s| s.to_string())
                    .or_else(|| Some(context.cwd.to_string_lossy().to_string()));

                match self
                    .cron
                    .add_job(name.to_string(), prompt.to_string(), schedule.to_string(), cwd)
                    .await
                {
                    Ok(job) => Ok(ToolResult {
                        data: json!({
                            "created": true,
                            "job_id": job.id,
                            "job": job,
                        }),
                        is_error: false,
                    }),
                    Err(err) => Err(ToolError::ExecutionFailed(format!(
                        "Failed to schedule cron job: {}. Accepted formats: 'every <duration>' (e.g. 'every 30m', 'every 2h'), 'daily <HH:MM>' (e.g. 'daily 09:00'), 'weekly <day> <HH:MM>' (e.g. 'weekly mon 09:00')",
                        err
                    ))),
                }
            }
            "remove" => {
                let raw_id = input
                    .get("job_id")
                    .or_else(|| input.get("id"))
                    .or_else(|| input.get("name"))
                    .and_then(|v| v.as_str())
                    .map(|s| s.trim())
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| {
                        ToolError::ExecutionFailed(
                            "Missing 'job_id' parameter for operation 'remove'.".to_string(),
                        )
                    })?;

                let job = self
                    .resolve_job(raw_id)
                    .await
                    .map_err(ToolError::ExecutionFailed)?;

                if self.cron.remove_job(&job.id).await {
                    Ok(ToolResult {
                        data: json!({
                            "removed": true,
                            "job_id": job.id,
                            "name": job.name,
                        }),
                        is_error: false,
                    })
                } else {
                    Err(ToolError::ExecutionFailed(format!(
                        "No cron job found with ID '{}'. Use CronTool(operation: 'list') to view active jobs.",
                        raw_id
                    )))
                }
            }
            "toggle" => {
                let raw_id = input
                    .get("job_id")
                    .or_else(|| input.get("id"))
                    .or_else(|| input.get("name"))
                    .and_then(|v| v.as_str())
                    .map(|s| s.trim())
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| {
                        ToolError::ExecutionFailed(
                            "Missing 'job_id' parameter for operation 'toggle'.".to_string(),
                        )
                    })?;

                let job = self
                    .resolve_job(raw_id)
                    .await
                    .map_err(ToolError::ExecutionFailed)?;

                match self.cron.toggle_job(&job.id).await {
                    Some(enabled) => Ok(ToolResult {
                        data: json!({
                            "toggled": true,
                            "job_id": job.id,
                            "name": job.name,
                            "enabled": enabled,
                        }),
                        is_error: false,
                    }),
                    None => Err(ToolError::ExecutionFailed(format!(
                        "No cron job found with ID '{}'. Use CronTool(operation: 'list') to view active jobs.",
                        raw_id
                    ))),
                }
            }
            other => Err(ToolError::ExecutionFailed(format!(
                "Unknown operation '{}'. Supported operations: 'list', 'get', 'add', 'remove', 'toggle'",
                other
            ))),
        }
    }
}
