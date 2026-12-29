use async_trait::async_trait;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

use crate::tools::trait_def::*;

use super::backup::backup_file_before_write;
use super::path_utils::{out_of_cwd_target, resolve_and_validate_path};

const MAX_FILE_BYTES: u64 = 10 * 1024 * 1024;

/// FileEditTool - finds and replaces a unique string in a file
pub struct FileEditTool {
    additional_dirs: Vec<PathBuf>,
    /// Live out-of-cwd write grants (config seed + interactive approvals);
    /// consulted on every call so grants apply without a restart. The write
    /// twin of Glob/Grep's granted-dirs sharing.
    granted_dirs: Option<crate::permissions::GrantedWriteDirs>,
}

impl FileEditTool {
    pub fn new(additional_dirs: Vec<PathBuf>) -> Self {
        Self {
            additional_dirs,
            granted_dirs: None,
        }
    }

    /// Builder: share the daemon-wide granted-write-dirs list so interactive
    /// out-of-cwd write grants apply to later calls without a restart.
    pub fn with_granted_dirs(mut self, granted_dirs: crate::permissions::GrantedWriteDirs) -> Self {
        self.granted_dirs = Some(granted_dirs);
        self
    }
}

#[async_trait]
impl Tool for FileEditTool {
    fn name(&self) -> &str {
        "FileEdit"
    }

    fn aliases(&self) -> Vec<&str> {
        vec!["Edit"]
    }

    fn input_schema(&self) -> JsonSchema {
        JsonSchema {
            schema_type: "object".to_string(),
            properties: Some(json!({
                "file_path": {
                    "type": "string",
                    "description": "The path to the file to edit"
                },
                "old_string": {
                    "type": "string",
                    "description": "The string to find and replace (must appear exactly once)"
                },
                "new_string": {
                    "type": "string",
                    "description": "The replacement string"
                }
            })),
            required: Some(vec![
                "file_path".to_string(),
                "old_string".to_string(),
                "new_string".to_string(),
            ]),
            description: Some("Find and replace a unique string in a file".to_string()),
        }
    }

    fn is_read_only(&self, _input: &Value) -> bool {
        false
    }

    fn boundary_target(&self, input: &Value, cwd: &Path) -> Option<(BoundaryAccess, PathBuf)> {
        let path = input.get("file_path")?.as_str()?;
        out_of_cwd_target(path, cwd, BoundaryAccess::Write).map(|t| (BoundaryAccess::Write, t))
    }

    fn is_builtin_write_path_tool(&self) -> bool {
        true
    }

    fn with_scoped_grants(
        &self,
        _read_grants: crate::permissions::GrantedSearchDirs,
        write_grants: crate::permissions::GrantedWriteDirs,
    ) -> Option<std::sync::Arc<dyn Tool>> {
        Some(std::sync::Arc::new(
            FileEditTool::new(vec![]).with_granted_dirs(write_grants),
        ))
    }

    fn is_concurrency_safe(&self, _input: &Value) -> bool {
        false
    }

    fn prompt(&self) -> String {
        "Edit a file by finding and replacing a specific string. The old_string must appear exactly once in the file.".to_string()
    }

    async fn validate_input(&self, input: &Value, _context: &ToolContext) -> ValidationResult {
        let has_path = input
            .get("file_path")
            .and_then(|v| v.as_str())
            .is_some_and(|s| !s.is_empty());
        let has_old = input
            .get("old_string")
            .and_then(|v| v.as_str())
            .is_some_and(|s| !s.is_empty());
        let has_new = input.get("new_string").and_then(|v| v.as_str()).is_some();

        if !has_path {
            return ValidationResult::Invalid {
                message: "Missing or empty 'file_path' field".to_string(),
                code: None,
            };
        }
        if !has_old {
            return ValidationResult::Invalid {
                message: "Missing or empty 'old_string' field (to create a new file, use FileWrite instead)".to_string(),
                code: None,
            };
        }
        if !has_new {
            return ValidationResult::Invalid {
                message: "Missing 'new_string' field".to_string(),
                code: None,
            };
        }
        ValidationResult::Ok
    }

    async fn call(
        &self,
        input: Value,
        context: &ToolContext,
        _progress: &dyn ProgressSender,
    ) -> Result<ToolResult, ToolError> {
        let file_path_str = input
            .get("file_path")
            .and_then(|v| v.as_str())
            .ok_or_else(|| ToolError::ExecutionFailed("Missing 'file_path' field".to_string()))?;

        let old_string = input
            .get("old_string")
            .and_then(|v| v.as_str())
            .ok_or_else(|| ToolError::ExecutionFailed("Missing 'old_string' field".to_string()))?;

        let new_string = input
            .get("new_string")
            .and_then(|v| v.as_str())
            .ok_or_else(|| ToolError::ExecutionFailed("Missing 'new_string' field".to_string()))?;

        let mut extra_dirs = self.additional_dirs.clone();
        if let Some(granted) = &self.granted_dirs {
            if let Ok(dirs) = granted.read() {
                extra_dirs.extend(dirs.iter().cloned());
            }
        }
        // A boundary refusal is policy, not a malfunction: `Refused` keeps
        // it out of tool-health failure accounting (#1400). The check stays
        // in `call` (not `validate_input`) so it runs after any interactive
        // one-shot grant has been pushed into `granted_dirs`.
        let resolved = resolve_and_validate_path(
            file_path_str,
            &context.cwd,
            &extra_dirs,
            BoundaryAccess::Write,
        )
        .map_err(ToolError::Refused)?;
        let size = tokio::fs::metadata(&resolved)
            .await
            .map_err(|e| ToolError::ExecutionFailed(format!("Failed to inspect file: {}", e)))?
            .len();
        if size > MAX_FILE_BYTES {
            return Err(ToolError::ExecutionFailed(format!(
                "File exceeds the {} byte safety limit",
                MAX_FILE_BYTES
            )));
        }

        // Backup existing file before editing
        if let Err(e) = backup_file_before_write(&resolved, &context.cwd).await {
            crate::log_lifecycle!(warn, "Warning: failed to backup file: {}", e);
        }

        let content = tokio::fs::read_to_string(&resolved)
            .await
            .map_err(|e| ToolError::ExecutionFailed(format!("Failed to read file: {}", e)))?;

        // Count occurrences
        let count = content.matches(old_string).count();

        if count == 0 {
            return Ok(ToolResult {
                data: json!({
                    "error": "old_string not found in file",
                    "file_path": resolved.to_string_lossy(),
                }),
                is_error: true,
            });
        }

        if count > 1 {
            return Ok(ToolResult {
                data: json!({
                    "error": format!("old_string found {} times, expected exactly 1", count),
                    "file_path": resolved.to_string_lossy(),
                }),
                is_error: true,
            });
        }

        let new_content = content.replacen(old_string, new_string, 1);

        // Atomic write: temp file + rename via fs_atomic, so an interrupt
        // between truncate and completion can never destroy the original.
        crate::fs_atomic::write_atomic_async(resolved.clone(), new_content.into_bytes())
            .await
            .map_err(|e| ToolError::ExecutionFailed(format!("Failed to write file: {}", e)))?;

        Ok(ToolResult {
            data: json!({
                "file_path": resolved.to_string_lossy(),
                "old_string": old_string,
                "new_string": new_string,
            }),
            is_error: false,
        })
    }
}
