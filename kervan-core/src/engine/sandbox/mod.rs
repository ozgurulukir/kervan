//! Sandbox execution environment — isolates tool execution from the host system.
//!
//! The `SandboxBackend`/`SandboxConfig` types live in `infra::sandbox_config`;
//! the behavioral impls below form a split inherent impl on the same types.

use std::path::Path;

pub use crate::infra::sandbox_config::{SandboxBackend, SandboxConfig};

impl SandboxConfig {
    /// Create config that auto-detects the best available backend.
    pub fn auto_detect() -> Self {
        let backend = if which_exists("bwrap") {
            SandboxBackend::Bubblewrap
        } else if which_exists("docker") {
            let image = std::env::var("KERVAN_SANDBOX_IMAGE")
                .unwrap_or_else(|_| "kervan-sandbox:latest".into());
            if docker_image_exists(&image) {
                SandboxBackend::Docker { image }
            } else {
                SandboxBackend::None
            }
        } else {
            SandboxBackend::None
        };
        Self {
            backend,
            ..Self::default()
        }
    }

    /// Build the command as a proper argument vector for direct execution.
    /// Returns Vec<String> where [0] is the program and [1..] are arguments.
    /// This avoids shell-quoting issues that occur with string joining.
    pub fn build_command_args(&self, command: &str, cwd: &Path) -> Vec<String> {
        match &self.backend {
            SandboxBackend::None => vec!["/bin/bash".into(), "-c".into(), command.to_string()],
            SandboxBackend::Bubblewrap => self.build_bwrap_args(command, cwd),
            SandboxBackend::Docker { image } => self.build_docker_args(command, cwd, image),
        }
    }

    fn build_bwrap_args(&self, command: &str, cwd: &Path) -> Vec<String> {
        let mut args = vec!["bwrap".to_string()];

        // Bind host filesystem read-only by default
        args.push("--ro-bind".into());
        args.push("/usr".into());
        args.push("/usr".into());

        args.push("--ro-bind".into());
        args.push("/lib".into());
        args.push("/lib".into());

        args.push("--ro-bind".into());
        args.push("/lib64".into());
        args.push("/lib64".into());

        args.push("--ro-bind".into());
        args.push("/bin".into());
        args.push("/bin".into());

        args.push("--ro-bind".into());
        args.push("/sbin".into());
        args.push("/sbin".into());

        args.push("--proc".into());
        args.push("/proc".into());

        args.push("--dev".into());
        args.push("/dev".into());

        args.push("--tmpfs".into());
        args.push("/tmp".into());

        // RW mounts
        for mount in &self.rw_mounts {
            if Path::new(mount).exists() {
                args.push("--bind".into());
                args.push(mount.clone());
                args.push(mount.clone());
            }
        }

        // RO mounts
        for mount in &self.ro_mounts {
            if Path::new(mount).exists() {
                args.push("--ro-bind".into());
                args.push(mount.clone());
                args.push(mount.clone());
            }
        }

        // Network
        if !self.allow_network {
            args.push("--unshare-net".into());
        }

        // Working directory
        let workdir = self
            .workdir
            .as_deref()
            .unwrap_or_else(|| cwd.to_str().unwrap_or("/tmp"));
        args.push("--chdir".into());
        args.push(workdir.into());

        // Namespace isolation (#444): without these the sandbox shares the
        // host PID namespace (the sandboxed command can see and signal every
        // host process and reach the host filesystem through /proc/<pid>/root),
        // the host IPC/UTS namespaces, and the daemon environment. The PID
        // namespace is the boundary the tool advertises to the model.
        args.push("--unshare-pid".into());
        args.push("--unshare-ipc".into());
        args.push("--unshare-uts".into());
        args.push("--unshare-cgroup-try".into());
        // --unshare-user requires bubbling the bind mounts; bubblewrap
        // sets it up itself when no explicit user namespace flags are
        // given, and enabling it explicitly breaks the ro-bind layout on
        // kernels without unprivileged userns. PID+IPC+UTS+cgroup give the
        // process/credential boundary the description claims.
        args.push("--new-session".into());
        // Environment allowlist (#443/#444): the daemon environment used to
        // pass through whole (SSH_AUTH_SOCK, KUBECONFIG, DOCKER_HOST, provider
        // keys). Clear it, then re-add ONLY the configured allowlist — the
        // same set the Docker path already honors.
        args.push("--clearenv".into());
        for env in &self.env_passthrough {
            if let Ok(val) = std::env::var(env) {
                args.push("--setenv".into());
                args.push(env.clone());
                args.push(val);
            }
        }
        // Die with parent
        args.push("--die-with-parent".into());

        // The actual command
        args.push("--".into());
        args.push("/bin/sh".into());
        args.push("-c".into());
        args.push(command.to_string());

        args
    }

    fn build_docker_args(&self, command: &str, cwd: &Path, image: &str) -> Vec<String> {
        let mut args = vec!["docker".to_string(), "run".to_string()];

        // Remove container after exit
        args.push("--rm".into());

        // Run as current user to avoid permission issues with mounted volumes
        #[cfg(unix)]
        {
            let uid = unsafe { libc::getuid() };
            let gid = unsafe { libc::getgid() };
            args.push("--user".into());
            args.push(format!("{}:{}", uid, gid));
        }

        // Memory limit
        if self.memory_limit_mb > 0 {
            args.push(format!("--memory={}m", self.memory_limit_mb));
        }

        // CPU time limit via RLIMIT_CPU (#749)
        if self.cpu_time_limit_secs > 0 {
            args.push("--ulimit".into());
            args.push(format!(
                "cpu={}:{}",
                self.cpu_time_limit_secs, self.cpu_time_limit_secs
            ));
        }

        // Network
        if !self.allow_network {
            args.push("--network=none".into());
        }

        // Collect all mount paths (deduplicated)
        let mut mounted: std::collections::HashSet<String> = std::collections::HashSet::new();

        // Mount CWD
        if let Some(cwd_str) = cwd.to_str() {
            if mounted.insert(cwd_str.to_string()) {
                args.push("-v".into());
                args.push(format!("{}:{}", cwd_str, cwd_str));
            }
        }

        // Additional RW mounts (deduplicated against CWD)
        for mount in &self.rw_mounts {
            if mounted.insert(mount.clone()) {
                // Only mount if the path exists on host
                if Path::new(mount).exists() {
                    args.push("-v".into());
                    args.push(format!("{}:{}", mount, mount));
                }
            }
        }

        // Additional RO mounts (deduplicated against CWD and RW mounts)
        for mount in &self.ro_mounts {
            if mounted.insert(mount.clone()) && Path::new(mount).exists() {
                args.push("-v".into());
                args.push(format!("{}:{}:ro", mount, mount));
            }
        }

        // Working directory
        let workdir = self
            .workdir
            .as_deref()
            .unwrap_or_else(|| cwd.to_str().unwrap_or("/workspace"));
        args.push("-w".into());
        args.push(workdir.into());

        // Environment passthrough (pass actual values from host)
        for env in &self.env_passthrough {
            if let Ok(val) = std::env::var(env) {
                args.push("-e".into());
                args.push(format!("{}={}", env, val));
            }
        }

        // Image
        args.push(image.into());

        // Command
        args.push("/bin/sh".into());
        args.push("-c".into());
        args.push(command.to_string());

        args
    }

    /// Check if the selected backend is actually available.
    pub fn is_available(&self) -> bool {
        match &self.backend {
            SandboxBackend::None => true,
            SandboxBackend::Bubblewrap => which_exists("bwrap"),
            SandboxBackend::Docker { image } => {
                which_exists("docker") && docker_image_exists(image)
            }
        }
    }

    /// Validate the sandbox configuration and return a human-readable error if invalid.
    /// Returns None if everything is OK.
    pub fn validate(&self) -> Option<String> {
        match &self.backend {
            SandboxBackend::None => None,
            SandboxBackend::Bubblewrap => {
                if !which_exists("bwrap") {
                    Some("bwrap not found. Install bubblewrap: apt install bubblewrap".into())
                } else {
                    None
                }
            }
            SandboxBackend::Docker { image } => {
                if !which_exists("docker") {
                    return Some("docker not found in PATH".into());
                }
                if !docker_image_exists(image) {
                    Some(format!(
                        "Docker image '{}' not found. Build it with: bash scripts/build-sandbox.sh (or docker build -t {} -f deploy/Dockerfile.sandbox .)",
                        image, image
                    ))
                } else {
                    None
                }
            }
        }
    }

    /// Get a description of the current sandbox level.
    pub fn description(&self) -> &str {
        match &self.backend {
            SandboxBackend::None => "No sandbox (direct execution)",
            SandboxBackend::Bubblewrap => "Bubblewrap sandbox: PID/IPC/UTS namespace isolation, scrubbed environment, network optional (filesystem limited to the mounted paths; NOT a full security boundary)",
            SandboxBackend::Docker { .. } => "Docker (container isolation)",
        }
    }
}

/// Check if a command exists in PATH (async version for tokio runtime).
///
/// Uses spawn_blocking to avoid blocking the async runtime.
///
/// Check if a command exists in PATH (synchronous, for non-async contexts).
///
/// NOTE: Legacy internal helper — only called with hard-coded program names.
/// Not exposed to LLM output; no whitelist validation needed.
fn which_exists(cmd: &str) -> bool {
    crate::platform::process::std_command("which")
        .arg(cmd)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

/// Check if a Docker image exists locally (async version).
/// Check if a Docker image exists locally (synchronous, for non-async contexts).
pub(crate) fn docker_image_exists(image: &str) -> bool {
    crate::platform::process::std_command("docker")
        .args(["image", "inspect", image])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_no_sandbox_passthrough() {
        let config = SandboxConfig::default();
        // Default backend is None → build_command_args returns ["/bin/bash", "-c", "ls -la"]
        let args = config.build_command_args("ls -la", Path::new("/tmp"));
        assert_eq!(args, vec!["/bin/bash", "-c", "ls -la"]);
    }

    #[test]
    fn test_auto_detect_returns_valid() {
        let config = SandboxConfig::auto_detect();
        assert!(config.is_available());
    }

    #[test]
    fn test_description() {
        let config = SandboxConfig::default();
        assert!(config.description().contains("No sandbox"));
    }

    #[test]
    fn test_bwrap_command_builds() {
        let config = SandboxConfig {
            backend: SandboxBackend::Bubblewrap,
            rw_mounts: vec!["/home/user/project".into()],
            ro_mounts: vec![],
            allow_network: true,
            workdir: Some("/home/user/project".into()),
            ..SandboxConfig::default()
        };
        let cmd = config.build_command_args("cargo test", Path::new("/home/user/project"));
        assert!(cmd[0] == "bwrap");
        assert!(cmd.contains(&"cargo test".to_string()));
        assert!(cmd.contains(&"/home/user/project".to_string()));
    }

    /// #444: the bwrap argument vector must isolate namespaces and scrub
    /// the environment — the PID namespace especially, since sharing it
    /// lets the sandboxed command reach the host filesystem through
    /// /proc/<pid>/root and signal the daemon.
    #[test]
    fn test_bwrap_unshares_namespaces_and_clears_env() {
        let config = SandboxConfig {
            backend: SandboxBackend::Bubblewrap,
            rw_mounts: vec![],
            ro_mounts: vec![],
            allow_network: true,
            workdir: None,
            ..SandboxConfig::default()
        };
        let args = config.build_command_args("true", Path::new("/tmp"));
        for flag in [
            "--unshare-pid",
            "--unshare-ipc",
            "--unshare-uts",
            "--new-session",
            "--clearenv",
            "--die-with-parent",
        ] {
            assert!(
                args.iter().any(|a| a == flag),
                "bwrap args must contain {flag}: {args:?}"
            );
        }
    }

    /// #443/#444: only the configured env allowlist is re-added after
    /// --clearenv; the rest of the daemon environment (SSH_AUTH_SOCK,
    /// provider keys, ...) must not reach the sandboxed process.
    #[test]
    fn test_bwrap_env_allowlist_only() {
        // A variable that is set on this host but deliberately NOT in the
        // default allowlist.
        std::env::set_var("KERVAN_SANDBOX_TEST_MARKER", "secret-value");
        let config = SandboxConfig {
            backend: SandboxBackend::Bubblewrap,
            rw_mounts: vec![],
            ro_mounts: vec![],
            allow_network: true,
            workdir: None,
            ..SandboxConfig::default()
        };
        let args = config.build_command_args("true", Path::new("/tmp"));
        // Every allowlisted name that exists on the host appears as a
        // --setenv <name> <value> triple.
        for name in &config.env_passthrough {
            if std::env::var(name).is_ok() {
                assert!(
                    args.windows(3).any(|w| w[0] == "--setenv" && w[1] == *name),
                    "allowlisted env {name} must be passed via --setenv"
                );
            }
        }
        // A non-allowlisted variable must never appear.
        assert!(
            !args
                .windows(3)
                .any(|w| w[0] == "--setenv" && w[1] == "KERVAN_SANDBOX_TEST_MARKER"),
            "non-allowlisted env must not reach the sandbox"
        );
        std::env::remove_var("KERVAN_SANDBOX_TEST_MARKER");
    }

    #[test]
    fn test_docker_command_builds() {
        let config = SandboxConfig {
            backend: SandboxBackend::Docker {
                image: "kervan:latest".into(),
            },
            rw_mounts: vec![],
            ro_mounts: vec![],
            allow_network: false,
            workdir: Some("/workspace".into()),
            ..SandboxConfig::default()
        };
        let cmd = config.build_command_args("cargo build", Path::new("/workspace"));
        assert!(cmd[0] == "docker");
        assert!(cmd.contains(&"--network=none".to_string()));
        assert!(cmd.contains(&"kervan:latest".to_string()));
    }

    #[test]
    fn test_docker_ro_mounts_and_ulimit_cpu() {
        let dir = tempfile::tempdir().unwrap();
        let ro_dir = dir.path().join("ro");
        let rw_dir = dir.path().join("rw");
        std::fs::create_dir(&ro_dir).unwrap();
        std::fs::create_dir(&rw_dir).unwrap();
        let ro_str = ro_dir.to_string_lossy().to_string();
        let rw_str = rw_dir.to_string_lossy().to_string();

        let config = SandboxConfig {
            backend: SandboxBackend::Docker {
                image: "kervan:latest".into(),
            },
            rw_mounts: vec![rw_str.clone()],
            ro_mounts: vec![ro_str.clone(), rw_str.clone(), ro_str.clone()],
            cpu_time_limit_secs: 45,
            allow_network: false,
            workdir: None,
            ..SandboxConfig::default()
        };
        let cmd = config.build_command_args("true", dir.path());
        assert!(
            cmd.windows(2)
                .any(|w| w[0] == "--ulimit" && w[1] == "cpu=45:45"),
            "expected --ulimit cpu=45:45 in {cmd:?}"
        );
        assert!(
            !cmd.iter().any(|a| a.starts_with("--cpu-quota")),
            "must not emit --cpu-quota: {cmd:?}"
        );
        let ro_spec = format!("{ro_str}:{ro_str}:ro");
        assert_eq!(
            cmd.iter().filter(|a| *a == &ro_spec).count(),
            1,
            "ro_mount must be mounted once as :ro: {cmd:?}"
        );
        let rw_as_ro = format!("{rw_str}:{rw_str}:ro");
        assert!(
            !cmd.contains(&rw_as_ro),
            "ro_mount duplicating rw_mount must be deduplicated: {cmd:?}"
        );
    }
}
