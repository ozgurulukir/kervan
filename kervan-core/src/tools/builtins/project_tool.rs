use async_trait::async_trait;
use serde_json::{json, Value};
use std::sync::Arc;

use super::project_tool_path::canonicalize_register_path;
use crate::engine::projects::ProjectRegistry;
use crate::tools::trait_def::*;

/// Built-in tool for discovering, querying, and registering multi-workspace
/// projects in Kervan.
///
/// Exposes the daemon's persistent [`ProjectRegistry`] (`~/.kervan/projects.json`)
/// to autonomous AI agents so they can locate project repositories, discover project IDs
/// before dispatching multi-agent teams via `TeamTool`, and register new workspaces.
pub struct ProjectTool {
    registry: Arc<ProjectRegistry>,
}

impl Default for ProjectTool {
    fn default() -> Self {
        Self::new(Arc::new(ProjectRegistry::new()))
    }
}

impl ProjectTool {
    pub fn new(registry: Arc<ProjectRegistry>) -> Self {
        Self { registry }
    }
}

#[async_trait]
impl Tool for ProjectTool {
    fn name(&self) -> &str {
        "ProjectTool"
    }

    fn permission_field(&self) -> Option<&str> {
        Some("operation")
    }

    fn aliases(&self) -> Vec<&str> {
        vec!["projects", "workspace", "ProjectListTool"]
    }

    fn input_schema(&self) -> JsonSchema {
        JsonSchema {
            schema_type: "object".to_string(),
            properties: Some(json!({
                "operation": {
                    "type": "string",
                    "enum": ["list", "get", "register", "update", "remove"],
                    "description": "Project operation: 'list' (all projects), 'get' (lookup by query), 'register' (add an existing workspace directory; canonicalized and deduplicated), 'update' (edit description), 'remove' (unregister by id; never deletes the directory)"
                },
                "query": {
                    "type": "string",
                    "description": "Search term for 'get' operation: ID prefix, directory basename, exact path, or description substring"
                },
                "cwd": {
                    "type": "string",
                    "description": "Existing workspace directory for 'register' (absolute, relative to session cwd, or ~-prefixed; canonicalized and deduplicated; defaults to current session cwd if omitted)"
                },
                "description": {
                    "type": "string",
                    "description": "Project description for 'register' or 'update'"
                },
                "project_id": {
                    "type": "string",
                    "description": "The project ID or prefix (required for 'update' and 'remove')"
                }
            })),
            required: Some(vec!["operation".to_string()]),
            description: Some(
                "Discover, list, and register multi-workspace projects in Kervan".to_string(),
            ),
        }
    }

    fn prompt(&self) -> String {
        "Discover, query, and register multi-workspace projects in Kervan. \
         Use operation 'list' to view all registered workspaces and repositories, \
         'get' to find a project by ID, path, directory name, or description, \
          'register' to add an existing project workspace directory (canonicalized, ~ and relative paths resolved, duplicates rejected), 'update' to edit a project's description, or 'remove' to unregister a project by id (state only — the directory is never deleted). \
          'remove' fails closed while the project has a running team. \
          Always use ProjectTool to discover project IDs or paths before dispatching cross-project teams via TeamTool."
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
                message: format!("Modify project workspace registry: operation '{}'", op),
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
                    "Missing 'operation' parameter. Supported operations: 'list', 'get', 'register', 'update', 'remove'".to_string(),
                )
            })?;
        let operation = raw_operation.trim().to_ascii_lowercase();

        match operation.as_str() {
            "list" => {
                let projects = self.registry.list().await;
                Ok(ToolResult {
                    data: json!({
                        "count": projects.len(),
                        "projects": projects,
                    }),
                    is_error: false,
                })
            }
            "get" => {
                let query = input
                    .get("query")
                    .or_else(|| input.get("project"))
                    .or_else(|| input.get("name"))
                    .or_else(|| input.get("id"))
                    .and_then(|v| v.as_str())
                    .map(|s| s.trim())
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| {
                        ToolError::ExecutionFailed(
                            "Missing 'query' parameter for operation 'get'. Please specify a project ID prefix, path, folder name, or description.".to_string(),
                        )
                    })?;

                match self.registry.find_project(query).await {
                    Ok(entry) => Ok(ToolResult {
                        data: json!({
                            "found": true,
                            "project": entry,
                        }),
                        is_error: false,
                    }),
                    Err(err) => Err(ToolError::ExecutionFailed(err)),
                }
            }
            "register" => {
                let raw_cwd = input
                    .get("cwd")
                    .or_else(|| input.get("path"))
                    .and_then(|v| v.as_str())
                    .map(|s| s.trim())
                    .filter(|s| !s.is_empty())
                    .map(|s| s.to_string())
                    .unwrap_or_else(|| context.cwd.to_string_lossy().to_string());

                let cwd = canonicalize_register_path(&raw_cwd, &context.cwd)
                    .await
                    .map_err(ToolError::ExecutionFailed)?
                    .to_string_lossy()
                    .into_owned();

                let description = input
                    .get("description")
                    .or_else(|| input.get("desc"))
                    .or_else(|| input.get("name"))
                    .and_then(|v| v.as_str())
                    .map(|s| s.trim())
                    .filter(|s| !s.is_empty())
                    .map(|s| s.to_string())
                    .unwrap_or_else(|| {
                        std::path::Path::new(&cwd)
                            .file_name()
                            .map(|n| n.to_string_lossy().to_string())
                            .unwrap_or_else(|| cwd.clone())
                    });

                match self.registry.register_canonical(cwd, description).await {
                    Ok(entry) => Ok(ToolResult {
                        data: json!({
                            "registered": true,
                            "project": entry,
                        }),
                        is_error: false,
                    }),
                    Err(err) => Err(ToolError::ExecutionFailed(err)),
                }
            }
            "update" => {
                let project_id = input
                    .get("project_id")
                    .or_else(|| input.get("id"))
                    .or_else(|| input.get("project"))
                    .and_then(|v| v.as_str())
                    .map(|s| s.trim())
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| {
                        ToolError::ExecutionFailed(
                            "Missing 'project_id' parameter for operation 'update'.".to_string(),
                        )
                    })?;

                let description = input
                    .get("description")
                    .or_else(|| input.get("desc"))
                    .and_then(|v| v.as_str())
                    .map(|s| s.trim())
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| {
                        ToolError::ExecutionFailed(
                            "Missing 'description' parameter for operation 'update'.".to_string(),
                        )
                    })?;

                match self
                    .registry
                    .update_description(project_id, description.to_string())
                    .await
                {
                    Ok(()) => Ok(ToolResult {
                        data: json!({
                            "updated": true,
                            "project_id": project_id,
                            "description": description,
                        }),
                        is_error: false,
                    }),
                    Err(err) => Err(ToolError::ExecutionFailed(err)),
                }
            }
            "remove" => {
                let project_id = input
                    .get("project_id")
                    .or_else(|| input.get("id"))
                    .or_else(|| input.get("project"))
                    .and_then(|v| v.as_str())
                    .map(|s| s.trim())
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| {
                        ToolError::ExecutionFailed(
                            "Missing 'project_id' parameter for operation 'remove'.".to_string(),
                        )
                    })?;

                let project = self
                    .registry
                    .find_project(project_id)
                    .await
                    .map_err(ToolError::ExecutionFailed)?;

                // The active-team guard lives in `ProjectRegistry::remove`, so
                // the tool and the IPC surface cannot disagree about it.
                match self.registry.remove(&project.id).await {
                    Ok(removed) => Ok(ToolResult {
                        data: json!({
                            "removed": true,
                            "project": removed,
                        }),
                        is_error: false,
                    }),
                    Err(err) => Err(ToolError::ExecutionFailed(err)),
                }
            }
            other => Err(ToolError::ExecutionFailed(format!(
                "Unknown operation '{}'. Supported operations: 'list', 'get', 'register', 'update', 'remove'",
                other
            ))),
        }
    }
}
