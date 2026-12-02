//! Process-wide logging setup for the `kervan-core` and `kervan-team`
//! entry points.
//!
//! `RUST_LOG` carries tracing filter directives (default `info`) and
//! `KERVAN_LOG_FORMAT=json` selects structured JSON lines. Both are read once
//! at startup. The subscriber writes to stderr, which daemon mode redirects to
//! its own log file; program output on stdout is never touched.

use std::env;
use std::path::{Path, PathBuf};
use std::sync::Once;

use tracing_subscriber::filter::LevelFilter;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;
use tracing_subscriber::EnvFilter;

use crate::mesh::wire_scrubber::WireScrubber;

/// Filter directive used when `RUST_LOG` is unset or blank.
pub const DEFAULT_LOG_FILTER: &str = "info";

/// Output format selected by `KERVAN_LOG_FORMAT`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LogFormat {
    /// Human-readable text (default).
    Text,
    /// Structured JSON lines.
    Json,
}

/// Parse `KERVAN_LOG_FORMAT`. Only `json` (case-insensitive, surrounding
/// whitespace ignored) selects JSON; unset or any other value keeps text.
pub fn parse_log_format(value: Option<&str>) -> LogFormat {
    match value {
        Some(value) if value.trim().eq_ignore_ascii_case("json") => LogFormat::Json,
        _ => LogFormat::Text,
    }
}

/// Resolve the filter directive: `RUST_LOG` wins, blank or unset falls back to
/// [`DEFAULT_LOG_FILTER`]. Pure helper, so it can be pinned without mutating
/// the process environment.
pub fn resolve_filter(rust_log: Option<&str>) -> &str {
    match rust_log {
        Some(value) if !value.trim().is_empty() => value,
        _ => DEFAULT_LOG_FILTER,
    }
}

/// Build an `EnvFilter` from the resolved directive. Invalid directives are
/// dropped lossily; the configured default still applies.
pub fn build_filter(rust_log: Option<&str>) -> EnvFilter {
    EnvFilter::builder()
        .with_default_directive(LevelFilter::INFO.into())
        .parse_lossy(resolve_filter(rust_log))
}

/// Emit an operational lifecycle line through `tracing` so it carries a
/// timestamp and can be correlated with structured context. The message text
/// is preserved verbatim — operators grep these strings. Callers add context
/// fields before the message, e.g. `log_lifecycle!(info, session_id = %id,
/// "Client connected")`.
///
/// The helper adds only `kind = "lifecycle"` on its own. Callers add only
/// identifiers and workspace paths already in scope at the call site; no
/// credential is ever captured implicitly. Library callers use
/// `crate::log_lifecycle!`; bin-crate callers use `kervan_core::log_lifecycle!`.
#[macro_export]
macro_rules! log_lifecycle {
    ($level:ident, $($arg:tt)*) => {
        ::tracing::$level!(kind = "lifecycle", $($arg)*)
    };
}

/// Shared formatter builders: `init()` and the behavioral tests must assert
/// the same wire shape the daemon actually emits.
fn text_layer<S, W>(writer: W) -> Box<dyn tracing_subscriber::Layer<S> + Send + Sync>
where
    S: tracing::Subscriber + for<'a> tracing_subscriber::registry::LookupSpan<'a>,
    W: for<'a> tracing_subscriber::fmt::MakeWriter<'a> + Send + Sync + 'static,
{
    Box::new(
        tracing_subscriber::fmt::layer()
            .with_ansi(false)
            .with_writer(writer),
    )
}

fn json_layer<S, W>(writer: W) -> Box<dyn tracing_subscriber::Layer<S> + Send + Sync>
where
    S: tracing::Subscriber + for<'a> tracing_subscriber::registry::LookupSpan<'a>,
    W: for<'a> tracing_subscriber::fmt::MakeWriter<'a> + Send + Sync + 'static,
{
    Box::new(
        tracing_subscriber::fmt::layer()
            .json()
            // Fields at the top level, so `kind` / `session_id` / `client_id`
            // / `cwd` can be queried without unwrapping a nested object.
            .flatten_event(true)
            .with_writer(writer),
    )
}

static INIT: Once = Once::new();

/// Install the global subscriber exactly once. Later calls are no-ops, so
/// library consumers can call this defensively.
pub fn init() {
    INIT.call_once(|| {
        let format = parse_log_format(env::var("KERVAN_LOG_FORMAT").ok().as_deref());
        let filter = build_filter(env::var("RUST_LOG").ok().as_deref());
        let registry = tracing_subscriber::registry().with(filter);
        // Route tracing through DaemonMakeWriter (state-root file when detached, stderr otherwise).
        let result = match format {
            LogFormat::Text => registry
                .with(text_layer(crate::engine::log_sink::DaemonMakeWriter))
                .try_init(),
            LogFormat::Json => registry
                .with(json_layer(crate::engine::log_sink::DaemonMakeWriter))
                .try_init(),
        };
        let _ = result;
    });
}

/// Install a fail-safe panic hook that writes a JSON crash artifact under the
/// brand-home state dir (#777). Idempotent: a second call is a no-op. The
/// previous hook still runs, so the journal keeps its usual panic line.
pub fn install_panic_hook() {
    static INSTALLED: Once = Once::new();
    INSTALLED.call_once(|| {
        let root = crate::brand_home::home_opt().unwrap_or_default();
        install_panic_hook_in(root, "bin");
    });
}

/// Hook variant with an injected state root and process role.
///
/// Tests install this with a tempdir so a parallel `#[should_panic]` cannot
/// write into the operator's real state root (#847). The root is captured at
/// install time, not looked up at panic time. Unlike the public entry point
/// this is deliberately not `Once`: a test installs it, then restores the
/// previous hook itself.
pub(crate) fn install_panic_hook_in(root: PathBuf, role: &'static str) {
    install_panic_hook_with(move |message, backtrace| {
        write_crash_artifact_in(&root, role, message, backtrace)
    });
}

fn install_panic_hook_with(write: impl Fn(&str, &str) -> Option<PathBuf> + Send + Sync + 'static) {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let message = panic_message(info).to_string();
        let backtrace = std::backtrace::Backtrace::force_capture().to_string();
        // A failure inside the hook must never abort the process a second
        // time: the artifact is best-effort, not an invariant.
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _ = write(&message, &backtrace);
        }));
        previous(info);
    }));
}

/// Only the two standard payload shapes are readable; `panic_any` payloads
/// are deliberately reduced to a marker instead of being formatted (they can
/// be arbitrary operator data).
fn panic_message<'a>(info: &'a std::panic::PanicHookInfo<'a>) -> &'a str {
    let payload = info.payload();
    if let Some(text) = payload.downcast_ref::<&str>() {
        text
    } else if let Some(text) = payload.downcast_ref::<String>() {
        text.as_str()
    } else {
        "non-string panic payload"
    }
}

#[derive(serde::Serialize)]
struct CrashArtifactBody<'a> {
    // Field order matters (#823): small summary fields precede `backtrace`.
    version: &'a str,
    role: &'a str,
    pid: u32,
    timestamp: String,
    message: String,
    backtrace: String,
}

/// Write `<state root>/crash/<timestamp>-<pid>.json` (#669, #823). Kept for
/// callers that want the normal state-root resolution; the production hook
/// pins the root at install time through `install_panic_hook_in` instead.
#[cfg(test)]
pub(crate) fn write_crash_artifact(message: &str, backtrace: &str) -> Option<PathBuf> {
    let root = crate::brand_home::home_opt().unwrap_or_default();
    write_crash_artifact_in(&root, "bin", message, backtrace)
}

/// Write an artifact under an explicit state root with an explicit process
/// role. `role = "test"` artifacts are ignored by the crash scan so a test
/// panic never surfaces as the operator's "Last crash" (#847).
pub(crate) fn write_crash_artifact_in(
    root: &Path,
    role: &str,
    message: &str,
    backtrace: &str,
) -> Option<PathBuf> {
    if root.as_os_str().is_empty() {
        return None;
    }
    let now = chrono::Utc::now();
    let stamp = now.format("%Y%m%dT%H%M%S%.3fZ");
    let path = root.join(format!("crash/{stamp}-{}.json", std::process::id()));
    if std::fs::create_dir_all(path.parent()?).is_err() {
        return None;
    }
    let scrubber = WireScrubber::default();
    let msg = crate::engine::crash_report::strip_format_controls(message);
    let bt = crate::engine::crash_report::strip_format_controls(backtrace);
    let body = CrashArtifactBody {
        version: env!("CARGO_PKG_VERSION"),
        role,
        pid: std::process::id(),
        timestamp: now.to_rfc3339(),
        message: scrubber.scrub_text(&msg),
        backtrace: scrubber.scrub_text(&bt),
    };
    let bytes = serde_json::to_vec_pretty(&body).ok()?;
    std::fs::write(&path, bytes).ok()?;
    let _ = crate::platform::perms::secure_file(&path);
    Some(path)
}

#[cfg(test)]
mod tests {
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
        let value: serde_json::Value =
            serde_json::from_str(line).expect("one JSON object per event");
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
        let matching: Vec<_> = std::fs::read_dir(dir.path().join("crash"))
            .expect("crash dir exists")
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
}
