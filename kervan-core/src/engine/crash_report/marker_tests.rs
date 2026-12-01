//! The `.reported.json` marker: what a boot records, and what survives the bound.

use super::test_support::*;
use super::*;
use std::fs;
use tempfile::TempDir;

#[test]
fn a_boot_with_no_news_leaves_the_marker_bytes_untouched() {
    // The marker is read on every boot. Rewriting it would be harmless for the
    // announcement, but it would also silently rewrite a file the operator may
    // be editing and turn a no-op boot into a disk write. Left alone means
    // byte-for-byte left alone.
    let dir = TempDir::new().unwrap();
    let crash = dir.path().join("crash");
    let path = artifact(&crash, "20261130T210650.123Z", 4242, "boom");
    let originality = format!(r#"{{ "reported" : [ "{}" ] }}"#, file_name(&path));
    fs::write(crash.join(marker::MARKER_FILE), &originality).unwrap();

    let report = scan_dir(&crash);
    assert!(
        !report.is_news(),
        "the newest artifact was already announced"
    );
    mark_reported(&crash, &report);

    assert_eq!(
        fs::read_to_string(crash.join(marker::MARKER_FILE)).unwrap(),
        originality,
        "a no-news boot must not rewrite the marker"
    );
}

#[test]
fn an_announced_artifact_is_not_news_again() {
    let dir = TempDir::new().unwrap();
    let crash = dir.path().join("crash");
    artifact(&crash, "20261130T210650.123Z", 4242, "boom");
    let report = scan_dir(&crash);
    assert!(report.is_news());

    mark_reported(&crash, &report);

    let again = scan_dir(&crash);
    assert!(!again.is_news(), "announced once, news never again");
    assert!(again.last_crash.is_some(), "still reported, just not new");
}

#[test]
fn the_marker_records_exactly_the_name_that_was_announced() {
    // A boot names ONE artifact in the journal (the newest), so exactly one name
    // may be recorded as announced. The older crash, a directory named
    // `x.json` and a stray `notes.json` are neither announced nor marked.
    let dir = TempDir::new().unwrap();
    let crash = dir.path().join("crash");
    artifact(&crash, "20261130T120000.000Z", 111, "older");
    artifact(&crash, "20261130T210650.123Z", 4242, "newer");
    fs::create_dir_all(crash.join("29990101T000000.000Z-9.json")).unwrap();
    fs::write(crash.join("notes.json"), "{}").unwrap();

    let report = scan_dir(&crash);
    mark_reported(&crash, &report);

    assert_eq!(
        marker::read(&crash.join(marker::MARKER_FILE)),
        vec!["20261130T210650.123Z-4242.json".to_string()]
    );
}

#[test]
fn a_long_crash_history_does_not_re_open_the_announcement() {
    // 70 artifacts: the newest is announced once, and stays un-new on the next
    // boot even though 69 older artifacts were never named individually.
    let dir = TempDir::new().unwrap();
    let crash = dir.path().join("crash");
    fs::create_dir_all(&crash).unwrap();
    for minute in 0..70 {
        artifact(&crash, &format!("20261130T21{minute:02}00.000Z"), 1, "boom");
    }
    let first = scan_dir(&crash);
    assert!(first.is_news());
    mark_reported(&crash, &first);

    let second = scan_dir(&crash);

    assert_eq!(
        second.last_crash_name.as_deref(),
        Some("20261130T216900.000Z-1.json"),
        "the newest is still reported"
    );
    assert!(!second.is_news(), "and it is no longer news");
}

#[test]
fn a_freshly_announced_name_is_never_trimmed_out_of_the_marker() {
    // The trim drops the oldest names first, and the name this boot announced
    // can BE the oldest — an older artifact is the newest one left after a
    // cleanup, or after a clock that was once ahead. Trimming it would
    // re-announce it on this boot and on every boot after it.
    let dir = TempDir::new().unwrap();
    let crash = dir.path().join("crash");
    fs::create_dir_all(&crash).unwrap();
    let newer: Vec<String> = older_names(MAX_REMEMBERED)
        .iter()
        .map(|name| name.replacen("20261130", "20271231", 1))
        .collect();
    seed_marker(&crash, &newer);
    artifact(&crash, "20261130T210000.000Z", 1, "boom");
    let first = scan_dir(&crash);
    assert!(first.is_news(), "this artifact was never announced");

    mark_reported(&crash, &first);

    let marker = marker::read(&crash.join(marker::MARKER_FILE));
    assert_eq!(marker.len(), MAX_REMEMBERED, "the bound still holds");
    assert_eq!(
        marker.first().map(String::as_str),
        Some("20261130T210000.000Z-1.json"),
        "the announced name is kept, sorted to the front"
    );
    assert!(!scan_dir(&crash).is_news(), "and never announced again");
}

#[test]
fn the_marker_never_outgrows_its_bound() {
    // A full marker plus one announcement is still 64 names, and the name that
    // goes is the oldest one that was already in it.
    let dir = TempDir::new().unwrap();
    let crash = dir.path().join("crash");
    fs::create_dir_all(&crash).unwrap();
    let older = older_names(MAX_REMEMBERED);
    seed_marker(&crash, &older);
    artifact(&crash, "20261130T220000.000Z", 1, "boom");

    mark_reported(&crash, &scan_dir(&crash));

    let marker = marker::read(&crash.join(marker::MARKER_FILE));
    assert_eq!(marker.len(), MAX_REMEMBERED, "the bound still holds");
    assert_eq!(
        marker.last().map(String::as_str),
        Some("20261130T220000.000Z-1.json"),
        "the announced name is appended"
    );
    assert!(
        !marker.contains(&older[0]),
        "the oldest remembered name is the one that goes"
    );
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
    seed_marker(&crash, &names);
    artifact(&crash, "20269999T235959.999Z", 1, "boom");

    mark_reported(&crash, &scan_dir(&crash));

    let marker = marker::read(&crash.join(marker::MARKER_FILE));
    assert_eq!(marker.len(), MAX_REMEMBERED);
    assert_eq!(
        marker.last().map(String::as_str),
        Some("20269999T235959.999Z-1.json"),
        "the newest name survives the clamp"
    );
}

#[test]
fn an_unreadable_marker_announces_again_rather_than_hiding_the_crash() {
    // A marker far past the read cap must not allocate without bound on the
    // boot path. It reads as empty, so the crash is announced again — the safe
    // direction: a repeated warning beats a permanently buried crash.
    let dir = TempDir::new().unwrap();
    let crash = dir.path().join("crash");
    artifact(&crash, "20261130T210650.123Z", 4242, "boom");
    fs::write(crash.join(marker::MARKER_FILE), "x".repeat(1024 * 1024)).unwrap();

    let report = scan_dir(&crash);

    assert!(report.is_news(), "an unreadable marker re-announces");
}

#[test]
fn a_failed_marker_write_logs_a_warning() {
    use std::sync::{Arc, Mutex};
    use tracing_subscriber::layer::SubscriberExt;

    #[derive(Clone)]
    struct Buf(Arc<Mutex<Vec<u8>>>);
    impl std::io::Write for Buf {
        fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
            self.0
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .extend_from_slice(data);
            Ok(data.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    let dir = TempDir::new().unwrap();
    let crash = dir.path().join("crash");
    artifact(&crash, "20261130T210650.123Z", 4242, "boom");
    // Creating a directory at the marker path causes `fs::rename` to fail on
    // every platform without relying on POSIX chmod bits.
    fs::create_dir_all(crash.join(marker::MARKER_FILE)).unwrap();

    let buf = Arc::new(Mutex::new(Vec::new()));
    let writer = Buf(Arc::clone(&buf));
    let subscriber = tracing_subscriber::registry().with(
        tracing_subscriber::fmt::layer()
            .with_writer(move || writer.clone())
            .with_ansi(false),
    );
    let report = scan_dir(&crash);
    tracing::subscriber::with_default(subscriber, || {
        mark_reported(&crash, &report);
    });

    let logged = String::from_utf8(buf.lock().unwrap_or_else(|e| e.into_inner()).clone()).unwrap();
    assert!(
        logged.contains("could not record the crash report marker"),
        "expected marker write warning, got:\n{logged}"
    );
}
