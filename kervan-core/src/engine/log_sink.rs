//! Daemon stderr/log sink selection, bounded size rotation, and health reporting (#813).

use std::fs::{self, File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use chrono::Utc;
use serde_json::Value;

use crate::platform::perms::{secure_dir, secure_file};

#[path = "log_sink_writer.rs"]
mod writer;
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

static ROTATE_LOCK: Mutex<()> = Mutex::new(());
static ACTIVE_SINK: OnceLock<Mutex<ActiveSinkState>> = OnceLock::new();
static ACTIVE_LOG_FILE: OnceLock<Mutex<Option<File>>> = OnceLock::new();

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

/// Open `path` after rotating if existing size meets `max_bytes`, keeping up to
/// `keep` archives (`.1` .. `.keep`). Sets `rotated_at` only on actual rename.
pub fn open_and_rotate_at(
    path: &Path,
    max_bytes: u64,
    keep: usize,
) -> io::Result<(File, Option<String>)> {
    if path.as_os_str().is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Daemon log path is empty (no state root)",
        ));
    }
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
            let _ = secure_dir(parent);
        }
    }

    let mut rotated_at = None;
    let oversized = fs::metadata(path).is_ok_and(|m| m.len() >= max_bytes && max_bytes > 0);
    if oversized && keep > 0 {
        let _ = fs::remove_file(rotated_generation_path(path, keep));
        for gen in (1..keep).rev() {
            let src = rotated_generation_path(path, gen);
            let dst = rotated_generation_path(path, gen + 1);
            if src.exists() {
                let _ = fs::rename(&src, &dst);
            }
        }
        if path.exists() && fs::rename(path, rotated_generation_path(path, 1)).is_ok() {
            rotated_at = Some(Utc::now().to_rfc3339());
        }
    }

    let mut opts = OpenOptions::new();
    opts.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let file = opts.open(path)?;
    let _ = secure_file(path);
    Ok((file, rotated_at))
}

fn install_file_handle(
    file: File,
    path: PathBuf,
    rotated_at: Option<String>,
    redirect_stdio: bool,
) {
    #[cfg(unix)]
    if redirect_stdio {
        dup2_to_fd(&file, 2);
        redirect_stdout_devnull();
    }
    #[cfg(not(unix))]
    let _ = redirect_stdio;

    if let Ok(dup) = file.try_clone() {
        *file_cell().lock().unwrap_or_else(|e| e.into_inner()) = Some(dup);
    } else {
        *file_cell().lock().unwrap_or_else(|e| e.into_inner()) = Some(file);
    }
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
        {
            let mut guard = sink_cell().lock().unwrap_or_else(|e| e.into_inner());
            guard.kind = "journal".to_string();
            guard.path = None;
        }
        *file_cell().lock().unwrap_or_else(|e| e.into_inner()) = None;
        #[cfg(unix)]
        redirect_stdout_devnull();
        return;
    }

    let path = default_daemon_log_path();
    let _rot_lock = ROTATE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let inherited = std::env::var_os("KERVAN_INHERITED_LOG").is_some_and(|v| v == "1");
    if inherited && !path.as_os_str().is_empty() {
        if let Ok(f) = OpenOptions::new().create(true).append(true).open(&path) {
            install_file_handle(f, path, None, false);
            return;
        }
    }

    match open_and_rotate_at(&path, DEFAULT_LOG_MAX_BYTES, DEFAULT_LOG_KEEP_ARCHIVES) {
        Ok((file, rotated_at)) => install_file_handle(file, path, rotated_at, true),
        Err(_) => {
            *file_cell().lock().unwrap_or_else(|e| e.into_inner()) = None;
            let mut guard = sink_cell().lock().unwrap_or_else(|e| e.into_inner());
            guard.kind = "stderr".to_string();
            guard.path = None;
            #[cfg(unix)]
            redirect_stdout_devnull();
        }
    }
}

#[cfg(unix)]
fn dup2_to_fd(file: &File, target: libc::c_int) {
    use std::os::unix::io::AsRawFd;
    let raw = file.as_raw_fd();
    if raw != target {
        unsafe {
            libc::dup2(raw, target);
        }
    } else if let Ok(kept) = file.try_clone() {
        std::mem::forget(kept);
    }
}

#[cfg(unix)]
fn redirect_stdout_devnull() {
    if let Ok(devnull) = File::open("/dev/null") {
        dup2_to_fd(&devnull, 1);
    }
}

/// Snapshot current daemon log sink metadata, serializing lazy size rotation
/// so concurrent RPC probes cannot double-rotate at the cap boundary.
pub fn current_snapshot() -> LogSinkSnapshot {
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
    let bytes = fs::metadata(path).map(|m| m.len()).ok();
    if bytes.is_some_and(|len| len >= DEFAULT_LOG_MAX_BYTES) {
        if let Ok((new_file, rotated_at)) =
            open_and_rotate_at(path, DEFAULT_LOG_MAX_BYTES, DEFAULT_LOG_KEEP_ARCHIVES)
        {
            install_file_handle(new_file, path.clone(), rotated_at.clone(), cfg!(unix));
            let fresh_bytes = fs::metadata(path).map(|m| m.len()).ok();
            return LogSinkSnapshot {
                log_sink: "file".to_string(),
                log_path: Some(path.to_string_lossy().into_owned()),
                log_bytes: fresh_bytes,
                log_rotated_at: rotated_at.or(state.rotated_at),
            };
        }
    }
    LogSinkSnapshot {
        log_sink: "file".to_string(),
        log_path: Some(path.to_string_lossy().into_owned()),
        log_bytes: bytes,
        log_rotated_at: state.rotated_at,
    }
}

/// Merge `log_sink`, `log_path`, `log_bytes`, `log_rotated_at` onto `health` / `sessionsList`.
pub fn extend_payload(payload: &mut Value) {
    let Some(obj) = payload.as_object_mut() else {
        return;
    };
    let snap = current_snapshot();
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

#[cfg(test)]
#[path = "log_sink_tests.rs"]
mod tests;
