use async_trait::async_trait;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

use super::path_utils::{out_of_cwd_target, resolve_and_validate_path};
use crate::tools::trait_def::*;

/// Maximum number of glob results before truncation
const MAX_GLOB_RESULTS: usize = 1000;

/// GlobTool — searches for files by name pattern using glob syntax.
/// Returns matching file paths relative to the current working directory.
pub struct GlobTool {
    /// Extra directories this tool may search beyond the project cwd —
    /// seeded from `permissions.additional_search_dirs` and grown live by
    /// interactive "Always allow" grants (see [`crate::permissions`]).
    granted_dirs: crate::permissions::GrantedSearchDirs,
}

impl Default for GlobTool {
    fn default() -> Self {
        Self::new()
    }
}

impl GlobTool {
    pub fn new() -> Self {
        Self {
            granted_dirs: crate::permissions::GrantedSearchDirs::default(),
        }
    }

    /// Share the daemon-wide grant list so config seeds and interactive
    /// grants apply to this tool's boundary checks without a restart.
    pub fn with_granted_dirs(granted_dirs: crate::permissions::GrantedSearchDirs) -> Self {
        Self { granted_dirs }
    }
}

#[async_trait]
impl Tool for GlobTool {
    fn name(&self) -> &str {
        "GlobTool"
    }

    fn aliases(&self) -> Vec<&str> {
        vec!["Glob", "FindFiles"]
    }

    fn input_schema(&self) -> JsonSchema {
        JsonSchema {
            schema_type: "object".to_string(),
            properties: Some(json!({
                "pattern": {
                    "type": "string",
                    "description": "Glob pattern (e.g. **/*.rs, src/**/*.ts)"
                },
                "path": {
                    "type": "string",
                    "description": "Root directory to search (defaults to cwd)"
                }
            })),
            required: Some(vec!["pattern".to_string()]),
            description: Some("Search for files by name pattern using glob syntax".to_string()),
        }
    }

    fn is_read_only(&self, _input: &Value) -> bool {
        true
    }

    fn boundary_target(&self, input: &Value, cwd: &Path) -> Option<(BoundaryAccess, PathBuf)> {
        let path = input.get("path")?.as_str()?;
        out_of_cwd_target(path, cwd, BoundaryAccess::Read).map(|t| (BoundaryAccess::Read, t))
    }

    fn with_scoped_grants(
        &self,
        read_grants: crate::permissions::GrantedSearchDirs,
        _write_grants: crate::permissions::GrantedWriteDirs,
    ) -> Option<std::sync::Arc<dyn Tool>> {
        Some(std::sync::Arc::new(GlobTool::with_granted_dirs(
            read_grants,
        )))
    }

    fn is_concurrency_safe(&self, _input: &Value) -> bool {
        true
    }

    fn prompt(&self) -> String {
        "Search for files by name pattern using glob syntax. \
         Returns matching file paths relative to cwd."
            .to_string()
    }

    async fn validate_input(&self, input: &Value, _context: &ToolContext) -> ValidationResult {
        match input.get("pattern").and_then(|v| v.as_str()) {
            Some(p) if !p.is_empty() => ValidationResult::Ok,
            _ => ValidationResult::Invalid {
                message: "Missing or empty 'pattern' field".to_string(),
                code: None,
            },
        }
    }

    async fn call(
        &self,
        input: Value,
        context: &ToolContext,
        _progress: &dyn ProgressSender,
    ) -> Result<ToolResult, ToolError> {
        let pattern = input
            .get("pattern")
            .and_then(|v| v.as_str())
            .ok_or_else(|| ToolError::ExecutionFailed("Missing 'pattern' field".to_string()))?;

        let extra_dirs = self
            .granted_dirs
            .read()
            .map(|dirs| dirs.clone())
            .unwrap_or_default();
        let base = match input.get("path").and_then(|v| v.as_str()) {
            Some(p) => {
                // Boundary refusal = policy, not a malfunction (#1400).
                resolve_and_validate_path(p, &context.cwd, &extra_dirs, BoundaryAccess::Read)
                    .map_err(ToolError::Refused)?
            }
            None => context.cwd.clone(),
        };

        // The walk is syscall-bound (a `canonicalize()` per candidate), and
        // this tool advertises `is_concurrency_safe`, so the executor runs a
        // whole batch of these concurrently on the same runtime. Run it on the
        // blocking pool instead of pinning tokio workers for the walk's
        // duration (issue #634).
        let pattern_owned = pattern.to_string();
        let base_owned = base;
        let cwd_owned = context.cwd.clone();
        let result = offload_blocking(move || {
            glob_search(&pattern_owned, &base_owned, &cwd_owned, MAX_GLOB_RESULTS)
        })
        .await??;

        Ok(ToolResult {
            data: json!({
                "files": result.files,
                "count": result.files.len(),
                "truncated": result.truncated,
            }),
            is_error: false,
        })
    }
}

/// Run a synchronous, syscall-bound closure on tokio's blocking pool.
///
/// Two failure modes have to survive this hop intact: the closure's own
/// `Result` (returned as the inner `Ok`) and a panic inside the closure, which
/// surfaces as a `JoinError` and is mapped to `ToolError::ExecutionFailed`
/// instead of being unwrapped (a panic would otherwise propagate out of the
/// tool call) or silently swallowed (which would report "no matches" for a
/// broken walk).
async fn offload_blocking<T, F>(work: F) -> Result<T, ToolError>
where
    F: FnOnce() -> T + Send + 'static,
    T: Send + 'static,
{
    tokio::task::spawn_blocking(work).await.map_err(|e| {
        let what = if e.is_panic() {
            "panicked"
        } else {
            "was cancelled"
        };
        ToolError::ExecutionFailed(format!("Glob walk {what}: {e}"))
    })
}

/// A result is usable when it lies under `base_dir` and its fully resolved
/// target is still inside an allowed root (`cwd` or the granted base). The
/// `glob` crate follows symlinks, so an in-workspace link is listed while a
/// link that resolves outside the workspace is dropped — the same boundary
/// rule the path validator applies.
fn is_contained_regular_file(path: &Path, base_dir: &Path, cwd: &Path) -> bool {
    let Ok(rel) = path.strip_prefix(base_dir) else {
        return false;
    };
    if rel.as_os_str().is_empty() {
        return false;
    }
    let Ok(resolved) = path.canonicalize() else {
        return false;
    };
    resolved.is_file()
        && crate::tools::builtins::path_utils::is_within_canonical_boundaries(
            &resolved,
            cwd,
            &[base_dir.to_path_buf()],
        )
}

/// Core glob search function exposed for testing.
///
/// Searches for files matching the given glob pattern under `base_dir`,
/// returning paths relative to `cwd`. Results are capped at `max_results`.
pub fn glob_search(
    pattern: &str,
    base_dir: &std::path::Path,
    cwd: &std::path::Path,
    max_results: usize,
) -> Result<GlobResult, ToolError> {
    // Path::join adopts an absolute argument wholesale, so an absolute or
    // `..`-bearing pattern would glob outside the (already validated) base.
    let pattern_path = std::path::Path::new(pattern);
    if pattern_path.is_absolute()
        || pattern_path
            .components()
            .any(|c| c == std::path::Component::ParentDir)
    {
        return Err(ToolError::ExecutionFailed(
            "Glob pattern must be relative and must not contain '..'".to_string(),
        ));
    }

    let full_pattern = base_dir.join(pattern).to_string_lossy().to_string();

    let entries = glob::glob(&full_pattern)
        .map_err(|e| ToolError::ExecutionFailed(format!("Invalid glob pattern: {}", e)))?;

    let mut files: Vec<String> = Vec::new();
    let mut truncated = false;

    for path in entries.flatten() {
        if !is_contained_regular_file(&path, base_dir, cwd) {
            continue;
        }
        if files.len() >= max_results {
            truncated = true;
            break;
        }
        let relative = path
            .strip_prefix(cwd)
            .unwrap_or(&path)
            .to_string_lossy()
            .to_string();
        files.push(relative);
    }

    Ok(GlobResult { files, truncated })
}

/// Result of a glob search operation.
#[derive(Debug)]
pub struct GlobResult {
    pub files: Vec<String>,
    pub truncated: bool,
}

#[cfg(test)]
#[path = "glob_tool_tests.rs"]
mod glob_tool_tests;

#[cfg(test)]
#[path = "glob_tool_call_tests.rs"]
mod call_tests;

#[cfg(test)]
#[path = "glob_search_tests.rs"]
mod search_tests;
