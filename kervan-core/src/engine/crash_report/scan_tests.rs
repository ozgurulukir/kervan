//! Scanning, the marker and the `health` fragment: what the directory says.

use super::*;
use crate::brand_home::test_env::HomeEnv;
use std::fs;
use tempfile::TempDir;

fn artifact(dir: &Path, stamp: &str, pid: u32, message: &str) -> PathBuf {
    let body = serde_json::json!({
        "message": message,
        "backtrace": "full backtrace stays on disk",
        "version": "2026.11.7",
        "pid": pid,
        "timestamp": "2026-11-30T21:06:50+00:00",
    });
    artifact_body(dir, stamp, pid, body)
}

fn artifact_body(dir: &Path, stamp: &str, pid: u32, body: serde_json::Value) -> PathBuf {
    fs::create_dir_all(dir).unwrap();
    let path = dir.join(format!("{stamp}-{pid}.json"));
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
    assert_eq!(
        report.last_crash_name.as_deref(),
        Some("20261130T210650.123Z-4242.json")
    );
    assert_eq!(report.other_artifacts, 1);
    assert_eq!(report.unreported, 2);
    assert!(report.is_news());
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
    assert!(!again.is_news(), "reported once, news never again");
    assert!(again.last_crash.is_some(), "still reported, just not new");
}

#[test]
fn the_marker_records_exactly_what_the_scan_reported() {
    // The marker is fed from the scan's own name list. A second `read_dir` used
    // to mean: a directory named `x.json` and any file beyond the retained
    // bound were recorded as reported although no boot ever reported them.
    let dir = TempDir::new().unwrap();
    let crash = dir.path().join("crash");
    artifact(&crash, "20261130T120000.000Z", 111, "older");
    artifact(&crash, "20261130T210650.123Z", 4242, "newer");
    fs::create_dir_all(crash.join("29990101T000000.000Z-9.json")).unwrap();
    fs::write(crash.join("notes.json"), "{}").unwrap();

    let report = scan_dir(&crash);
    mark_reported(&crash, &report);

    assert_eq!(
        read_marker(&crash.join(MARKER_FILE)),
        vec![
            "20261130T120000.000Z-111.json".to_string(),
            "20261130T210650.123Z-4242.json".to_string(),
        ]
    );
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
    assert_eq!(report.remembered.len(), 1);
}

#[test]
fn more_artifacts_than_the_marker_remembers_stop_being_news() {
    // 70 artifacts, 64 remembered. The six that fall out of the marker are
    // permanently "unreported" — which must not re-open the announcement for
    // the newest artifact on every restart.
    let dir = TempDir::new().unwrap();
    let crash = dir.path().join("crash");
    fs::create_dir_all(&crash).unwrap();
    for minute in 0..70 {
        artifact(&crash, &format!("20261130T21{minute:02}00.000Z"), 1, "boom");
    }
    mark_reported(&crash, &scan_dir(&crash));

    let second = scan_dir(&crash);

    assert_eq!(
        second.last_crash_name.as_deref(),
        Some("20261130T216900.000Z-1.json"),
        "the newest is still reported"
    );
    assert!(second.unreported > 0, "six names fell out of the marker");
    assert!(!second.is_news(), "but the newest one is not news");
    assert_eq!(second.remembered.len(), MAX_REMEMBERED);
}

#[test]
fn the_marker_never_outgrows_its_bound() {
    let dir = TempDir::new().unwrap();
    let crash = dir.path().join("crash");
    fs::create_dir_all(&crash).unwrap();
    for minute in 0..(MAX_REMEMBERED + 10) {
        artifact(&crash, &format!("20261130T21{minute:02}00.000Z"), 1, "boom");
    }
    mark_reported(&crash, &scan_dir(&crash));
    mark_reported(&crash, &scan_dir(&crash));
    assert_eq!(read_marker(&crash.join(MARKER_FILE)).len(), MAX_REMEMBERED);
}

#[test]
fn an_oversized_marker_is_clamped_on_the_next_write() {
    // A marker that is already oversized (hand-edited, or written by a version
    // with a bigger bound) must not stay that way.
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
    artifact(&crash, "20269999T235959.999Z", 1, "boom");

    mark_reported(&crash, &scan_dir(&crash));

    let marker = read_marker(&crash.join(MARKER_FILE));
    assert_eq!(marker.len(), MAX_REMEMBERED);
    assert_eq!(
        marker.last().map(String::as_str),
        Some("20269999T235959.999Z-1.json"),
        "the newest name survives the clamp"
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
fn nothing_crashed_is_an_explicit_null_not_a_missing_key() {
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

    assert_eq!(health["uptime_s"], serde_json::json!(90));
    assert_eq!(health["live_sessions"], serde_json::json!(2));
    assert_eq!(health["last_crash"]["pid"], serde_json::json!(4242));
    assert_eq!(health["crash_artifacts"], serde_json::json!(1));
}

#[test]
fn folding_never_replaces_a_field_the_health_payload_already_owns() {
    let mut health = serde_json::json!({ "last_crash": "health owns this key" });
    extend_payload(&mut health, &CrashReport::default());
    assert_eq!(
        health["last_crash"],
        serde_json::json!("health owns this key")
    );
}

#[test]
fn folding_into_a_non_object_is_a_no_op() {
    let mut payload = serde_json::json!(["not", "an", "object"]);
    extend_payload(&mut payload, &CrashReport::default());
    assert_eq!(payload, serde_json::json!(["not", "an", "object"]));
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
