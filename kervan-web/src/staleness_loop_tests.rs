use super::{arm_stop_on_shutdown, spawn_check_loop, spawn_staleness_watch, StopSignal};
use crate::identity::{
    detect_stale_causes, newer_sources_bounded_cancellable, newest_mtime_under_bounded_cancellable,
    StalenessWatch,
};
use crate::shutdown;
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
fn cancelled_walks_report_cancellation_even_on_empty_or_absent_trees() {
    let nonempty = tempfile::tempdir().unwrap();
    stamp_newer_rs(nonempty.path(), "changed.rs");
    let empty = tempfile::tempdir().unwrap();
    let absent = nonempty.path().join("does-not-exist");
    let cancelled = AtomicBool::new(true);

    for tree in [nonempty.path(), empty.path(), absent.as_path()] {
        assert!(
            newer_sources_bounded_cancellable(tree, started_at(), 8, 100, &cancelled).is_none(),
            "cancelled source walk of {} must not report a completed scan",
            tree.display()
        );
        assert!(
            newest_mtime_under_bounded_cancellable(tree, 8, 100, &cancelled).is_none(),
            "cancelled asset walk of {} must not report a completed scan",
            tree.display()
        );
    }

    // Detection with an absent src root and an empty UI root must still
    // surface cancellation instead of claiming "nothing newer".
    assert!(detect_stale_causes_cancellable(
        &absent,
        None,
        Some(empty.path()),
        started_at(),
        &cancelled
    )
    .is_none());

    // The same trees complete normally without cancellation.
    let clear = AtomicBool::new(false);
    assert_eq!(
        detect_stale_causes(nonempty.path(), None, Some(nonempty.path()), started_at()).len(),
        2,
        "uncancelled detection still finds both source and asset causes"
    );
    assert!(
        newer_sources_bounded_cancellable(nonempty.path(), started_at(), 8, 100, &clear)
            .is_some_and(|found| found.len() == 1)
    );
    assert!(detect_stale_causes_cancellable(
        &absent,
        None,
        Some(empty.path()),
        started_at(),
        &clear
    )
    .is_some_and(|causes| causes.is_empty()));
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

    // A cancelled check *after* a warning must neither warn nor clear the
    // stored signature, so an unchanged set stays debounced.
    assert!(watch.check_cancellable(&cancelled).is_none());
    assert!(
        watch.check().is_none(),
        "a cancelled check in between must not reset the debounce signature"
    );
}

#[test]
fn loop_reports_warning_then_exits_on_stop() {
    let dir = tempfile::tempdir().unwrap();
    stamp_newer_rs(dir.path(), "changed.rs");
    let mut watch = StalenessWatch::new(dir.path().to_path_buf(), started_at());
    let stop = Arc::new(StopSignal::new());
    let (warnings_tx, warnings_rx) = mpsc::channel::<String>();
    let stop_from_report = stop.clone();

    let handle = spawn_check_loop(
        move |cancel| watch.check_cancellable(cancel),
        stop,
        Duration::from_millis(1),
        move |warning| {
            let _ = warnings_tx.send(warning);
            stop_from_report.stop();
        },
    )
    .unwrap();

    let warning = warnings_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("the loop must report a warning");
    assert!(warning.contains("STALE GATEWAY"), "got: {warning}");
    handle
        .join()
        .expect("stop request must end the loop promptly");
}

#[test]
fn long_interval_loop_exits_promptly_when_stop_is_requested() {
    let stop = Arc::new(StopSignal::new());
    let handle =
        spawn_check_loop(|_cancel| None, stop.clone(), Duration::from_secs(2), |_| {}).unwrap();
    // Let the thread enter its interval wait, then request stop from outside.
    std::thread::sleep(Duration::from_millis(50));
    stop.stop();

    let (done_tx, done_rx) = mpsc::channel::<()>();
    let joiner = std::thread::spawn(move || {
        let _ = handle.join();
        let _ = done_tx.send(());
    });
    done_rx
        .recv_timeout(Duration::from_secs(1))
        .expect("stop must wake the interval wait instead of sleeping out the 2s interval");
    joiner.join().unwrap();
}

#[test]
fn hung_walk_does_not_stall_the_runtime_it_is_started_from() {
    // Start the loop from inside a Tokio runtime — if spawn_check_loop were
    // implemented with tokio::task::spawn_blocking, the hung walk would join
    // the runtime being dropped below (#1329 review P0-1).
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .unwrap();
    let stop = Arc::new(StopSignal::new());
    let (entered_tx, entered_rx) = mpsc::channel::<()>();
    let (release_tx, release_rx) = mpsc::channel::<()>();
    let handle = runtime.block_on(async {
        spawn_check_loop(
            move |_cancel| {
                let _ = entered_tx.send(());
                // Stand-in for a syscall blocked on a hung NFS/FUSE mount.
                let _ = release_rx.recv();
                None
            },
            stop.clone(),
            Duration::from_millis(1),
            |_| {},
        )
        .unwrap()
    });
    entered_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("walk must start");
    let before_drop = Instant::now();
    // Bounded shutdown: under a regression to spawn_blocking the drop would
    // otherwise hang forever; the cap turns it into the assertion below.
    runtime.shutdown_timeout(Duration::from_secs(5));
    assert!(
        before_drop.elapsed() < Duration::from_secs(1),
        "runtime drop waited on the hung walk: {:?}",
        before_drop.elapsed()
    );

    stop.stop();
    drop(release_tx);
    handle.join().expect("released walk plus stop exits");
}

#[test]
fn production_watch_entry_names_its_thread_and_stops() {
    let dir = tempfile::tempdir().unwrap();
    let watch = StalenessWatch::new(dir.path().to_path_buf(), started_at());
    let stop = Arc::new(StopSignal::new());
    let handle = spawn_staleness_watch(watch, stop.clone()).unwrap();
    assert_eq!(handle.thread().name(), Some("staleness-watch"));
    stop.stop();
    let (done_tx, done_rx) = mpsc::channel::<()>();
    std::thread::spawn(move || {
        let _ = handle.join();
        let _ = done_tx.send(());
    });
    done_rx
        .recv_timeout(Duration::from_secs(1))
        .expect("spawn_staleness_watch must stop on its StopSignal");
}

#[test]
fn arm_stop_on_shutdown_sets_the_flag_on_signal_and_on_lost_bridge() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let (guard, sender) = shutdown::channel();
        let stop = Arc::new(StopSignal::new());
        let task = arm_stop_on_shutdown(guard, stop.clone());
        assert!(!stop.is_stopped());
        sender.fire("SIGTERM");
        tokio::task::yield_now().await;
        tokio::task::yield_now().await;
        assert!(stop.is_stopped(), "fired signal must stop the watch");
        task.await.unwrap();

        let (guard, sender) = shutdown::channel();
        let stop = Arc::new(StopSignal::new());
        let task = arm_stop_on_shutdown(guard, stop.clone());
        drop(sender);
        tokio::task::yield_now().await;
        tokio::task::yield_now().await;
        assert!(
            stop.is_stopped(),
            "a lost signal bridge must still stop the watch"
        );
        task.await.unwrap();
    });
}

#[test]
fn stop_signal_is_idempotent_and_wakes_waiters() {
    let stop = Arc::new(StopSignal::new());
    let (entered_tx, entered_rx) = mpsc::channel::<()>();
    let waiter = {
        let stop = stop.clone();
        std::thread::spawn(move || {
            let started = Instant::now();
            let _ = entered_tx.send(());
            stop.wait_interval(Duration::from_secs(30));
            started.elapsed()
        })
    };
    entered_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("waiter must start");
    stop.stop();
    stop.stop();
    let elapsed = waiter.join().unwrap();
    assert!(elapsed < Duration::from_secs(1), "waiter slept {elapsed:?}");
    assert!(stop.is_stopped());
    assert!(stop.flag().load(Ordering::Relaxed));
}
