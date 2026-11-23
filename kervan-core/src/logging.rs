//! Process-wide logging setup for the `kervan-core` and `kervan-team`
//! entry points.
//!
//! `RUST_LOG` carries tracing filter directives (default `info`) and
//! `KERVAN_LOG_FORMAT=json` selects structured JSON lines. Both are read once
//! at startup. The subscriber writes to stderr, which daemon mode redirects to
//! its own log file; program output on stdout is never touched.

use std::env;
use std::sync::Once;

use tracing_subscriber::filter::LevelFilter;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;
use tracing_subscriber::EnvFilter;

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

static INIT: Once = Once::new();

/// Install the global subscriber exactly once. Later calls are no-ops, so
/// library consumers can call this defensively.
pub fn init() {
    INIT.call_once(|| {
        let format = parse_log_format(env::var("KERVAN_LOG_FORMAT").ok().as_deref());
        let filter = build_filter(env::var("RUST_LOG").ok().as_deref());
        let registry = tracing_subscriber::registry().with(filter);
        // Pin stderr explicitly: `fmt::layer()` defaults to stdout in this
        // subscriber version, and daemon mode redirects stdout to /dev/null.
        // The `io::stderr` function (not a cached handle) re-resolves fd 2 per
        // event, so logs follow the daemon's stderr redirect to its log file.
        let result = match format {
            LogFormat::Text => registry
                .with(
                    tracing_subscriber::fmt::layer()
                        .with_ansi(false)
                        .with_writer(std::io::stderr),
                )
                .try_init(),
            LogFormat::Json => registry
                .with(
                    tracing_subscriber::fmt::layer()
                        .json()
                        .with_writer(std::io::stderr),
                )
                .try_init(),
        };
        // An embedder may already own the global subscriber; our events then
        // flow through theirs, which is a valid outcome — not a startup error.
        let _ = result;
    });
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
