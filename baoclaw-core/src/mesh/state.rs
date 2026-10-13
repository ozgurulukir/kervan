//! Global mesh state directory resolution (Issue #97).
//!
//! Mesh state files (`mesh_identity.json`, `mesh_peers.json`) resolve under a global,
//! user-owned location (`~/.baoclaw/` or `config.mesh.state_dir`), never cwd-relative.
//! Legacy migration lives in [`super::legacy_state`].

use crate::config::MeshConfig;
use std::path::{Path, PathBuf};

/// Resolves the canonical mesh state directory.
///
/// Priority:
/// 1. `config.mesh.state_dir` (if specified and non-empty)
/// 2. `crate::engine::session_persistence::default_baoclaw_home_dir()` (`~/.baoclaw/` or `$BAOCLAW_HOME`)
pub fn resolve_mesh_state_dir(config: Option<&MeshConfig>) -> PathBuf {
    if let Some(explicit) = config.and_then(|c| c.state_dir.as_deref()) {
        let trimmed = explicit.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    crate::engine::session_persistence::default_baoclaw_home_dir()
}

/// Hermetic variant of [`resolve_mesh_state_dir`] taking an explicit default base directory.
pub fn resolve_mesh_state_dir_in(config: Option<&MeshConfig>, default_base: &Path) -> PathBuf {
    if let Some(explicit) = config.and_then(|c| c.state_dir.as_deref()) {
        let trimmed = explicit.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    default_base.to_path_buf()
}

/// Returns the `(identity_path, peers_path)` pair under `state_dir`.
pub fn mesh_state_paths(state_dir: &Path) -> (PathBuf, PathBuf) {
    (
        state_dir.join("mesh_identity.json"),
        state_dir.join("mesh_peers.json"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn test_resolve_mesh_state_dir_explicit_and_default() {
        let default_dir = TempDir::new().unwrap();
        let cfg_none = MeshConfig::default();
        let resolved_default = resolve_mesh_state_dir_in(Some(&cfg_none), default_dir.path());
        assert_eq!(resolved_default, default_dir.path());

        let explicit_dir = TempDir::new().unwrap();
        let cfg_explicit = MeshConfig {
            state_dir: Some(explicit_dir.path().to_string_lossy().to_string()),
            ..Default::default()
        };
        let resolved_explicit = resolve_mesh_state_dir_in(Some(&cfg_explicit), default_dir.path());
        assert_eq!(resolved_explicit, explicit_dir.path());
    }
}
