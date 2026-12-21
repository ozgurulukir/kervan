//! Daemon discovery ported from `gateways/web/src/discovery.ts`.
//!
//! The fixed socket (P3-1c) with its sibling meta file is preferred; the shared
//! legacy-directory scan is the fallback. The meta is schema-guarded before it
//! reaches the UI, and the pid liveness probe is load-bearing: a crashed daemon
//! leaves the socket file behind, so the file alone proves nothing (#917).
//!
//! Windows cannot stat a named pipe, so the fixed-socket branch is skipped
//! there and discovery degrades to the meta-directory scan.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// One discovered daemon. `socket` stays a string so Windows pipes
/// (`\\.\pipe\...`) survive unchanged.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DaemonInfo {
    pub pid: i64,
    pub cwd: String,
    pub session_id: String,
    pub socket: String,
    pub started_at: String,
}

/// Schema guard for a parsed meta file. Null/malformed is as stale as a
/// missing file: a wrong-typed field must never reach the UI as `DaemonInfo`.
pub fn validate_daemon_meta(value: &Value) -> Option<DaemonInfo> {
    let obj = value.as_object()?;
    Some(DaemonInfo {
        pid: obj.get("pid")?.as_i64()?,
        cwd: obj.get("cwd")?.as_str()?.to_owned(),
        session_id: obj.get("session_id")?.as_str()?.to_owned(),
        socket: obj.get("socket")?.as_str()?.to_owned(),
        started_at: obj.get("started_at")?.as_str()?.to_owned(),
    })
}

/// `kill(pid, 0)` semantics: EPERM means alive (a foreign process still
/// exists), ESRCH means gone. On platforms without the syscall we cannot
/// probe a pipe peer, so liveness falls back to the meta alone.
#[cfg(unix)]
pub fn process_alive(pid: i64) -> bool {
    // Reject values that would truncate when cast to pid_t: a crafted meta
    // carrying 2^32+1 must not be read as pid 1 and reported alive.
    if pid <= 0 || pid > i32::MAX as i64 {
        return false;
    }
    // SAFETY: `kill(pid, 0)` sends no signal; it only checks existence/access.
    let rc = unsafe { libc::kill(pid as libc::pid_t, 0) };
    rc == 0 || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

#[cfg(not(unix))]
pub fn process_alive(_pid: i64) -> bool {
    // No portable peer probe for named pipes; the meta is the only evidence.
    true
}

/// The display-only entry used when the real meta is stale, malformed or dead.
pub fn synthesized_daemon(socket: &Path) -> DaemonInfo {
    DaemonInfo {
        pid: -1,
        cwd: String::new(),
        session_id: String::new(),
        socket: socket.to_string_lossy().into_owned(),
        started_at: String::new(),
    }
}

/// Newest daemon by RFC3339 `started_at` (lexicographic order is chronological
/// for the daemon's own `Utc::now().to_rfc3339()` output).
pub fn select_newest(daemons: &[DaemonInfo]) -> Option<&DaemonInfo> {
    daemons
        .iter()
        .max_by(|a, b| a.started_at.cmp(&b.started_at))
}

fn meta_path(socket: &Path) -> PathBuf {
    socket.with_extension("json")
}

/// Read the fixed socket's sibling meta. Returns `Some` only when the meta is
/// well-formed, its pid is alive and its recorded socket target still exists.
fn live_fixed_meta(socket: &Path) -> Option<DaemonInfo> {
    let raw = std::fs::read_to_string(meta_path(socket)).ok()?;
    let meta = validate_daemon_meta(&serde_json::from_str::<Value>(&raw).ok()?)?;
    if !process_alive(meta.pid) || !Path::new(&meta.socket).exists() {
        return None;
    }
    Some(meta)
}

/// Scan a legacy meta directory, keeping only schema-valid live daemons,
/// sorted newest first.
fn scan_legacy_dir(dir: &Path) -> Vec<DaemonInfo> {
    let mut found = Vec::new();
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(_) => return found,
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        if let Ok(raw) = std::fs::read_to_string(&path) {
            if let Ok(value) = serde_json::from_str::<Value>(&raw) {
                if let Some(meta) = validate_daemon_meta(&value) {
                    if process_alive(meta.pid) {
                        found.push(meta);
                    }
                }
            }
        }
    }
    found.sort_by(|a, b| b.started_at.cmp(&a.started_at));
    found
}

/// Discovery with both roots injected — the hermetic seam. `fixed` is `None`
/// on Windows or when no fixed socket is configured.
pub fn discover_daemons_in(fixed: Option<&Path>, legacy_dir: Option<&Path>) -> Vec<DaemonInfo> {
    if let Some(socket) = fixed.filter(|p| p.exists()) {
        return vec![live_fixed_meta(socket).unwrap_or_else(|| synthesized_daemon(socket))];
    }
    legacy_dir.map(scan_legacy_dir).unwrap_or_default()
}

/// Production entry point: the fixed socket comes from the same platform
/// resolver the daemon binds to (single source of truth).
pub fn discover_daemons(legacy_dir: Option<&Path>) -> Vec<DaemonInfo> {
    let fixed = if kervan_core::platform::paths::socket_fs_probe_supported() {
        kervan_core::platform::paths::fixed_socket_path(kervan_core::brand::SOCKET_NAME)
    } else {
        None
    };
    discover_daemons_in(fixed.as_deref(), legacy_dir)
}

#[cfg(test)]
#[path = "discovery_tests.rs"]
mod tests;
