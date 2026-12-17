//! Working-directory containment for background tasks (#1194). The child
//! engine inherits a full toolkit, so a model-supplied `cwd`/`path`/`project`
//! must never retarget it outside the calling workspace.

use crate::mesh::extraction::canonicalize_existing_prefix;
use serde_json::Value;
use std::path::PathBuf;

use crate::tools::trait_def::ToolContext;

use super::path_utils::{is_within_boundaries, normalize_path};

/// Resolve the requested task cwd and refuse anything outside the caller's
/// workspace. Both the candidate and the root are canonicalized (symlinks
/// included) before the boundary test, so `../`, absolute outside paths and
/// in-workspace symlinks to outside directories all fail closed. Both the
/// interactive prompt and the headless `call` path use this one helper.
pub(crate) fn resolve_task_cwd(input: &Value, context: &ToolContext) -> Result<PathBuf, String> {
    let supplied = input
        .get("cwd")
        .or_else(|| input.get("path"))
        .or_else(|| input.get("project"))
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let candidate = match supplied {
        Some(s) => {
            let p = PathBuf::from(s);
            if p.is_relative() {
                context.cwd.join(p)
            } else {
                p
            }
        }
        None => context.cwd.clone(),
    };
    let resolved = canonicalize_existing_prefix(&normalize_path(&candidate));
    let root = canonicalize_existing_prefix(&context.cwd);
    if !is_within_boundaries(&resolved, &root, &[]) {
        return Err(format!(
            "Task working directory '{}' resolves to '{}' outside the allowed workspace '{}'. Use a path inside the calling workspace.",
            supplied.unwrap_or("(default)"),
            resolved.display(),
            root.display()
        ));
    }
    Ok(resolved)
}

#[cfg(all(test, unix))]
#[path = "task_tool_path_tests.rs"]
mod tests;
