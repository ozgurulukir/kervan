use super::{spawn_check_loop, STOP_CHECK_SLICE};
use crate::identity::{
    detect_stale_causes, newer_sources_bounded_cancellable, newest_mtime_under_bounded_cancellable,
    StalenessWatch,
};
use crate::staleness_watch::detect_stale_causes_cancellable;
use std::fs::{File, FileTimes};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant, SystemTime};

fn started_at() -> SystemTime {
    SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000)
}

fn stamp_newer_rs(dir: &Path, name: &str) {
    let path = dir.join(name);
    let file = File::create(&path).unwrap();
    file.set_times(FileTimes::new().set_modified(started_at() + Duration::from_secs(5)))
        .unwrap();
}

#[test]
fn cancelled_walks_report_cancellation_not_partial_results() {
    let dir = tempfile::tempdir().unwrap();
    stamp_newer_rs(dir.path(), "changed.rs");
    let cancelled = AtomicBool::new(true);

    assert!(
        newer_sources_bounded_cancellable(dir.path(), started_at(), 8, 100, &cancelled).is_none(),
        "a cancelled source walk must not masquerade as an empty scan"
    );
    assert!(
        newest_mtime_under_bounded_cancellable(dir.path(), 8, 100, &cancelled).is_none(),
        "a cancelled asset walk must not report a completed scan"
    );
    assert!(
        detect_stale_causes_cancellable(
            dir.path(),
            None,
            Some(dir.path()),
            started_at(),
            &cancelled
        )
        .is_none(),
        "cancelled detection must surface as incomplete, not fresh"
    );

    // The same directories complete normally without cancellation.
    let clear = AtomicBool::new(false);
    assert_eq!(
        detect_stale_causes(dir.path(), None, Some(dir.path()), started_at()).len(),
        2,
        "uncancelled detection still finds both source and asset causes"
    );
    assert!(
        newer_sources_bounded_cancellable(dir.path(), started_at(), 8, 100, &clear)
            .is_some_and(|found| found.len() == 1)
    );
}

#[test]
fn cancelled_check_leaves_debounce_signature_untouched() {
    let dir = tempfile::tempdir().unwrap();
    stamp_newer_rs(dir.path(), "changed.rs");
    let mut watch = StalenessWatch::new(dir.path().to_path_buf(), started_at());

    let cancelled = AtomicBool::new(true);
    assert!(watch.check_cancellable(&cancelled).is_none());

    let warning = watch
        .check()
        .expect("the first completed check must warn, not be debounced by the cancelled run");
    assert!(warning.contains("STALE GATEWAY"), "got: {warning}");
}

#[test]
fn loop_reports_warning_then_exits_on_stop() {
    let dir = tempfile::tempdir().unwrap();
    stamp_newer_rs(dir.path(), "changed.rs");
    let mut watch = StalenessWatch::new(dir.path().to_path_buf(), started_at());
    let stop = Arc::new(AtomicBool::new(false));
    let (warnings_tx, warnings_rx) = mpsc::channel::<String>();
    let stop_from_report = stop.clone();

    let handle = spawn_check_loop(
        move |cancel| watch.check_cancellable(cancel),
        stop,
        Duration::from_millis(1),
        move |warning| {
            let _ = warnings_tx.send(warning);
            stop_from_report.store(true, Ordering::Relaxed);
        },
    )
    .unwrap();

    let warning = warnings_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("the loop must report a warning");
    assert!(warning.contains("STALE GATEWAY"), "got: {warning}");
    handle.join().expect("stop flag must end the loop promptly");
}

#[test]
fn hung_walk_does_not_stall_tokio_runtime_shutdown() {
    let stop = Arc::new(AtomicBool::new(false));
    let (entered_tx, entered_rx) = mpsc::channel::<()>();
    let (release_tx, release_rx) = mpsc::channel::<()>();
    let handle = spawn_check_loop(
        move |_cancel| {
            let _ = entered_tx.send(());
            // Stand-in for a syscall blocked on a hung NFS/FUSE mount: this
            // ignores the cancel flag until the test releases it.
            let _ = release_rx.recv();
            None
        },
        stop.clone(),
        Duration::from_millis(1),
        |_| {},
    )
    .unwrap();
    entered_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("walk must start");

    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        tokio::time::sleep(Duration::from_millis(5)).await;
    });
    let before_drop = Instant::now();
    drop(runtime);
    // A spawn_blocking walk would make runtime drop join the stuck task.
    assert!(
        before_drop.elapsed() < Duration::from_secs(1),
        "runtime shutdown waited on the hung walk: {:?}",
        before_drop.elapsed()
    );

    stop.store(true, Ordering::Relaxed);
    drop(release_tx);
    handle.join().expect("released walk plus stop exits");
    assert!(STOP_CHECK_SLICE <= Duration::from_millis(200));
}
