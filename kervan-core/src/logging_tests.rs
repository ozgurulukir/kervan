//! Behavioral tests for the logging subscriber and crash-artifact writer.

use super::*;
use std::io::Write;
use std::sync::{Arc, Mutex};

/// In-memory sink so a test observes the bytes the subscriber actually
/// wrote, not the source text of the macro.
struct CaptureWriter(Arc<Mutex<Vec<u8>>>);

impl Write for CaptureWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let mut guard = self.0.lock().unwrap_or_else(|e| e.into_inner());
        guard.extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn captured_output(json: bool, emit: impl FnOnce()) -> String {
    let buf = Arc::new(Mutex::new(Vec::new()));
    let writer = {
        let buf = Arc::clone(&buf);
        move || CaptureWriter(Arc::clone(&buf))
    };
    let subscriber = tracing_subscriber::registry().with(if json {
        json_layer(writer)
    } else {
        text_layer(writer)
    });
    tracing::subscriber::with_default(subscriber, emit);
    let bytes = buf.lock().unwrap_or_else(|e| e.into_inner()).clone();
    String::from_utf8(bytes).expect("subscriber writes UTF-8")
}

/// `YYYY-MM-DDTHH:MM:SS` prefix — the formatter appends fractional seconds
/// and `Z`, but the date/time core is what makes lines sortable.
fn has_iso_timestamp(line: &str) -> bool {
    line.as_bytes().windows(19).any(|w| {
        w[0..4].iter().all(u8::is_ascii_digit)
            && w[4] == b'-'
            && w[5..7].iter().all(u8::is_ascii_digit)
            && w[7] == b'-'
            && w[8..10].iter().all(u8::is_ascii_digit)
            && w[10] == b'T'
            && w[11..13].iter().all(u8::is_ascii_digit)
            && w[13] == b':'
            && w[14..16].iter().all(u8::is_ascii_digit)
            && w[16] == b':'
            && w[17..19].iter().all(u8::is_ascii_digit)
    })
}

#[test]
fn json_format_is_selected_only_by_the_json_value() {
    assert_eq!(parse_log_format(None), LogFormat::Text);
    assert_eq!(parse_log_format(Some("")), LogFormat::Text);
    assert_eq!(parse_log_format(Some("text")), LogFormat::Text);
    assert_eq!(parse_log_format(Some("json")), LogFormat::Json);
    assert_eq!(parse_log_format(Some("JSON")), LogFormat::Json);
    assert_eq!(parse_log_format(Some(" json ")), LogFormat::Json);
}

#[test]
fn rust_log_overrides_the_default_filter() {
    assert_eq!(resolve_filter(None), "info");
    assert_eq!(resolve_filter(Some("")), "info");
    assert_eq!(resolve_filter(Some("   ")), "info");
    assert_eq!(resolve_filter(Some("debug")), "debug");
    assert_eq!(
        resolve_filter(Some("kervan_core=trace,warn")),
        "kervan_core=trace,warn"
    );
}

#[test]
fn filter_directives_reach_the_env_filter() {
    assert_eq!(build_filter(None).max_level_hint(), Some(LevelFilter::INFO));
    assert_eq!(
        build_filter(Some("debug")).max_level_hint(),
        Some(LevelFilter::DEBUG)
    );
}

#[test]
fn lifecycle_event_carries_timestamp_and_structured_fields() {
    let output = captured_output(true, || {
        crate::log_lifecycle!(
            info,
            session_id = %"s-42",
            client_id = 7u64,
            cwd = %"/tmp/ws",
            "Client connecting to session"
        );
    });
    let line = output.trim();
    let value: serde_json::Value = serde_json::from_str(line).expect("one JSON object per event");
    assert!(
        has_iso_timestamp(value["timestamp"].as_str().unwrap_or("")),
        "missing ISO-8601 timestamp: {line}"
    );
    assert_eq!(value["level"], "INFO");
    assert_eq!(value["kind"], "lifecycle");
    assert_eq!(value["session_id"], "s-42");
    assert_eq!(value["client_id"], serde_json::json!(7));
    assert_eq!(value["cwd"], "/tmp/ws");
    assert_eq!(value["message"], "Client connecting to session");
}

#[test]
fn lifecycle_event_in_text_format_keeps_timestamp_and_wording() {
    let output = captured_output(false, || {
        crate::log_lifecycle!(warn, "[daemon] WARNING: could not write daemon meta");
    });
    assert!(
        has_iso_timestamp(&output),
        "text line has no timestamp: {output}"
    );
    assert!(output.contains("WARN"), "missing level: {output}");
    assert!(
        output.contains("kind=\"lifecycle\""),
        "missing kind: {output}"
    );
    assert!(
        output.contains("[daemon] WARNING: could not write daemon meta"),
        "operator-grepped wording changed: {output}"
    );
}

/// The panic hook is process-global: serialize tests that install one.
static PANIC_HOOK_LOCK: Mutex<()> = Mutex::new(());

#[test]
fn installed_hook_writes_a_json_crash_artifact_under_the_state_root() {
    let _lock = PANIC_HOOK_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().expect("tempdir");
    let previous = std::panic::take_hook();
    // Injected root + "test" role: a parallel `#[should_panic]` cannot
    // write into the operator's real state root (#847).
    install_panic_hook_in(dir.path().to_path_buf(), "test");
    let outcome = std::panic::catch_unwind(|| panic!("deliberate crash artifact test"));
    assert!(outcome.is_err());
    std::panic::set_hook(previous);

    // Other parallel `#[should_panic]` tests can also hit the hook while
    // it is installed, so filter by message rather than counting files.
    let matching: Vec<_> = std::fs::read_dir(dir.path().join("crash/test"))
        .expect("crash/test dir exists")
        .filter_map(|entry| {
            let path = entry.expect("readable entry").path();
            let body: serde_json::Value =
                serde_json::from_slice(&std::fs::read(&path).ok()?).ok()?;
            (body["message"] == serde_json::json!("deliberate crash artifact test"))
                .then_some((path, body))
        })
        .collect();
    assert_eq!(matching.len(), 1, "one panic, one artifact");
    let (path, body) = &matching[0];
    assert!(
        path.starts_with(dir.path()),
        "artifact stays under the state root"
    );
    assert_eq!(body["pid"], serde_json::json!(std::process::id()));
    assert_eq!(body["role"], serde_json::json!("test"));
    assert!(body["version"].is_string());
    assert!(body["timestamp"].is_string());
    assert!(body["backtrace"].is_string());
}

#[test]
fn crash_artifact_is_not_written_without_a_state_root() {
    let _env = crate::brand_home::test_env::HomeEnv::new(None, None);
    assert!(write_crash_artifact("boom", "frame").is_none());
}

#[test]
fn crash_artifact_redacts_credential_shaped_panic_text() {
    let dir = tempfile::tempdir().expect("tempdir");
    let _env = crate::brand_home::test_env::HomeEnv::new(Some(dir.path()), Some(dir.path()));
    let path = write_crash_artifact(
        "provider failed with api_key: \"sk-\u{200B}abcdefghijklmnopqrstuvwxyz012345\"",
        "frame",
    )
    .expect("artifact written");
    let body: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&path).expect("artifact readable"))
            .expect("artifact is JSON");
    let message = body["message"].as_str().expect("message is text");
    assert!(
        !message.contains("abcdefghijklmnopqrstuvwxyz012345"),
        "credential-shaped panic text must be redacted: {message}"
    );
    assert!(message.contains("[REDACTED_SECRET]"));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(&path)
                .expect("artifact metadata")
                .permissions()
                .mode()
                & 0o777,
            0o600,
            "crash artifacts must stay private to the operator"
        );
    }
}

#[test]
fn a_written_artifact_is_read_back_by_the_scan() {
    // The writer owns the file-name shape and the reader re-encodes it.
    // This is the one test that proves the two still agree.
    let dir = tempfile::tempdir().expect("tempdir");
    let _env = crate::brand_home::test_env::HomeEnv::new(Some(dir.path()), Some(dir.path()));
    let path = write_crash_artifact("round trip message", "frame").expect("artifact written");
    let report = crate::engine::crash_report::scan();
    let summary = report.last_crash.expect("scan finds the hook's artifact");
    assert_eq!(summary.message, "round trip message");
    assert_eq!(summary.pid, std::process::id());
    assert_eq!(summary.version, env!("CARGO_PKG_VERSION"));
    assert_eq!(
        report.last_crash_name.as_deref(),
        path.file_name().and_then(|name| name.to_str())
    );
}
