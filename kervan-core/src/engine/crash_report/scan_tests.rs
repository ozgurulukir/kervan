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

#[test]
fn a_directory_past_the_scan_cap_sets_scan_truncated() {
    let dir = TempDir::new().unwrap();
    let crash = dir.path().join("crash");
    artifact(&crash, "20261130T210650.123Z", 7, "real crash");
    assert!(!scan_dir(&crash).scan_truncated);

    for i in 0..=MAX_SCANNED_ENTRIES {
        fs::write(crash.join(format!("junk-{i:05}.tmp")), "").unwrap();
    }
    let report = scan_dir(&crash);
    assert!(report.scan_truncated);
}

#[test]
fn rotation_archives_reported_excess_and_keeps_unreported_artifacts() {
    let dir = TempDir::new().unwrap();
    let crash = dir.path().join("crash");
    fs::create_dir_all(&crash).unwrap();

    // Create MAX_RETAINED_CRASH_FILES + 5 older artifacts, mark that whole
    // batch reported (eligible for rotation), then plant one newer unreported
    // artifact.
    let mut batch_names = Vec::new();
    for i in 0..(MAX_RETAINED_CRASH_FILES + 5) {
        let p = artifact(
            &crash,
            &format!("20261130T01{i:02}00.000Z"),
            i as u32 + 1,
            "old",
        );
        batch_names.push(file_name(&p));
    }
    seed_marker(&crash, &batch_names);
    let unreported = artifact(&crash, "20261201T000000.000Z", 999, "unreported");

    rotate::rotate_reported(&crash);

    let archive = fs::read_to_string(crash.join(rotate::ARCHIVE_FILE)).unwrap();
    assert_eq!(archive.lines().count(), 6);
    assert!(unreported.exists(), "unreported artifact must stay on disk");

    let remaining = scan_dir(&crash);
    assert_eq!(remaining.reported_artifacts(), MAX_RETAINED_CRASH_FILES);
    assert_eq!(remaining.last_crash.unwrap().message, "unreported");
}

#[test]
fn rotation_does_nothing_when_nothing_was_ever_announced() {
    let dir = TempDir::new().unwrap();
    let crash = dir.path().join("crash");
    for i in 0..(MAX_RETAINED_CRASH_FILES + 4) {
        artifact(&crash, &format!("20261130T02{i:02}00.000Z"), 1, "boom");
    }
    rotate::rotate_reported(&crash);
    assert!(!crash.join(rotate::ARCHIVE_FILE).exists());
    assert_eq!(
        scan_dir(&crash).reported_artifacts(),
        MAX_RETAINED_CRASH_FILES + 4
    );
}

#[test]
fn rotation_keeps_artifacts_when_archive_cannot_be_opened() {
    let dir = TempDir::new().unwrap();
    let crash = dir.path().join("crash");
    let mut names = Vec::new();
    for i in 0..(MAX_RETAINED_CRASH_FILES + 3) {
        let p = artifact(&crash, &format!("20261130T03{i:02}00.000Z"), 1, "boom");
        names.push(file_name(&p));
    }
    seed_marker(&crash, &names);
    fs::create_dir_all(crash.join(rotate::ARCHIVE_FILE)).unwrap();

    rotate::rotate_reported(&crash);
    assert_eq!(
        scan_dir(&crash).reported_artifacts(),
        MAX_RETAINED_CRASH_FILES + 3
    );
}

#[cfg(unix)]
#[test]
fn rotation_refuses_symlink_archive_target() {
    let dir = TempDir::new().unwrap();
    let crash = dir.path().join("crash");
    let target = dir.path().join("protected.txt");
    fs::write(&target, "untouched").unwrap();
    let mut names = Vec::new();
    for i in 0..(MAX_RETAINED_CRASH_FILES + 2) {
        let p = artifact(&crash, &format!("20261130T04{i:02}00.000Z"), 1, "boom");
        names.push(file_name(&p));
    }
    seed_marker(&crash, &names);
    std::os::unix::fs::symlink(&target, crash.join(rotate::ARCHIVE_FILE)).unwrap();

    rotate::rotate_reported(&crash);
    assert_eq!(fs::read_to_string(&target).unwrap(), "untouched");
    assert_eq!(
        scan_dir(&crash).reported_artifacts(),
        MAX_RETAINED_CRASH_FILES + 2
    );
}

#[test]
fn a_test_panic_artifact_never_surfaces_as_the_last_crash() {
    let dir = TempDir::new().unwrap();
    crate::logging::write_crash_artifact_in(dir.path(), "test", "test-only panic", "frame")
        .expect("artifact written");
    let crash = dir.path().join("crash");

    let report = scan_dir(&crash);

    assert!(report.last_crash.is_none(), "no real process crashed");
    assert_eq!(report.reported_artifacts(), 0);
    assert!(!report.is_news());
    // Test panics live in a subdirectory the shallow scan never descends
    // into, so no artifact body has to be read to learn its role (#862).
    assert_eq!(fs::read_dir(&crash).unwrap().count(), 1);
    assert_eq!(
        fs::read_dir(crash.join("test")).unwrap().count(),
        1,
        "the test artifact stays for forensics under crash/test"
    );
}

#[test]
fn a_real_crash_still_wins_over_a_newer_test_artifact() {
    let dir = TempDir::new().unwrap();
    let crash = dir.path().join("crash");
    artifact(&crash, "20000101T000000.000Z", 7, "real crash");
    // Current wall-clock stamp sorts after the fixture above.
    crate::logging::write_crash_artifact_in(dir.path(), "test", "later test panic", "frame")
        .expect("artifact written");

    let report = scan_dir(&crash);

    let summary = report.last_crash.as_ref().expect("real crash reported");
    assert_eq!(summary.message, "real crash");
    assert_eq!(summary.pid, 7);
    assert_eq!(report.reported_artifacts(), 1);
}

/// Before test artifacts moved to `crash/test/`, an older build could leave a
/// `role: "test"` file in the root. It must still lose to a real crash (#847).
#[test]
fn a_legacy_root_test_artifact_never_becomes_the_last_crash() {
    let dir = TempDir::new().unwrap();
    let crash = dir.path().join("crash");
    artifact(&crash, "20261130T200000.000Z", 7, "real crash");
    let newer_test = artifact_body(
        &crash,
        "20261130T210650.123Z",
        1,
        serde_json::json!({
            "role": "test",
            "message": "test-only panic",
            "version": "2026.11.7",
            "pid": 1,
        }),
    );

    let report = scan_dir(&crash);

    let summary = report.last_crash.as_ref().expect("real crash reported");
    assert_eq!(summary.message, "real crash");
    assert_eq!(summary.pid, 7);
    assert_eq!(report.other_artifacts, 0);
    assert!(
        newer_test.exists(),
        "legacy test artifact stays for forensics"
    );
}

#[test]
fn rotation_keeps_an_older_unreported_artifact_but_archives_a_reported_one() {
    let dir = TempDir::new().unwrap();
    let crash = dir.path().join("crash");
    // The oldest artifact was never announced; every newer one was. With 34
    // artifacts the two oldest sit in the excess window, so only the reported
    // one of the pair may be archived.
    let unreported = artifact(&crash, "20261101T000000.000Z", 1, "never announced");
    let mut reported_names = Vec::new();
    for minute in 0..(MAX_RETAINED_CRASH_FILES + 1) {
        let path = artifact(
            &crash,
            &format!("20261130T21{minute:02}00.000Z"),
            minute as u32 + 2,
            "announced",
        );
        reported_names.push(file_name(&path));
    }
    seed_marker(&crash, &reported_names);

    rotate::rotate_reported(&crash);

    assert!(
        unreported.exists(),
        "unreported artifact must survive rotation"
    );
    assert!(
        !crash.join(&reported_names[0]).exists(),
        "reported old artifact must be archived and removed"
    );
    let archive = fs::read_to_string(crash.join(rotate::ARCHIVE_FILE)).unwrap();
    assert_eq!(archive.lines().count(), 1);
}
