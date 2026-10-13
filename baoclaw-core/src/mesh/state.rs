//! Global mesh state directory resolution and legacy migration (Issue #97).
//!
//! Mesh state files (`mesh_identity.json`, `mesh_peers.json`) resolve under a global,
//! user-owned location (`~/.baoclaw/` or `config.mesh.state_dir`), never cwd-relative.
//! Legacy files found in `<cwd>/.baoclaw/` or `<home_workspace>/.baoclaw/` are migrated
//! atomically on first startup if the global location has no state.

use crate::config::MeshConfig;
use std::fs;
use std::io;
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

/// Atomically copy/migrate a file if target does not exist.
fn migrate_single_file(source: &Path, target: &Path, mode: u32) -> io::Result<bool> {
    if !source.is_file() || target.exists() {
        return Ok(false);
    }

    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(parent, fs::Permissions::from_mode(0o700));
        }
    }

    let tmp_path = target.with_extension(format!("tmp.{}", std::process::id()));
    let content = fs::read(source)?;
    fs::write(&tmp_path, content)?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&tmp_path, fs::Permissions::from_mode(mode));
    }

    fs::rename(&tmp_path, target)?;
    Ok(true)
}

/// Migrates legacy mesh state files into the canonical `target_dir` if the target
/// has no existing identity state.
///
/// Looks for legacy state in:
/// 1. `<legacy_cwd>/.baoclaw/`
/// 2. `<home_workspace>/.baoclaw/` (i.e. `~/.baoclaw/workspace/.baoclaw/`)
pub fn migrate_legacy_mesh_state(target_dir: &Path, legacy_cwd: &Path) {
    let legacy_workspace =
        crate::engine::session_persistence::default_home_workspace_dir_in(target_dir)
            .join(".baoclaw");
    migrate_legacy_mesh_state_with_candidates(
        target_dir,
        &[legacy_cwd.join(".baoclaw"), legacy_workspace],
    );
}

/// Hermetic helper migrating from candidate directories.
pub fn migrate_legacy_mesh_state_with_candidates(target_dir: &Path, candidates: &[PathBuf]) {
    let (target_id, target_peers) = mesh_state_paths(target_dir);
    if target_id.exists() {
        return;
    }

    for candidate in candidates {
        if !candidate.is_dir() {
            continue;
        }

        let legacy_id = candidate.join("mesh_identity.json");
        let legacy_peers = candidate.join("mesh_peers.json");

        if legacy_id.is_file() {
            match migrate_single_file(&legacy_id, &target_id, 0o600) {
                Ok(true) => {
                    eprintln!(
                        "[mesh] Migrated legacy node identity from {} to {}",
                        legacy_id.display(),
                        target_id.display()
                    );
                }
                Ok(false) => {}
                Err(e) => {
                    eprintln!(
                        "[mesh] WARNING: failed to migrate legacy identity from {}: {}",
                        legacy_id.display(),
                        e
                    );
                }
            }

            if legacy_peers.is_file() {
                match migrate_single_file(&legacy_peers, &target_peers, 0o600) {
                    Ok(true) => {
                        eprintln!(
                            "[mesh] Migrated legacy peer registry from {} to {}",
                            legacy_peers.display(),
                            target_peers.display()
                        );
                    }
                    Ok(false) => {}
                    Err(e) => {
                        eprintln!(
                            "[mesh] WARNING: failed to migrate legacy peer registry from {}: {}",
                            legacy_peers.display(),
                            e
                        );
                    }
                }
            }
            break;
        }
    }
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
    fn test_migrate_legacy_mesh_state_moves_identity_and_peers() {
        let legacy_dir = TempDir::new().unwrap();
        let legacy_dot = legacy_dir.path().join(".baoclaw");
        fs::create_dir_all(&legacy_dot).unwrap();
        fs::write(
            legacy_dot.join("mesh_identity.json"),
            b"{\"id\":\"legacy-id\"}",
        )
        .unwrap();
        fs::write(legacy_dot.join("mesh_peers.json"), b"{\"peers\":[]}").unwrap();

        let global_dir = TempDir::new().unwrap();
        migrate_legacy_mesh_state_with_candidates(
            global_dir.path(),
            std::slice::from_ref(&legacy_dot),
        );

        let (target_id, target_peers) = mesh_state_paths(global_dir.path());
        assert!(target_id.exists());
        assert!(target_peers.exists());
        assert_eq!(
            fs::read_to_string(&target_id).unwrap(),
            "{\"id\":\"legacy-id\"}"
        );
        assert_eq!(fs::read_to_string(&target_peers).unwrap(), "{\"peers\":[]}");
    }

    #[test]
    fn test_migrate_legacy_does_not_overwrite_existing_target() {
        let legacy_dir = TempDir::new().unwrap();
        let legacy_dot = legacy_dir.path().join(".baoclaw");
        fs::create_dir_all(&legacy_dot).unwrap();
        fs::write(
            legacy_dot.join("mesh_identity.json"),
            b"{\"id\":\"legacy\"}",
        )
        .unwrap();

        let global_dir = TempDir::new().unwrap();
        let (target_id, _) = mesh_state_paths(global_dir.path());
        fs::write(&target_id, b"{\"id\":\"existing-global\"}").unwrap();

        migrate_legacy_mesh_state_with_candidates(global_dir.path(), &[legacy_dot]);

        assert_eq!(
            fs::read_to_string(&target_id).unwrap(),
            "{\"id\":\"existing-global\"}"
        );
    }
}
