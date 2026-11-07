//! Local-socket path resolution for the daemon and its clients.
//!
//! Unix behavior is byte-for-byte the historical one:
//!
//! - Preferred fixed socket: Linux uses `$XDG_RUNTIME_DIR/<name>` (flat, the
//!   directory must exist); other unices use `<temp>/kervan-sockets/<name>`.
//! - Fallback socket (per-cwd hash names): `<socket_dir()>/<name>` where
//!   `socket_dir()` is `$XDG_RUNTIME_DIR/kervan-sockets` when
//!   `XDG_RUNTIME_DIR` names an existing directory, otherwise
//!   `<temp>/kervan-sockets` (created with mode `0700` on unix).
//!
//! Windows maps the same logical names onto named pipes
//! (`\\.\pipe\kervan-<name>`); see [`crate::platform::ipc`].

use std::path::PathBuf;

const SOCKET_DIR_NAME: &str = "kervan-sockets";

/// Directory holding local-socket files (unix) — the named-pipe namespace
/// root is logical only on Windows, but this directory still anchors
/// metadata (e.g. `<socket>.json` discovery files).
///
/// Creates the directory when missing and hardens it to `0700` on unix.
pub fn socket_dir() -> PathBuf {
    #[cfg(target_os = "linux")]
    {
        if let Ok(xdg) = std::env::var("XDG_RUNTIME_DIR") {
            if !xdg.is_empty() && std::path::Path::new(&xdg).exists() {
                return ensure_socket_dir(PathBuf::from(xdg).join(SOCKET_DIR_NAME));
            }
        }
    }
    socket_dir_in(std::env::temp_dir())
}

/// [`socket_dir`] with the temp root injected — the hermetic seam for tests.
pub fn socket_dir_in(temp_root: PathBuf) -> PathBuf {
    ensure_socket_dir(temp_root.join(SOCKET_DIR_NAME))
}

fn ensure_socket_dir(dir: PathBuf) -> PathBuf {
    if let Err(e) = std::fs::create_dir_all(&dir) {
        eprintln!(
            "[ipc] WARNING: could not create socket dir {}: {}",
            dir.display(),
            e
        );
    }
    crate::platform::perms::secure_dir(&dir).ok();
    dir
}

/// Path for a socket file with the given file name, rooted at
/// [`socket_dir`]. Used for per-cwd hash sockets
/// (`kervan-cwd-<hash>.sock`) and for the fixed socket on non-Linux unix.
pub fn socket_path(name: &str) -> PathBuf {
    socket_dir().join(name)
}

/// Preferred fixed daemon socket path for the machine-level single daemon.
///
/// Linux: `$XDG_RUNTIME_DIR/<name>` when the runtime dir exists (flat file,
/// as before). Other platforms: `<temp>/kervan-sockets/<name>` (directory is
/// created). Returns `None` when the preferred location is unavailable —
/// callers fall back to their per-cwd hash socket or temp-dir fixed name.
pub fn fixed_socket_path(name: &str) -> Option<PathBuf> {
    #[cfg(target_os = "linux")]
    {
        if let Ok(xdg) = std::env::var("XDG_RUNTIME_DIR") {
            if !xdg.is_empty() && std::path::Path::new(&xdg).exists() {
                return Some(PathBuf::from(xdg).join(name));
            }
        }
        None
    }
    #[cfg(not(target_os = "linux"))]
    {
        Some(socket_path(name))
    }
}

/// On Windows, the logical named-pipe name for a socket file name
/// (`kervan-<name>` — interprocess prepends `\\.\pipe\`). Returns `None` on
/// unix, where the socket lives on the filesystem.
pub fn pipe_suffix(name: &str) -> Option<String> {
    #[cfg(windows)]
    {
        Some(format!("kervan-{}", name))
    }
    #[cfg(not(windows))]
    {
        let _ = name;
        None
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn socket_dir_in_creates_and_secures() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = socket_dir_in(tmp.path().to_path_buf());
        assert!(dir.exists(), "socket dir should exist: {}", dir.display());
        assert!(dir.starts_with(tmp.path()));
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o700, "socket dir must be 0700");
    }

    #[test]
    fn socket_dir_in_is_idempotent_on_existing_dir() {
        let tmp = tempfile::tempdir().unwrap();
        let first = socket_dir_in(tmp.path().to_path_buf());
        let second = socket_dir_in(tmp.path().to_path_buf());
        assert_eq!(first, second);
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&second).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o700);
    }

    #[test]
    fn fixed_socket_path_linux_prefers_xdg_root() {
        let path = fixed_socket_path("probe.sock");
        match std::env::var("XDG_RUNTIME_DIR") {
            Ok(xdg) if !xdg.is_empty() && std::path::Path::new(&xdg).exists() => {
                assert_eq!(path, Some(PathBuf::from(&xdg).join("probe.sock")));
            }
            _ => assert!(path.is_none()),
        }
    }
}

#[cfg(test)]
mod pipe_fixture_tests {
    /// Shared pipe-name test vectors, mirrored by `ts-ipc/platform.test.ts`
    /// (Faz 2). KEEP `ts-ipc/test-vectors.json` IN SYNC ON BOTH SIDES.
    const FIXTURE: &str = include_str!("../../../ts-ipc/test-vectors.json");

    #[derive(serde::Deserialize)]
    struct Vector {
        name: String,
        pipe: String,
    }

    #[derive(serde::Deserialize)]
    struct Fixture {
        vectors: Vec<Vector>,
    }

    /// Every fixture vector must match the Rust derivation exactly:
    /// pipe = `\\.\pipe\` + `pipe_suffix(name)` = `\\.\pipe\kervan-<name>`
    /// (see [`crate::platform::ipc::local_socket_name`]).
    #[test]
    fn shared_fixture_matches_pipe_derivation() {
        let fixture: Fixture = serde_json::from_str(FIXTURE).expect("fixture parses");
        assert!(!fixture.vectors.is_empty(), "fixture must carry vectors");
        for v in &fixture.vectors {
            assert_eq!(
                v.pipe,
                format!("\\\\.\\pipe\\kervan-{}", v.name),
                "vector drifted from the derivation for {}",
                v.name
            );
            #[cfg(windows)]
            assert_eq!(
                super::pipe_suffix(&v.name).unwrap(),
                format!("kervan-{}", v.name),
                "pipe_suffix drifted for {}",
                v.name
            );
        }
    }
}
