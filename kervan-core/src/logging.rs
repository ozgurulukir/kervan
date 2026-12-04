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
    // Test panics live in their own subdirectory so a scan never has to read
    // every artifact body just to discover its role (#862).
    let crash_dir = if role == "test" {
        root.join("crash/test")
    } else {
        root.join("crash")
    };
    let path = crash_dir.join(format!("{stamp}-{}.json", std::process::id()));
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
#[path = "logging_tests.rs"]
mod tests;
