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
                let dir = PathBuf::from(xdg).join(SOCKET_DIR_NAME);
                let _ = std::fs::create_dir_all(&dir);
                crate::platform::perms::secure_dir(&dir).ok();
                return dir;
            }
        }
    }
    let dir = std::env::temp_dir().join(SOCKET_DIR_NAME);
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
    fn socket_dir_is_created_and_secured() {
        let dir = socket_dir();
        assert!(dir.exists(), "socket dir should exist: {}", dir.display());
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o700, "socket dir must be 0700");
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

    #[test]
    fn socket_path_joins_socket_dir() {
        assert_eq!(socket_path("x.sock"), socket_dir().join("x.sock"));
    }
}
