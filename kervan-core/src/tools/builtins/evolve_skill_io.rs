//! Skill-directory preparation (#1194), split out to keep `evolve_tool.rs`
//! within the file-length ratchet.

use crate::tools::trait_def::ToolError;
use std::path::Path;

/// Create a skill/export directory, propagating failures instead of silently
/// writing into a missing directory.
pub(crate) async fn prepare_skill_dir(dir: &Path) -> Result<(), ToolError> {
    tokio::fs::create_dir_all(dir).await.map_err(|e| {
        ToolError::ExecutionFailed(format!(
            "Failed to prepare skill directory '{}': {}",
            dir.display(),
            e
        ))
    })
}
