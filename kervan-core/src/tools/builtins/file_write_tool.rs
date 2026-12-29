use async_trait::async_trait;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

use crate::tools::trait_def::*;

use super::backup::backup_file_before_write;
use super::path_utils::{out_of_cwd_target, resolve_and_validate_path};

const MAX_FILE_BYTES: usize = 10 * 1024 * 1024;

/// FileWriteTool - writes content to a file, creating parent dirs if needed
pub struct FileWriteTool {
    additional_dirs: Vec<PathBuf>,
    /// Live out-of-cwd write grants (config seed + interactive approvals);
    /// consulted on every call so grants apply without a restart. The write
    /// twin of Glob/Grep's granted-dirs sharing.
    granted_dirs: Option<crate::permissions::GrantedWriteDirs>,
}

impl FileWriteTool {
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
impl Tool for FileWriteTool {
    fn name(&self) -> &str {
        "FileWrite"
    }

    fn aliases(&self) -> Vec<&str> {
        vec!["Write"]
    }

    fn input_schema(&self) -> JsonSchema {
        JsonSchema {
            schema_type: "object".to_string(),
            properties: Some(json!({
                "file_path": {
                    "type": "string",
                    "description": "The path to the file to write"
                },
                "content": {
                    "type": "string",
                    "description": "The content to write to the file"
                }
            })),
            required: Some(vec!["file_path".to_string(), "content".to_string()]),
            description: Some("Write content to a file".to_string()),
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
            FileWriteTool::new(vec![]).with_granted_dirs(write_grants),
        ))
    }

    fn is_concurrency_safe(&self, _input: &Value) -> bool {
        false
    }

    fn prompt(&self) -> String {
        "Write content to a file. Creates parent directories if they don't exist.".to_string()
    }

    async fn validate_input(&self, input: &Value, _context: &ToolContext) -> ValidationResult {
        let has_path = input
            .get("file_path")
            .and_then(|v| v.as_str())
            .is_some_and(|s| !s.is_empty());
        let has_content = input.get("content").and_then(|v| v.as_str()).is_some();

        if !has_path {
            return ValidationResult::Invalid {
                message: "Missing or empty 'file_path' field".to_string(),
                code: None,
            };
        }
        if !has_content {
            return ValidationResult::Invalid {
                message: "Missing 'content' field".to_string(),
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

        let content = input
            .get("content")
            .and_then(|v| v.as_str())
            .ok_or_else(|| ToolError::ExecutionFailed("Missing 'content' field".to_string()))?;
        if content.len() > MAX_FILE_BYTES {
            return Err(ToolError::ExecutionFailed(format!(
                "Content exceeds the {} byte safety limit",
                MAX_FILE_BYTES
            )));
        }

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

        // Backup existing file before overwriting
        if let Err(e) = backup_file_before_write(&resolved, &context.cwd).await {
            crate::log_lifecycle!(warn, "Warning: failed to backup file: {}", e);
        }

        // Atomic write: temp file + rename via fs_atomic (creates parent
        // directories itself), so an interrupt never leaves a truncated file.
        crate::fs_atomic::write_atomic_async(resolved.clone(), content.as_bytes().to_vec())
            .await
            .map_err(|e| ToolError::ExecutionFailed(format!("Failed to write file: {}", e)))?;

        Ok(ToolResult {
            data: json!({
                "file_path": resolved.to_string_lossy(),
                "bytes_written": content.len(),
            }),
            is_error: false,
        })
    }
}
