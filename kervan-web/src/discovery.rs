//! Daemon discovery for the web gateway (`discovery.ts` port).
//!
//! Prefer the fixed socket and its sibling meta file, then fall back to the
//! shared legacy-directory scan. A meta file is schema-guarded and its pid is
//! probed: a crashed daemon leaves the socket file behind, so the file alone
//! proves nothing. Windows named pipes cannot be `stat`ed, so that platform
//! degrades straight to the meta-directory scan.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use kervan_core::{brand, platform::paths};
use serde_json::Value;

/// One discovered daemon. `pid == -1` marks a synthesized, display-only entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DaemonInfo {
    pub pid: i32,
    pub cwd: String,
    pub session_id: String,
    pub socket: PathBuf,
    pub started_at: String,
}

/// Sibling meta file of a socket (`kervan.sock` -> `kervan.json`).
pub fn meta_path_for(socket: &Path) -> PathBuf {
    socket.with_extension("json")
}

/// Schema guard for the daemon's meta file. A malformed or stale meta is as
/// unusable as a missing one: no wrong-typed value reaches the UI.
pub fn validate_daemon_meta(value: &Value) -> Option<DaemonInfo> {
    let pid = value.get("pid")?.as_i64()?;
    if pid <= 0 || pid > i32::MAX as i64 {
        return None;
    }
    let non_empty = |key: &str| {
        value
            .get(key)
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
    };
    let cwd = non_empty("cwd")?.to_owned();
    let session_id = non_empty("session_id")?.to_owned();
    let socket = non_empty("socket")?;
    if !Path::new(socket).is_absolute() {
        return None;
    }
    let started_at = non_empty("started_at")?;
    chrono::DateTime::parse_from_rfc3339(started_at).ok()?;
    Some(DaemonInfo {
        pid: pid as i32,
        cwd,
        session_id,
        socket: PathBuf::from(socket),
        started_at: started_at.to_owned(),
    })
}

/// Zero-signal liveness probe; `EPERM` leans alive (the daemon belongs to
/// another user but exists). Windows has no equivalent signal, so a positive
/// pid is the best available answer — pipe liveness is proven by connecting.
#[cfg(unix)]
pub fn process_alive(pid: i32) -> bool {
    if pid <= 0 {
        return false;
    }
    // SAFETY: kill with signal 0 only probes; it never delivers a signal.
    unsafe { libc::kill(pid, 0) == 0 || *libc::__errno_location() == libc::EPERM }
}

#[cfg(not(unix))]
pub fn process_alive(pid: i32) -> bool {
    pid > 0
}

fn read_meta(path: &Path) -> Option<DaemonInfo> {
    let raw = fs::read_to_string(path).ok()?;
    validate_daemon_meta(&serde_json::from_str(&raw).ok()?)
}

fn synthesized(socket: &Path) -> DaemonInfo {
    DaemonInfo {
        pid: -1,
        cwd: String::new(),
        session_id: String::new(),
        socket: socket.to_path_buf(),
        started_at: String::new(),
    }
}

/// Discovery with both endpoints injected, so tests use tempdirs and never
/// read process env or a real runtime directory.
pub fn discover_in(fixed_socket: Option<&Path>, legacy_dir: Option<&Path>) -> Vec<DaemonInfo> {
    if let Some(socket) = fixed_socket {
        if socket.exists() {
            let meta = read_meta(&meta_path_for(socket))
                .filter(|info| process_alive(info.pid) && info.socket.exists());
            return vec![meta.unwrap_or_else(|| synthesized(socket))];
        }
    }

    let mut daemons = Vec::new();
    let mut seen = HashSet::new();
    if let Some(dir) = legacy_dir {
        if let Ok(entries) = fs::read_dir(dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.extension().and_then(|ext| ext.to_str()) != Some("json") {
                    continue;
                }
                let Some(info) = read_meta(&path) else {
                    continue;
                };
                if !process_alive(info.pid) {
                    continue;
                }
                let key = format!("{}:{}", info.pid, info.socket.display());
                if seen.insert(key) {
                    daemons.push(info);
                }
            }
        }
    }
    daemons.sort_by(|left, right| left.started_at.cmp(&right.started_at));
    daemons
}

/// Newest daemon by the daemon's own RFC3339 `started_at` stamp.
pub fn newest_daemon(daemons: &[DaemonInfo]) -> Option<&DaemonInfo> {
    daemons
        .iter()
        .max_by(|left, right| left.started_at.cmp(&right.started_at))
}

/// Production entry point: the platform's fixed socket plus its meta dir.
pub fn discover_daemons() -> Vec<DaemonInfo> {
    // The TS `fixedSocketPath()` is null on win32: pipes cannot be stat'ed.
    #[cfg(windows)]
    let fixed: Option<PathBuf> = None;
    #[cfg(not(windows))]
    let fixed = paths::fixed_socket_path(brand::SOCKET_NAME);
    discover_in(fixed.as_deref(), Some(&paths::socket_dir()))
}

#[cfg(test)]
#[path = "discovery_tests.rs"]
mod tests;
