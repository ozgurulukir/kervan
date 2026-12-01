//! Global mesh state directory resolution (Issue #97).
//!
//! Mesh state files (`mesh_identity.json`, `mesh_peers.json`) resolve under a global,
//! user-owned location (`~/.kervan/` or `config.mesh.state_dir`), never cwd-relative.
//! Legacy migration lives in [`super::legacy_state`].

use crate::config::MeshConfig;
use std::path::{Path, PathBuf};

/// Resolves the canonical mesh state directory.
///
/// Priority:
/// 1. `config.mesh.state_dir` (if specified and non-empty)
/// 2. the state root (`$KERVAN_HOME`, else `~/.kervan`), or the **empty
///    sentinel** when no state root resolves — never a cwd-relative directory
///    (#669)
pub fn resolve_mesh_state_dir(config: Option<&MeshConfig>) -> PathBuf {
    let default_base = crate::brand::home_opt().unwrap_or_default();
    resolve_mesh_state_dir_in(config, &default_base)
}

/// Hermetic variant of [`resolve_mesh_state_dir`] taking an explicit default base directory.
///
/// A configured `state_dir` is honored ONLY when absolute (Issue #94 bug class:
/// a relative value would silently make mesh state depend on the daemon's
/// launch directory). Relative values are rejected with a loud warning and the
/// default base directory is used instead — never resolved against the cwd.
pub fn resolve_mesh_state_dir_in(config: Option<&MeshConfig>, default_base: &Path) -> PathBuf {
    if let Some(explicit) = config.and_then(|c| c.state_dir.as_deref()) {
        let trimmed = explicit.trim();
        if !trimmed.is_empty() {
            let candidate = PathBuf::from(trimmed);
            if candidate.is_absolute() {
                return candidate;
            }
            crate::log_lifecycle!(
                warn,
                "[mesh-state] Warning: mesh.state_dir '{}' is relative — refusing cwd-relative \
                 resolution (issue #94 bug class); falling back to default home dir {}",
                trimmed,
                default_base.display()
            );
            return default_base.to_path_buf();
        }
    }
    default_base.to_path_buf()
}

/// Returns the `(identity_path, peers_path)` pair under `state_dir`.
pub fn mesh_state_paths(state_dir: &Path) -> (PathBuf, PathBuf) {
    if state_dir.as_os_str().is_empty() {
        // No state root: empty sentinels, so the identity load finds nothing
        // and creating one fails, instead of writing `./mesh_identity.json`
        // into whatever directory the daemon happens to be launched from (#669).
        return (PathBuf::new(), PathBuf::new());
    }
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

    #[test]
    fn test_resolve_mesh_state_dir_relative_config_falls_back_to_default() {
        // Issue #94 bug class: a relative `mesh.state_dir` used to resolve
        // against the daemon cwd. It must fall back to the default home dir
        // instead (never cwd-relative).
        let default_dir = TempDir::new().unwrap();
        let cfg_relative = MeshConfig {
            state_dir: Some("mesh-state".to_string()),
            ..Default::default()
        };
        let resolved = resolve_mesh_state_dir_in(Some(&cfg_relative), default_dir.path());
        assert_eq!(resolved, default_dir.path());
        assert!(resolved.is_absolute());

        // The public resolver delegates to the same guard: relative config
        // must equal the default kervan home dir (issue #94 bug class).
        let resolved_public = resolve_mesh_state_dir(Some(&cfg_relative));
        assert_eq!(
            resolved_public,
            crate::brand::home_opt().unwrap_or_default()
        );
    }

    #[test]
    fn test_resolve_mesh_state_dir_absolute_config_is_respected() {
        let default_dir = TempDir::new().unwrap();
        let explicit_dir = TempDir::new().unwrap();
        let cfg_absolute = MeshConfig {
            state_dir: Some(explicit_dir.path().to_string_lossy().to_string()),
            ..Default::default()
        };
        let resolved = resolve_mesh_state_dir_in(Some(&cfg_absolute), default_dir.path());
        assert_eq!(resolved, explicit_dir.path());
    }

    #[test]
    fn test_resolve_mesh_state_dir_blank_config_falls_back_to_default() {
        let default_dir = TempDir::new().unwrap();
        for blank in ["", "   "] {
            let cfg_blank = MeshConfig {
                state_dir: Some(blank.to_string()),
                ..Default::default()
            };
            let resolved = resolve_mesh_state_dir_in(Some(&cfg_blank), default_dir.path());
            assert_eq!(resolved, default_dir.path());
        }
    }
}
