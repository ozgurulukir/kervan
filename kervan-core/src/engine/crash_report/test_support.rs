//! Fixtures shared by the crash-report test modules.
//!
//! One copy of `artifact()`, not three: a fixture that drifts between test
//! modules makes a passing test prove nothing about the other module.

use super::marker::MARKER_FILE;
use std::fs;
use std::path::{Path, PathBuf};

pub(super) fn artifact(dir: &Path, stamp: &str, pid: u32, message: &str) -> PathBuf {
    let body = serde_json::json!({
        "message": message,
        "backtrace": "full backtrace stays on disk",
        "version": "2026.11.7",
        "pid": pid,
        "timestamp": "2026-11-30T21:06:50+00:00",
    });
    artifact_body(dir, stamp, pid, body)
}

pub(super) fn artifact_body(dir: &Path, stamp: &str, pid: u32, body: serde_json::Value) -> PathBuf {
    fs::create_dir_all(dir).unwrap();
    let path = dir.join(format!("{stamp}-{pid}.json"));
    fs::write(&path, serde_json::to_vec_pretty(&body).unwrap()).unwrap();
    path
}

/// Plant a marker as an earlier boot would have left it.
pub(super) fn file_name(path: &Path) -> String {
    path.file_name().unwrap().to_string_lossy().into_owned()
}

/// Plant a marker as an earlier boot would have left it.
pub(super) fn seed_marker(dir: &Path, names: &[String]) {
    fs::write(
        dir.join(MARKER_FILE),
        serde_json::to_vec(&serde_json::json!({ "reported": names })).unwrap(),
    )
    .unwrap();
}

/// Marker names strictly older than `newest`.
pub(super) fn older_names(count: usize) -> Vec<String> {
    (0..count)
        .map(|index| format!("20261130T21{index:02}00.000Z-1.json"))
        .collect()
}
