use serde_json::{json, Value};
use std::path::Path;

/// Handle GitStatus request using engine's git_info.
pub fn handle_git_status(cwd: &Path) -> Result<Value, String> {
    match crate::engine::git_info::get_git_info(cwd) {
        Some(info) => Ok(json!({
            "branch": info.branch,
            "has_changes": info.has_changes,
            "staged_files": info.staged_files,
            "modified_files": info.modified_files,
            "untracked_files": info.untracked_files,
        })),
        None => Err("Not a git repository".to_string()),
    }
}
