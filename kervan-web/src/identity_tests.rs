use super::{
    iso8601, newer_sources, staleness_warning, BuildIdentity, StalenessWatch, MAX_NAMED_FILES,
};
use std::fs::{self, File, FileTimes};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

fn started_at() -> SystemTime {
    SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000)
}

fn stamp(path: &Path, modified: SystemTime) {
    let file = File::create(path).unwrap();
    file.set_times(FileTimes::new().set_modified(modified))
        .unwrap();
}

#[test]
fn identity_line_uses_compile_time_version_and_js_compatible_utc() {
    let identity = BuildIdentity {
        version: "9.9.9-test",
        started_at: SystemTime::UNIX_EPOCH,
    };
    assert_eq!(
        identity.line(),
        "kervan-web build 9.9.9-test, started 1970-01-01T00:00:00.000Z"
    );
    assert_eq!(iso8601(SystemTime::UNIX_EPOCH), "1970-01-01T00:00:00.000Z");
}

#[test]
fn finds_only_newer_rust_sources_recursively_in_sorted_order() {
    let dir = tempfile::tempdir().unwrap();
    let nested = dir.path().join("nested");
    fs::create_dir(&nested).unwrap();
    stamp(&nested.join("b.rs"), started_at() + Duration::from_secs(1));
    stamp(&nested.join("a.rs"), started_at() + Duration::from_secs(2));
    stamp(
        &dir.path().join("older.rs"),
        started_at() - Duration::from_secs(1),
    );
    stamp(
        &dir.path().join("decoy.js"),
        started_at() + Duration::from_secs(2),
    );

    let found = newer_sources(dir.path(), started_at());
    assert_eq!(found.len(), 2);
    assert!(found[0].is_absolute());
    assert_eq!(found[0].file_name().unwrap(), "a.rs");
    assert_eq!(found[1].file_name().unwrap(), "b.rs");
    assert!(newer_sources(&dir.path().join("missing"), started_at()).is_empty());
}

#[test]
fn warning_names_at_most_eight_files_and_folds_the_rest_into_a_count() {
    let dir = tempfile::tempdir().unwrap();
    let newer: Vec<PathBuf> = (0..MAX_NAMED_FILES + 2)
        .map(|index| dir.path().join(format!("{index:02}.rs")))
        .collect();
    let warning = staleness_warning(dir.path(), &newer, started_at());
    assert!(warning.contains("STALE GATEWAY: 10 src module(s)"));
    assert!(warning.contains("00.rs, 01.rs"));
    assert!(warning.contains(" (+2 more)"));
    assert!(warning.contains("Rebuild and restart kervan-web"));
    assert!(!warning.contains("09.rs"));
}

#[test]
fn watch_warns_once_per_changed_set() {
    let dir = tempfile::tempdir().unwrap();
    let mut watch = StalenessWatch::new(dir.path().to_path_buf(), started_at());
    assert!(watch.check().is_none());

    stamp(
        &dir.path().join("one.rs"),
        started_at() + Duration::from_secs(1),
    );
    let first = watch.check().unwrap();
    assert!(first.contains("one.rs"));
    assert!(watch.check().is_none());

    stamp(
        &dir.path().join("two.rs"),
        started_at() + Duration::from_secs(1),
    );
    let second = watch.check().unwrap();
    assert!(second.contains("one.rs") && second.contains("two.rs"));
    assert!(watch.check().is_none());

    fs::remove_file(dir.path().join("one.rs")).unwrap();
    fs::remove_file(dir.path().join("two.rs")).unwrap();
    assert!(watch.check().is_none());
}

#[test]
fn watch_warns_again_when_the_same_newer_set_returns() {
    let dir = tempfile::tempdir().unwrap();
    let mut watch = StalenessWatch::new(dir.path().to_path_buf(), started_at());
    let newer = dir.path().join("one.rs");
    stamp(&newer, started_at() + Duration::from_secs(1));
    assert!(watch.check().is_some());

    fs::remove_file(&newer).unwrap();
    assert!(watch.check().is_none());

    stamp(&newer, started_at() + Duration::from_secs(2));
    assert!(
        watch.check().is_some(),
        "a set that becomes newer again must warn again"
    );
}
