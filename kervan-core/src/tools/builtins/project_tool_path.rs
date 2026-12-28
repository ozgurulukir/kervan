//! Canonical path resolution for `ProjectTool(operation: "register")` (#1436).
//!
//! Mirrors `projectsNew`: expand `~`, join relative paths against the session
//! cwd, and require an existing directory before the registry stores anything.

use std::path::{Path, PathBuf};

pub(super) async fn canonicalize_register_path(
    raw: &str,
    session_cwd: &Path,
) -> Result<PathBuf, String> {
    let expanded = if raw == "~" || raw.starts_with("~/") || raw.starts_with("~\\") {
        let home = crate::brand::user_home_opt().ok_or_else(|| {
            format!("Cannot register project '{raw}': home directory is unavailable")
        })?;
        let rest = raw
            .strip_prefix('~')
            .unwrap_or(raw)
            .trim_start_matches(['/', '\\']);
        home.join(rest)
    } else if Path::new(raw).is_relative() {
        session_cwd.join(raw)
    } else {
        PathBuf::from(raw)
    };

    let metadata = tokio::fs::metadata(&expanded).await.map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            format!(
                "Cannot register project '{raw}': directory does not exist ({})",
                expanded.display()
            )
        } else {
            format!(
                "Cannot register project '{raw}': cannot access '{}' ({e})",
                expanded.display()
            )
        }
    })?;
    if !metadata.is_dir() {
        return Err(format!(
            "Cannot register project '{raw}': path is not a directory ({})",
            expanded.display()
        ));
    }
    tokio::fs::canonicalize(&expanded)
        .await
        .map(crate::platform::canonical::simplify_verbatim_prefix)
        .map_err(|e| {
            format!(
                "Cannot register project '{raw}': cannot resolve '{}' ({e})",
                expanded.display()
            )
        })
}
