//! Build identity and half-upgrade detection, ported from
//! `gateways/web/src/buildIdentity.ts` to the Rust binary.
//!
//! A compiled binary does not load source modules at runtime, so a newer
//! `src/*.rs` file means the running binary predates the source: the warning
//! asks for a rebuild and restart rather than a restart alone. On installs
//! there is no checkout to watch (#1297), so the deployed artifacts are
//! watched too: the running executable and the served UI bundle. A deployed
//! file replaced after `started_at` means this process holds the old bytes
//! (binary) or may serve a stale bundle, and only a restart picks it up.

use chrono::{DateTime, SecondsFormat, Utc};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

pub const STALENESS_INTERVAL: Duration = Duration::from_secs(60);
pub const MAX_NAMED_FILES: usize = 8;

#[derive(Clone, Copy, Debug)]
pub struct BuildIdentity {
    pub version: &'static str,
    pub started_at: SystemTime,
}

impl BuildIdentity {
    pub fn boot() -> Self {
        Self {
            version: env!("CARGO_PKG_VERSION"),
            started_at: SystemTime::now(),
        }
    }

    pub fn line(&self) -> String {
        format!(
            "kervan-web build {}, started {}",
            self.version,
            iso8601(self.started_at)
        )
    }
}

/// JS-compatible ISO-8601 UTC with exactly three fractional digits.
pub fn iso8601(time: SystemTime) -> String {
    DateTime::<Utc>::from(time).to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// `.rs` files under `src_dir` newer than `started_at`, absolute and sorted.
/// Unreadable directories and files that vanish before their metadata is read
/// are skipped: this is a diagnostic, never a startup failure.
pub fn newer_sources(src_dir: &Path, started_at: SystemTime) -> Vec<PathBuf> {
    let mut found = Vec::new();
    walk(src_dir, started_at, &mut found);
    found.sort();
    found
}

fn walk(dir: &Path, started_at: SystemTime, found: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if kind.is_dir() {
            walk(&path, started_at, found);
        } else if kind.is_file() && path.extension().is_some_and(|ext| ext == "rs") {
            if let Ok(true) = entry
                .metadata()
                .and_then(|meta| meta.modified())
                .map(|modified| modified > started_at)
            {
                found.push(std::path::absolute(&path).unwrap_or(path));
            }
        }
    }
}

/// True when `path` exists and was modified after `started_at`. Missing or
/// unreadable paths are quiet — this is a diagnostic, never a failure.
pub fn is_newer_than(path: &Path, started_at: SystemTime) -> bool {
    fs::metadata(path)
        .and_then(|meta| meta.modified())
        .is_ok_and(|modified| modified > started_at)
}

/// Newest mtime under `dir` (any file, recursive), or `None` when the tree
/// is absent or holds no file. Pure helper so the UI-assets cause is
/// fixture-testable without a running server.
pub fn newest_mtime_under(dir: &Path) -> Option<SystemTime> {
    let mut newest: Option<SystemTime> = None;
    fn visit(dir: &Path, newest: &mut Option<SystemTime>) {
        let Ok(entries) = fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_dir() {
                visit(&path, newest);
            } else if kind.is_file() {
                let modified = entry.metadata().and_then(|meta| meta.modified());
                if let Ok(modified) = modified {
                    if newest.is_none_or(|current| modified > current) {
                        *newest = Some(modified);
                    }
                }
            }
        }
    }
    visit(dir, &mut newest);
    newest
}

pub fn staleness_warning(src_dir: &Path, newer: &[PathBuf], started_at: SystemTime) -> String {
    let names: Vec<String> = newer
        .iter()
        .take(MAX_NAMED_FILES)
        .map(|path| {
            path.strip_prefix(src_dir)
                .unwrap_or(path)
                .display()
                .to_string()
        })
        .collect();
    let rest = newer.len() - names.len();
    let more = if rest > 0 {
        format!(" (+{rest} more)")
    } else {
        String::new()
    };
    format!(
        "STALE GATEWAY: {} src module(s) newer than this process (started {}): {}{}. \
         Rebuild and restart kervan-web to pick them up.",
        newer.len(),
        iso8601(started_at),
        names.join(", "),
        more
    )
}

pub use crate::staleness_watch::{
    detect_stale_causes, watch_roots_line, StaleCause, StalenessWatch,
};

#[cfg(test)]
#[path = "identity_tests.rs"]
mod tests;
