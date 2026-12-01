//! Scanning, the marker and the `health` fragment: what the directory says.

use super::test_support::*;
use super::*;
use crate::brand_home::test_env::HomeEnv;
use std::fs;
use tempfile::TempDir;

#[test]
fn the_newest_artifact_is_reported_and_the_older_one_is_only_counted() {
    let dir = TempDir::new().unwrap();
    let crash = dir.path().join("crash");
    let older = artifact(&crash, "20261130T120000.000Z", 111, "older panic");
    let newest = artifact(
        &crash,
        "20261130T210650.123Z",
        4242,
        "deliberate crash\nframe 2",
    );

    let report = scan_dir(&crash);

    let crash_summary = report.last_crash.clone().expect("newest artifact reported");
    assert_eq!(crash_summary.pid, 4242);
    assert_eq!(crash_summary.version, "2026.11.7");
    assert_eq!(crash_summary.timestamp, "2026-11-30T21:06:50+00:00");
    assert_eq!(crash_summary.message, "deliberate crash");
    assert_eq!(
        report.last_crash_name.as_deref(),
        Some("20261130T210650.123Z-4242.json")
    );
    assert_eq!(report.other_artifacts, 1);
    assert!(report.is_news());
    // Reporting is never destructive.
    assert!(older.exists());
    assert!(newest.exists());
}

#[test]
fn a_name_that_is_not_the_hooks_shape_never_becomes_the_last_crash() {
    // `notes.json` sorts after `2026…` and a directory named `zzz.json` after
    // both: without the name check the genuine crash is buried *and* recorded
    // as reported, so no boot ever announces it.
    let dir = TempDir::new().unwrap();
    let crash = dir.path().join("crash");
    artifact(&crash, "20261130T210650.123Z", 4242, "the real crash");
    fs::write(
        crash.join("notes.json"),
        serde_json::to_vec(&serde_json::json!({ "message": "a note", "version": "9" })).unwrap(),
    )
    .unwrap();

    let report = scan_dir(&crash);

    let summary = report.last_crash.clone().expect("artifact reported");
    assert_eq!(summary.message, "the real crash");
    assert_eq!(summary.pid, 4242);
    assert_eq!(
        report.reported_artifacts(),
        1,
        "the note is not an artifact"
    );
}

#[test]
fn a_symlink_is_not_followed() {
    let dir = TempDir::new().unwrap();
    let crash = dir.path().join("crash");
    fs::create_dir_all(&crash).unwrap();
    let outside = dir.path().join("outside.json");
    fs::write(
        &outside,
        serde_json::to_vec(&serde_json::json!({ "message": "not a crash" })).unwrap(),
    )
    .unwrap();
    let link = crash.join("29990101T000000.000Z-9.json");
    #[cfg(unix)]
    std::os::unix::fs::symlink(&outside, &link).unwrap();
    #[cfg(not(unix))]
    fs::copy(&outside, &link).unwrap();

    let report = scan_dir(&crash);

    #[cfg(unix)]
    assert!(report.last_crash.is_none(), "a symlink is not an artifact");
    #[cfg(not(unix))]
    assert!(report.last_crash.is_some(), "a copy is a regular file");
    assert!(outside.exists());
}

#[test]
fn a_missing_or_unreadable_directory_is_silence() {
    let dir = TempDir::new().unwrap();
    assert_eq!(scan_dir(&dir.path().join("absent")), CrashReport::default());
    // A *file* where the directory should be is equally unremarkable.
    let not_a_dir = dir.path().join("crash");
    fs::write(&not_a_dir, "not a directory").unwrap();
    assert_eq!(scan_dir(&not_a_dir), CrashReport::default());
}

#[test]
fn scanning_with_a_planted_state_root_reads_that_directory() {
    let temp = TempDir::new().unwrap();
    let state = temp.path().join("state");
    artifact(
        &state.join("crash"),
        "20261130T210650.123Z",
        4242,
        "answer to everything",
    );
    let _env = HomeEnv::new(None, Some(&state));

    let report = scan();

    assert_eq!(report.last_crash.expect("crash found").pid, 4242);
}
#[test]
fn no_state_root_means_no_scan() {
    let _env = HomeEnv::new(None, None);
    assert_eq!(scan(), CrashReport::default());
    assert!(crash_dir().is_none());
}
