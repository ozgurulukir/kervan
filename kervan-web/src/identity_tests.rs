use super::{
    detect_stale_causes, iso8601, modified_at, newer_sources, newer_sources_bounded,
    newest_mtime_under, newest_mtime_under_bounded, watch_roots_line, BuildIdentity, StaleCause,
    StalenessWatch, MAX_NAMED_FILES, MAX_WALK_DEPTH, MAX_WALK_ENTRIES,
};
use std::fs::{self, File, FileTimes};
use std::path::Path;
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
    for index in 0..MAX_NAMED_FILES + 2 {
        stamp(
            &dir.path().join(format!("{index:02}.rs")),
            started_at() + Duration::from_secs(1),
        );
    }
    let mut watch = StalenessWatch::new(dir.path().to_path_buf(), started_at());
    let warning = watch.check().unwrap();
    // The describe() rendering folded into the warning keeps the legacy cap:
    // 8 named files, the rest as a count, both instructions present.
    assert!(warning.contains("STALE GATEWAY:"), "{warning}");
    assert!(warning.contains("10 src module(s)"), "{warning}");
    assert!(
        warning.contains(&format!("{}00.rs, ", std::path::MAIN_SEPARATOR)),
        "{warning}"
    );
    assert!(warning.contains(" (+2 more)"), "{warning}");
    assert!(
        warning.contains("Rebuild and restart kervan-web"),
        "{warning}"
    );
    assert!(!warning.contains("09.rs"), "{warning}");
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
    assert!(first.contains("one.rs"), "{first}");
    assert!(watch.check().is_none());

    stamp(
        &dir.path().join("two.rs"),
        started_at() + Duration::from_secs(1),
    );
    let second = watch.check().unwrap();
    assert!(
        second.contains("one.rs") && second.contains("two.rs"),
        "{second}"
    );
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

#[test]
fn exe_touched_after_start_is_stale_and_named_in_warning() {
    let dir = tempfile::tempdir().unwrap();
    let exe = dir.path().join("kervan-web");
    stamp(&exe, started_at() + Duration::from_secs(5));
    assert!(modified_at(&exe).is_some_and(|mtime| mtime > started_at()));
    assert!(modified_at(&dir.path().join("missing")).is_none());

    let causes = detect_stale_causes(
        dir.path().join("src").as_path(),
        Some(&exe),
        None,
        started_at(),
    );
    assert_eq!(
        causes,
        vec![StaleCause::Executable(
            exe.clone(),
            started_at() + Duration::from_secs(5)
        )]
    );

    let mut watch = StalenessWatch::with_artifacts(
        dir.path().join("src"),
        started_at(),
        Some(exe.clone()),
        None,
    );
    let warning = watch.check().unwrap();
    assert!(warning.starts_with("STALE GATEWAY: "), "{warning}");
    assert_eq!(
        warning
            .matches("was replaced after this process started")
            .count(),
        1,
        "{warning}"
    );
    assert!(warning.contains(&exe.display().to_string()), "{warning}");
    assert!(warning.contains("restart kervan-web"), "{warning}");
    assert!(
        warning.contains("was replaced after this process started (modified "),
        "{warning}"
    );
    assert!(
        watch.check().is_none(),
        "unchanged cause set stays debounced"
    );

    // M1 (PR #1310 review): a SECOND replacement while the process still
    // runs carries a newer mtime, so the signature changes and it re-warns
    // instead of staying debounced forever.
    stamp(&exe, started_at() + Duration::from_secs(9));
    let rewrapped = watch.check().unwrap();
    assert!(
        rewrapped.contains("was replaced after this process started (modified "),
        "{rewrapped}"
    );
    assert!(
        watch.check().is_none(),
        "the second replacement debounces at its own mtime"
    );
}

#[test]
fn ui_asset_newer_than_start_is_stale_and_oldest_tree_is_quiet() {
    let dir = tempfile::tempdir().unwrap();
    let ui = dir.path().join("ui");
    let nested = ui.join("assets");
    fs::create_dir_all(&nested).unwrap();
    stamp(
        &ui.join("index.html"),
        started_at() - Duration::from_secs(10),
    );
    stamp(
        &nested.join("app.js"),
        started_at() + Duration::from_secs(3),
    );
    assert_eq!(
        newest_mtime_under(&ui),
        Some(started_at() + Duration::from_secs(3))
    );
    assert_eq!(newest_mtime_under(&dir.path().join("absent")), None);

    let causes = detect_stale_causes(
        dir.path().join("src").as_path(),
        None,
        Some(&ui),
        started_at(),
    );
    assert_eq!(
        causes,
        vec![StaleCause::UiAssets {
            dir: ui.clone(),
            newest: started_at() + Duration::from_secs(3),
        }]
    );

    // Nothing newer anywhere: quiet watch, no warning.
    let mut watch = StalenessWatch::with_artifacts(
        dir.path().join("src"),
        started_at(),
        Some(dir.path().join("old-exe")),
        Some(ui.clone()),
    );
    stamp(
        &dir.path().join("old-exe"),
        started_at() - Duration::from_secs(1),
    );
    stamp(
        &nested.join("app.js"),
        started_at() - Duration::from_secs(1),
    );
    assert!(watch.check().is_none());
}

#[test]
fn watch_roots_line_names_resolved_and_absent_roots() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("src");
    fs::create_dir(&src).unwrap();
    let line = watch_roots_line(&src, None, Some(&dir.path().join("ui-missing")));
    assert!(line.starts_with("[web] Staleness watch roots: "), "{line}");
    assert!(line.contains(&format!("src={}", src.display())), "{line}");
    assert!(line.contains("exe=(absent)"), "{line}");
    assert!(line.contains("(absent)"), "{line}");
}

#[test]
fn mixed_source_and_exe_causes_keep_both_instructions() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("src");
    fs::create_dir(&src).unwrap();
    stamp(&src.join("mod.rs"), started_at() + Duration::from_secs(1));
    let exe = dir.path().join("kervan-web");
    stamp(&exe, started_at() + Duration::from_secs(2));
    let mut watch = StalenessWatch::with_artifacts(src, started_at(), Some(exe), None);
    let warning = watch.check().unwrap();
    assert!(warning.contains("src module(s) newer"), "{warning}");
    assert!(
        warning.contains("was replaced after this process started"),
        "{warning}"
    );
    assert!(
        warning.contains("Rebuild and restart kervan-web"),
        "{warning}"
    );
}

#[test]
fn staleness_walks_stop_at_depth_and_entry_caps() {
    let _ = (MAX_WALK_DEPTH, MAX_WALK_ENTRIES);
    // Depth cap: file at depth 0 is visible; file at depth 2 is skipped when max_depth=1.
    let dir = tempfile::tempdir().unwrap();
    let d1 = dir.path().join("d1");
    let d2 = d1.join("d2");
    fs::create_dir_all(&d2).unwrap();
    let shallow_time = started_at() + Duration::from_secs(1);
    let deep_time = started_at() + Duration::from_secs(99);
    stamp(&dir.path().join("shallow.rs"), shallow_time);
    stamp(&d2.join("deep.rs"), deep_time);

    let found = newer_sources_bounded(dir.path(), started_at(), 1, 100);
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].file_name().unwrap(), "shallow.rs");
    assert_eq!(
        newest_mtime_under_bounded(dir.path(), 1, 100),
        Some(shallow_time)
    );

    // Entry cap: only the first max_entries entries are inspected without stalling.
    let wide = tempfile::tempdir().unwrap();
    for i in 0..10 {
        stamp(
            &wide.path().join(format!("{i:02}.rs")),
            started_at() + Duration::from_secs(i + 1),
        );
    }
    let capped_sources = newer_sources_bounded(wide.path(), started_at(), 4, 3);
    assert_eq!(capped_sources.len(), 3);
    assert!(newest_mtime_under_bounded(wide.path(), 4, 3).is_some());
    assert!(newest_mtime_under_bounded(wide.path(), 4, 0).is_none());
}
