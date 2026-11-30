//! Tests for [`super`] — crash-artifact scanning and reporting (#807).

use super::*;
use crate::brand_home::test_env::HomeEnv;
use std::fs;
use tempfile::TempDir;

fn artifact(dir: &Path, stamp: &str, pid: u32, message: &str) -> PathBuf {
    fs::create_dir_all(dir).unwrap();
    let path = dir.join(format!("{stamp}-{pid}.json"));
    let body = serde_json::json!({
        "message": message,
        "backtrace": "full backtrace stays on disk",
        "version": "2026.11.7",
        "pid": pid,
        "timestamp": "2026-11-30T21:06:50+00:00",
    });
    fs::write(&path, serde_json::to_vec_pretty(&body).unwrap()).unwrap();
    path
}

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
    assert_eq!(report.other_artifacts, 1);
    assert_eq!(report.unreported, 2);
    // Reporting is never destructive.
    assert!(older.exists());
    assert!(newest.exists());
}

#[test]
fn a_reported_artifact_is_not_counted_as_new_again() {
    let dir = TempDir::new().unwrap();
    let crash = dir.path().join("crash");
    artifact(&crash, "20261130T210650.123Z", 4242, "boom");
    let report = scan_dir(&crash);
    assert_eq!(report.unreported, 1);

    mark_reported(&crash, &report);

    let again = scan_dir(&crash);
    assert_eq!(again.unreported, 0);
    assert!(again.last_crash.is_some(), "still reported, just not new");
}

#[test]
fn the_marker_never_outgrows_its_bound() {
    let dir = TempDir::new().unwrap();
    let crash = dir.path().join("crash");
    fs::create_dir_all(&crash).unwrap();
    for index in 0..(MAX_REMEMBERED + 10) {
        artifact(&crash, &format!("20261130T2106{index:02}.000Z"), 1, "boom");
    }
    mark_reported(&crash, &scan_dir(&crash));
    mark_reported(&crash, &scan_dir(&crash));
    assert!(read_marker(&crash.join(MARKER_FILE)).len() <= MAX_REMEMBERED + 1);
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
    #[cfg(unix)]
    std::os::unix::fs::symlink(&outside, crash.join("29990101T000000.000Z-9.json")).unwrap();
    #[cfg(not(unix))]
    fs::copy(&outside, crash.join("29990101T000000.000Z-9.json")).unwrap();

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
fn a_malformed_artifact_still_names_a_time_and_pid_from_its_name() {
    let dir = TempDir::new().unwrap();
    let crash = dir.path().join("crash");
    fs::create_dir_all(&crash).unwrap();
    fs::write(crash.join("20261130T210650.123Z-77.json"), "{not json").unwrap();

    let report = scan_dir(&crash);

    let summary = report.last_crash.expect("artifact still reported");
    assert_eq!(summary.pid, 77);
    assert_eq!(summary.timestamp, "20261130T210650.123Z");
    assert_eq!(summary.version, "unknown");
    assert_eq!(summary.message, "(panic message unavailable)");
}

#[test]
fn the_message_is_one_capped_line() {
    let dir = TempDir::new().unwrap();
    let crash = dir.path().join("crash");
    let long = "x".repeat(MAX_MESSAGE_CHARS + 50);
    artifact(
        &crash,
        "20261130T210650.123Z",
        5,
        &format!("{long}\nsecond line"),
    );

    let summary = scan_dir(&crash).last_crash.unwrap();

    assert!(summary.message.ends_with('…'));
    assert_eq!(summary.message.chars().count(), MAX_MESSAGE_CHARS + 1);
    assert!(!summary.message.contains('\n'));
}

#[test]
fn the_payload_never_carries_a_backtrace() {
    let dir = TempDir::new().unwrap();
    let crash = dir.path().join("crash");
    artifact(&crash, "20261130T210650.123Z", 5, "boom");
    let payload = scan_dir(&crash).payload();
    let text = payload.to_string();
    assert!(text.contains("boom"));
    assert!(!text.contains("full backtrace stays on disk"));
    assert_eq!(payload["crash_artifacts"], serde_json::json!(1));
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
fn nothing_crashed_is_an_explicit_null_not_a_missing_key() {
    // A client must be able to tell "no crash" from "this daemon predates the
    // field" without guessing.
    let payload = CrashReport::default().payload();
    assert_eq!(payload["last_crash"], serde_json::json!(null));
    assert_eq!(payload["crash_artifacts"], serde_json::json!(0));
    assert_eq!(payload["crash_unreported"], serde_json::json!(0));
}

#[test]
fn the_fragment_is_folded_into_an_existing_health_payload() {
    let dir = TempDir::new().unwrap();
    let crash = dir.path().join("crash");
    artifact(&crash, "20261130T210650.123Z", 4242, "boom");
    let report = scan_dir(&crash);
    let mut health = serde_json::json!({ "uptime_s": 90, "live_sessions": 2 });

    extend_payload(&mut health, &report);

    // Additive: the daemon's own counters survive untouched.
    assert_eq!(health["uptime_s"], serde_json::json!(90));
    assert_eq!(health["live_sessions"], serde_json::json!(2));
    assert_eq!(health["last_crash"]["pid"], serde_json::json!(4242));
    assert_eq!(health["crash_artifacts"], serde_json::json!(1));
}

#[test]
fn folding_into_a_non_object_is_a_no_op() {
    // The health reply's shape is not this module's contract to enforce.
    let mut payload = serde_json::json!(["not", "an", "object"]);
    extend_payload(&mut payload, &CrashReport::default());
    assert_eq!(payload, serde_json::json!(["not", "an", "object"]));
}

#[test]
fn an_oversized_marker_is_clamped_on_the_next_write() {
    // The artifact list is capped before it is merged, but a marker that is
    // already oversized (hand-edited, or written by a future version with a
    // bigger bound) must not stay that way: the second clamp is what keeps the
    // file from growing without limit.
    let dir = TempDir::new().unwrap();
    let crash = dir.path().join("crash");
    fs::create_dir_all(&crash).unwrap();
    let names: Vec<String> = (0..(MAX_REMEMBERED + 20))
        .map(|index| format!("20261130T2106{index:03}.000Z-1.json"))
        .collect();
    fs::write(
        crash.join(MARKER_FILE),
        serde_json::to_vec(&serde_json::json!({ "reported": names })).unwrap(),
    )
    .unwrap();
    let report = CrashReport {
        last_crash: None,
        other_artifacts: 1,
        unreported: 0,
    };

    mark_reported(&crash, &report);

    assert_eq!(read_marker(&crash.join(MARKER_FILE)).len(), MAX_REMEMBERED);
}

#[test]
fn a_message_carrying_a_credential_is_scrubbed_before_it_leaves_the_process() {
    // The hook scrubs on the way in; this is the second pass on the way out, so
    // an artifact written by an older release still cannot leak through
    // `health`. The whole key must be gone, not half of it.
    let dir = TempDir::new().unwrap();
    let crash = dir.path().join("crash");
    artifact(
        &crash,
        "20261130T210650.123Z",
        7,
        "provider said: bad key sk-abcdefghij0123456789ABCDEF",
    );

    let summary = scan_dir(&crash).last_crash.expect("artifact reported");

    assert!(
        summary.message.contains("[REDACTED_SECRET]"),
        "message was: {}",
        summary.message
    );
    assert!(!summary.message.contains("sk-abc"));
    assert!(!summary.message.contains("0123456789"));
}
