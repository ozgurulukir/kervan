//! Sandbox configuration types.
//!
//! Holds sandbox settings so `tools` can reference them without depending on
//! the `engine` domain. The behavioral impls (command building, backend detection)
//! live in `engine::sandbox` as a split inherent impl.

use serde::{Deserialize, Serialize};
use std::path::Path;

/// Sandbox backend type.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum SandboxBackend {
    /// No sandbox — direct execution (for trusted environments).
    None,
    /// Bubblewrap (bwrap) — lightweight Linux namespace sandbox.
    Bubblewrap,
    /// Docker container isolation.
    Docker { image: String },
}

/// Configuration for sandbox execution.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SandboxConfig {
    /// Which backend to use.
    pub backend: SandboxBackend,
    /// Directories to mount read-write into the sandbox.
    pub rw_mounts: Vec<String>,
    /// Directories to mount read-only into the sandbox.
    pub ro_mounts: Vec<String>,
    /// Environment variables to pass through.
    pub env_passthrough: Vec<String>,
    /// Network access allowed.
    pub allow_network: bool,
    /// Memory limit in MB (0 = unlimited).
    pub memory_limit_mb: u32,
    /// CPU time limit in seconds (0 = unlimited).
    pub cpu_time_limit_secs: u32,
    /// Working directory inside sandbox.
    pub workdir: Option<String>,
}

/// Narrow the mounts a sandboxed shell receives (#1181): the working
/// directory is already RW (the caller pushes it), and the backends give
/// the shell its own writable `/tmp` (bwrap tmpfs, container layer), so
/// the daemon state root must never be mounted RW — a shell redirect is
/// exempt from the write-path deny, and a RW state root would hand it
/// `config.json`, the mesh identity, and sessions. The one state
/// subpath a shell legitimately reads is `skills` (skill scripts invoked
/// by absolute path), mounted read-only when it exists.
pub fn mount_minimal_state(cfg: &mut SandboxConfig, state_root: Option<&Path>, cwd: &str) {
    if let Some(skills) = state_root.map(|r| r.join("skills")).filter(|d| d.exists()) {
        cfg.ro_mounts.push(skills.display().to_string());
    }
    cfg.workdir = Some(cwd.to_string());
}

impl Default for SandboxConfig {
    fn default() -> Self {
        Self {
            backend: SandboxBackend::None,
            rw_mounts: Vec::new(),
            ro_mounts: Vec::new(),
            env_passthrough: vec![
                "HOME".into(),
                "PATH".into(),
                "LANG".into(),
                "TERM".into(),
                "TMPDIR".into(),
                "http_proxy".into(),
                "https_proxy".into(),
            ],
            allow_network: true,
            memory_limit_mb: 0,
            cpu_time_limit_secs: 300, // 5 minute default
            workdir: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// #1181: narrowing mounts skills RO and never the state root (or a
    /// host temp dir) RW, whatever else the state root holds.
    #[test]
    fn minimal_state_mounts_skills_read_only_never_the_root() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("state");
        std::fs::create_dir_all(root.join("skills")).unwrap();
        std::fs::write(root.join("config.json"), "{}").unwrap();
        let mut cfg = SandboxConfig::default();
        mount_minimal_state(&mut cfg, Some(&root), "/work/project");
        assert_eq!(
            cfg.ro_mounts,
            vec![root.join("skills").display().to_string()]
        );
        assert!(
            cfg.rw_mounts.is_empty(),
            "no RW mount may be added for the state root: {:?}",
            cfg.rw_mounts
        );
        assert_eq!(cfg.workdir.as_deref(), Some("/work/project"));
    }

    #[test]
    fn minimal_state_mounts_nothing_without_a_skills_dir() {
        let mut cfg = SandboxConfig::default();
        mount_minimal_state(&mut cfg, None, "/work/project");
        assert!(cfg.ro_mounts.is_empty() && cfg.rw_mounts.is_empty());
        assert_eq!(cfg.workdir.as_deref(), Some("/work/project"));
    }
}
