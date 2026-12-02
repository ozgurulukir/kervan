//! Daemon stderr/log sink selection, bounded size rotation, and health reporting (#813).

use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};

use serde_json::Value;

#[path = "log_sink_io.rs"]
mod io_ops;
#[path = "log_sink_writer.rs"]
mod writer;

pub use io_ops::open_and_rotate_at;
pub use writer::{DaemonLogWriter, DaemonMakeWriter};

/// Maximum bytes before `daemon.log` rotates to `daemon.log.1` (8 MiB).
pub const DEFAULT_LOG_MAX_BYTES: u64 = 8 * 1024 * 1024;
/// Number of rotated archive generations kept (`daemon.log.1` .. `.3`).
pub const DEFAULT_LOG_KEEP_ARCHIVES: usize = 3;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LogSinkSnapshot {
    pub log_sink: String,
    pub log_path: Option<String>,
    pub log_bytes: Option<u64>,
    pub log_rotated_at: Option<String>,
}

#[derive(Clone, Debug, Default)]
struct ActiveSinkState {
    kind: String,
    path: Option<PathBuf>,
    rotated_at: Option<String>,
}

static USE_FILE_SINK: AtomicBool = AtomicBool::new(false);
static ROTATE_LOCK: Mutex<()> = Mutex::new(());
static ACTIVE_SINK: OnceLock<Mutex<ActiveSinkState>> = OnceLock::new();
static ACTIVE_LOG_FILE: OnceLock<Mutex<Option<File>>> = OnceLock::new();

pub(crate) fn is_file_sink_active() -> bool {
    USE_FILE_SINK.load(Ordering::Relaxed)
}

fn sink_cell() -> &'static Mutex<ActiveSinkState> {
    ACTIVE_SINK.get_or_init(|| {
        Mutex::new(ActiveSinkState {
            kind: if is_systemd_managed() {
                "journal".to_string()
            } else {
                "stderr".to_string()
            },
            path: None,
            rotated_at: None,
        })
    })
}

fn file_cell() -> &'static Mutex<Option<File>> {
    ACTIVE_LOG_FILE.get_or_init(|| Mutex::new(None))
}

/// Detect whether the process runs under systemd with journal-backed stderr.
pub fn is_systemd_managed() -> bool {
    std::env::var_os("JOURNAL_STREAM").is_some_and(|v| !v.is_empty())
        || std::env::var_os("INVOCATION_ID").is_some_and(|v| !v.is_empty())
}

/// Resolved detached log path under the brand state root (never tmpfs, never
/// joins onto an empty sentinel).
pub fn default_daemon_log_path() -> PathBuf {
    crate::brand::state_path("logs/daemon.log")
}

pub(crate) fn rotated_generation_path(base: &Path, gen: usize) -> PathBuf {
    let name = base
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "daemon.log".to_string());
    base.with_file_name(format!("{name}.{gen}"))
}

fn install_file_handle(
    file: File,
    path: PathBuf,
    rotated_at: Option<String>,
    redirect_stdio: bool,
    close_inherited: bool,
) {
    if let Ok(dup) = file.try_clone() {
        *file_cell().lock().unwrap_or_else(|e| e.into_inner()) = Some(dup);
        if redirect_stdio {
            #[cfg(unix)]
            {
                io_ops::redirect_fd(file, 2);
                io_ops::redirect_stdout_devnull();
            }
            #[cfg(windows)]
            {
                io_ops::redirect_windows_stderr(&file, close_inherited);
                drop(file);
            }
        }
    } else {
        *file_cell().lock().unwrap_or_else(|e| e.into_inner()) = Some(file);
    }
    #[cfg(not(windows))]
    let _ = close_inherited;

    USE_FILE_SINK.store(true, Ordering::Relaxed);
    let mut guard = sink_cell().lock().unwrap_or_else(|e| e.into_inner());
    guard.kind = "file".to_string();
    guard.path = Some(path);
    if rotated_at.is_some() {
        guard.rotated_at = rotated_at;
    }
}

/// `Stdio` sink for Windows Service spawned child processes (#813).
pub fn service_child_stderr() -> std::process::Stdio {
    let _rot_lock = ROTATE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let path = default_daemon_log_path();
    match open_and_rotate_at(&path, DEFAULT_LOG_MAX_BYTES, DEFAULT_LOG_KEEP_ARCHIVES) {
        Ok((file, _)) => std::process::Stdio::from(file),
        Err(_) => std::process::Stdio::null(),
    }
}

/// Configure daemon stderr/stdout after printing `SOCKET:<path>` (#813).
pub fn setup_daemon_stdio() {
    if is_systemd_managed() {
        USE_FILE_SINK.store(false, Ordering::Relaxed);
        {
            let mut guard = sink_cell().lock().unwrap_or_else(|e| e.into_inner());
            guard.kind = "journal".to_string();
            guard.path = None;
        }
        *file_cell().lock().unwrap_or_else(|e| e.into_inner()) = None;
        #[cfg(unix)]
        io_ops::redirect_stdout_devnull();
        return;
    }

    let path = default_daemon_log_path();
    let _rot_lock = ROTATE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let inherited = std::env::var_os("KERVAN_INHERITED_LOG").is_some_and(|v| v == "1");
    if inherited && !path.as_os_str().is_empty() {
        if let Ok(f) = io_ops::open_private_append(&path) {
            install_file_handle(f, path, None, cfg!(windows), true);
            return;
        }
    }

    match open_and_rotate_at(&path, DEFAULT_LOG_MAX_BYTES, DEFAULT_LOG_KEEP_ARCHIVES) {
        Ok((file, rotated_at)) => install_file_handle(file, path, rotated_at, true, false),
        Err(err) => {
            USE_FILE_SINK.store(false, Ordering::Relaxed);
            *file_cell().lock().unwrap_or_else(|e| e.into_inner()) = None;
            let mut guard = sink_cell().lock().unwrap_or_else(|e| e.into_inner());
            guard.kind = "stderr".to_string();
            guard.path = None;
            #[cfg(unix)]
            io_ops::redirect_stdout_devnull();
            crate::log_lifecycle!(
                warn,
                error = %err,
                "Failed to open detached daemon log file; falling back to stderr"
            );
        }
    }
}

/// Snapshot current daemon log sink metadata, serializing lazy size rotation
/// so concurrent RPC probes cannot double-rotate at the cap boundary.
///
/// This is a read path: it must never redirect stdio. A health/sessions probe
/// that rotated an oversized log used to replace fd 1 with `/dev/null`, which
/// silently severed the test harness's output channel (#849). The `redirect`
/// seam exists only for callers that intentionally install new descriptors.
pub fn current_snapshot() -> LogSinkSnapshot {
    current_snapshot_with_redirect(false)
}

fn current_snapshot_with_redirect(redirect: bool) -> LogSinkSnapshot {
    let _rot_lock = ROTATE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let state = sink_cell()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    if state.kind != "file" {
        return LogSinkSnapshot {
            log_sink: state.kind,
            log_path: None,
            log_bytes: None,
            log_rotated_at: None,
        };
    }
    let Some(ref path) = state.path else {
        return LogSinkSnapshot {
            log_sink: "stderr".to_string(),
            log_path: None,
            log_bytes: None,
            log_rotated_at: None,
        };
    };
    let bytes = fs::symlink_metadata(path)
        .ok()
        .filter(|m| m.is_file())
        .map(|m| m.len());
    if bytes.is_some_and(|len| len >= DEFAULT_LOG_MAX_BYTES) {
        match open_and_rotate_at(path, DEFAULT_LOG_MAX_BYTES, DEFAULT_LOG_KEEP_ARCHIVES) {
            Ok((new_file, rotated_at)) => {
                install_file_handle(new_file, path.clone(), rotated_at.clone(), redirect, false);
                let fresh_bytes = fs::symlink_metadata(path)
                    .ok()
                    .filter(|m| m.is_file())
                    .map(|m| m.len());
                return LogSinkSnapshot {
                    log_sink: "file".to_string(),
                    log_path: Some(path.to_string_lossy().into_owned()),
                    log_bytes: fresh_bytes,
                    log_rotated_at: rotated_at.or(state.rotated_at),
                };
            }
            Err(err) => {
                crate::log_lifecycle!(
                    warn,
                    path = %path.display(),
                    error = %err,
                    "Lazy daemon log rotation failed"
                );
            }
        }
    }
    LogSinkSnapshot {
        log_sink: "file".to_string(),
        log_path: Some(path.to_string_lossy().into_owned()),
        log_bytes: bytes,
        log_rotated_at: state.rotated_at,
    }
}

pub(crate) fn apply_snapshot_to_payload(payload: &mut Value, snap: LogSinkSnapshot) {
    let Some(obj) = payload.as_object_mut() else {
        return;
    };
    obj.entry("log_sink")
        .or_insert_with(|| Value::String(snap.log_sink));
    obj.entry("log_path")
        .or_insert_with(|| snap.log_path.map(Value::String).unwrap_or(Value::Null));
    obj.entry("log_bytes")
        .or_insert_with(|| snap.log_bytes.map(Value::from).unwrap_or(Value::Null));
    obj.entry("log_rotated_at").or_insert_with(|| {
        snap.log_rotated_at
            .map(Value::String)
            .unwrap_or(Value::Null)
    });
}

/// Merge `log_sink`, `log_path`, `log_bytes`, `log_rotated_at` onto `health` / `sessionsList`
/// via `spawn_blocking` so `ROTATE_LOCK` and disk rotation never block Tokio workers.
pub async fn extend_payload(payload: &mut Value) {
    if !payload.is_object() {
        return;
    }
    let Ok(snap) = tokio::task::spawn_blocking(current_snapshot).await else {
        return;
    };
    apply_snapshot_to_payload(payload, snap);
}

#[cfg(test)]
#[path = "log_sink_tests.rs"]
mod tests;
