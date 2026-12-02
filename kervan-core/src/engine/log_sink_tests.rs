use super::*;
use crate::brand_home::test_env::HomeEnv;
use std::ffi::OsString;
use std::io::Write;
use tracing_subscriber::fmt::MakeWriter;

static SYSTEMD_ENV_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

struct EnvRestore(Vec<(&'static str, Option<OsString>)>);
impl Drop for EnvRestore {
    fn drop(&mut self) {
        for (k, v) in self.0.drain(..) {
            match v {
                Some(val) => std::env::set_var(k, val),
                None => std::env::remove_var(k),
            }
        }
    }
}

struct SinkResetGuard {
    prev_sink: ActiveSinkState,
}

impl SinkResetGuard {
    fn new() -> Self {
        let prev_sink = sink_cell()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        Self { prev_sink }
    }
}

impl Drop for SinkResetGuard {
    fn drop(&mut self) {
        USE_FILE_SINK.store(self.prev_sink.kind == "file", Ordering::Relaxed);
        *file_cell().lock().unwrap_or_else(|e| e.into_inner()) = None;
        *sink_cell().lock().unwrap_or_else(|e| e.into_inner()) = self.prev_sink.clone();
    }
}

#[test]
fn rotates_past_size_cap_and_bounds_generations() {
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path().join("logs").join("daemon.log");

    for cycle in 0..3 {
        let (mut f, rotated) = open_and_rotate_at(&base, 32, 2).unwrap();
        if cycle == 0 {
            assert!(rotated.is_none());
        } else {
            assert!(rotated.is_some());
        }
        writeln!(f, "cycle-{cycle}-payload-exceeding-32-bytes-easily").unwrap();
    }
    assert!(base.exists());
    assert!(rotated_generation_path(&base, 1).exists());
    assert!(rotated_generation_path(&base, 2).exists());
    assert!(!rotated_generation_path(&base, 3).exists());
}

#[test]
fn open_and_rotate_refuses_empty_sentinel_and_resolves_state_root() {
    assert!(open_and_rotate_at(Path::new(""), 32, 2).is_err());

    let dir = tempfile::tempdir().unwrap();
    let _env = HomeEnv::new(None, Some(dir.path()));
    let resolved = default_daemon_log_path();
    assert_eq!(resolved, dir.path().join("logs").join("daemon.log"));
    assert!(!resolved.to_string_lossy().contains("kervan.sock"));
}

#[tokio::test]
async fn systemd_detection_and_make_writer_route_cleanly() {
    let _guard = SYSTEMD_ENV_LOCK.lock().await;
    let _sink_reset = SinkResetGuard::new();
    let _restore = EnvRestore(vec![
        ("JOURNAL_STREAM", std::env::var_os("JOURNAL_STREAM")),
        ("INVOCATION_ID", std::env::var_os("INVOCATION_ID")),
    ]);
    std::env::remove_var("JOURNAL_STREAM");
    std::env::remove_var("INVOCATION_ID");
    assert!(!is_systemd_managed());

    std::env::set_var("INVOCATION_ID", "abc123");
    assert!(is_systemd_managed());

    let dir = tempfile::tempdir().unwrap();
    let log_file = dir.path().join("logs").join("daemon.log");
    let (f, _) = open_and_rotate_at(&log_file, 1024, 2).unwrap();
    install_file_handle(f, log_file.clone(), None, false, false);

    {
        let mut writer = DaemonMakeWriter.make_writer();
        writeln!(writer, "hello-daemon-make-writer").unwrap();
        writer.flush().unwrap();
    }
    let body = fs::read_to_string(&log_file).unwrap();
    assert!(body.contains("hello-daemon-make-writer"));

    // Active file sink populates log_sink = "file" and resolved log_path.
    let mut val = serde_json::json!({"uptime_s": 10});
    extend_payload(&mut val).await;
    assert_eq!(val["log_sink"], serde_json::json!("file"));
    assert_eq!(
        val["log_path"],
        serde_json::json!(log_file.to_string_lossy())
    );
}

#[tokio::test]
async fn fallback_reports_stderr_without_home_or_file_sink() {
    let _guard = SYSTEMD_ENV_LOCK.lock().await;
    let _sink_reset = SinkResetGuard::new();
    let _restore = EnvRestore(vec![
        ("JOURNAL_STREAM", std::env::var_os("JOURNAL_STREAM")),
        ("INVOCATION_ID", std::env::var_os("INVOCATION_ID")),
    ]);
    std::env::remove_var("JOURNAL_STREAM");
    std::env::remove_var("INVOCATION_ID");

    USE_FILE_SINK.store(false, Ordering::Relaxed);
    *file_cell().lock().unwrap_or_else(|e| e.into_inner()) = None;
    *sink_cell().lock().unwrap_or_else(|e| e.into_inner()) = ActiveSinkState {
        kind: "stderr".to_string(),
        path: None,
        rotated_at: None,
    };

    let _env = HomeEnv::new(None, None);
    assert!(default_daemon_log_path().as_os_str().is_empty());
    let mut val = serde_json::json!({"uptime_s": 1});
    extend_payload(&mut val).await;
    assert_eq!(val["log_sink"], serde_json::json!("stderr"));
    assert_eq!(val["log_path"], serde_json::Value::Null);
}

#[cfg(unix)]
#[test]
fn refuses_symlink_log_path_and_enforces_private_modes() {
    use std::os::unix::fs::{symlink, PermissionsExt};
    let dir = tempfile::tempdir().unwrap();
    let logs = dir.path().join("logs");
    fs::create_dir_all(&logs).unwrap();
    let target = dir.path().join("outside.txt");
    fs::write(&target, "keep-me").unwrap();
    let log_link = logs.join("daemon.log");
    symlink(&target, &log_link).unwrap();

    assert!(open_and_rotate_at(&log_link, 1024, 2).is_err());
    assert_eq!(fs::read_to_string(&target).unwrap(), "keep-me");

    let real_log = logs.join("real.log");
    let (_f, _) = open_and_rotate_at(&real_log, 1024, 2).unwrap();
    assert_eq!(
        fs::metadata(&logs).unwrap().permissions().mode() & 0o777,
        0o700
    );
    assert_eq!(
        fs::metadata(&real_log).unwrap().permissions().mode() & 0o777,
        0o600
    );
}

#[tokio::test]
async fn current_snapshot_lazily_rotates_oversized_active_log() {
    let _guard = SYSTEMD_ENV_LOCK.lock().await;
    let _sink_reset = SinkResetGuard::new();
    let dir = tempfile::tempdir().unwrap();
    let log_file = dir.path().join("logs").join("daemon.log");
    let (mut f, _) = open_and_rotate_at(&log_file, DEFAULT_LOG_MAX_BYTES, 2).unwrap();
    f.write_all(&vec![b'x'; DEFAULT_LOG_MAX_BYTES as usize])
        .unwrap();
    f.flush().unwrap();
    install_file_handle(f, log_file.clone(), None, false, false);

    let snap = current_snapshot();
    assert_eq!(snap.log_sink, "file");
    assert!(snap.log_rotated_at.is_some());
    assert!(rotated_generation_path(&log_file, 1).exists());
    assert!(snap.log_bytes.is_some_and(|b| b < DEFAULT_LOG_MAX_BYTES));
}
