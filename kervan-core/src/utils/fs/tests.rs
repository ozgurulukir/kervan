//! Behavioural tests for the shared stat batch and its cache (#791).

use super::*;
use std::sync::atomic::{AtomicUsize, Ordering};

/// A clock the test can advance, so TTL expiry needs no sleeping.
fn fake_clock() -> (Arc<Mutex<Instant>>, CwdExistsCache) {
    let now = Arc::new(Mutex::new(Instant::now()));
    let clock = now.clone();
    let cache = CwdExistsCache::with_clock(move || *clock.lock().unwrap());
    (now, cache)
}

fn advance(clock: &Mutex<Instant>, by: Duration) {
    let mut guard = clock.lock().unwrap();
    *guard += by;
}

/// Wait (bounded) for the worker to leave its loop before inspecting the cache,
/// instead of guessing a sleep duration.
async fn wait_until_idle(cache: &CwdExistsCache) {
    for _ in 0..300 {
        if cache.inner.lock().unwrap().flight.is_none() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("the stat batch never released its flight");
}

#[tokio::test]
async fn cwd_exists_many_answers_what_it_can_and_admits_what_it_cannot() {
    let cache = CwdExistsCache::new();
    let temp = tempfile::tempdir().unwrap();
    let live = temp.path().to_string_lossy().into_owned();
    let gone = temp.path().join("removed").to_string_lossy().into_owned();
    let file = temp.path().join("not-a-dir");
    std::fs::write(&file, b"x").unwrap();

    // Nothing to ask: no batch, so an empty registry cannot deny a caller.
    assert!(cache.cwd_exists_many(vec![], STAT_BUDGET).await.is_empty());
    assert!(cache.inner.lock().unwrap().flight.is_none());

    let first_paths = vec![live.clone(), gone, file.to_string_lossy().into_owned()];
    let answers = cache
        .cwd_exists_many(first_paths.clone(), Duration::from_secs(30))
        .await;
    assert_eq!(
        answers,
        vec![Some(true), Some(false), Some(false)],
        "a live directory, a path that never existed, and a regular file"
    );

    // A budget already spent answers nothing, and says so per entry.
    let exhausted = cache.cwd_exists_many(vec![live], Duration::ZERO).await;
    assert_eq!(
        exhausted,
        vec![None],
        "an unanswered entry is not a negative"
    );
    wait_until_idle(&cache).await;

    // An entry that stalls leaves None for itself and everything after it,
    // while the entries before it still come back.
    let answers = cache
        .run_with(
            vec!["live".into(), "stall".into(), "after".into()],
            Duration::from_millis(50),
            |path| {
                if path == "stall" {
                    std::thread::sleep(Duration::from_millis(400));
                }
                true
            },
        )
        .await;
    assert_eq!(
        answers,
        vec![Some(true), None, None],
        "the answer before the stall survives; the rest are 'could not answer'"
    );

    wait_until_idle(&cache).await;
    let inner = cache.inner.lock().unwrap();
    assert_eq!(
        inner.cached.as_ref().map(|(key, _, _)| key.clone()),
        Some(first_paths),
        "a partial answer never replaces the last complete answer as truth"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_callers_join_the_live_batch() {
    let cache = CwdExistsCache::new();
    let paths = vec!["/one".to_string(), "/two".to_string()];
    let (started_tx, started_rx) = std::sync::mpsc::channel::<()>();
    let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
    let release = Arc::new(Mutex::new(release_rx));
    let slow_calls = Arc::new(AtomicUsize::new(0));
    let stat_slow = {
        let slow_calls = Arc::clone(&slow_calls);
        let release = Arc::clone(&release);
        move |_: &str| {
            if slow_calls.fetch_add(1, Ordering::SeqCst) == 0 {
                started_tx.send(()).ok();
                let _ = release.lock().unwrap().recv();
            }
            true
        }
    };
    let first = {
        let cache = cache.clone();
        let paths = paths.clone();
        tokio::spawn(async move {
            cache
                .run_with(paths, Duration::from_secs(5), stat_slow)
                .await
        })
    };
    started_rx.recv_timeout(Duration::from_secs(2)).unwrap();

    let joiner_calls = Arc::new(AtomicUsize::new(0));
    let stat_joiner = {
        let joiner_calls = Arc::clone(&joiner_calls);
        move |_: &str| {
            joiner_calls.fetch_add(1, Ordering::SeqCst);
            true
        }
    };
    let second = {
        let cache = cache.clone();
        let paths = paths.clone();
        tokio::spawn(async move {
            cache
                .run_with(paths, Duration::from_secs(5), stat_joiner)
                .await
        })
    };
    // Give the joiner time to reach the in-flight batch before releasing it.
    tokio::time::sleep(Duration::from_millis(50)).await;
    release_tx.send(()).unwrap();

    let first = first.await.unwrap();
    let second = second.await.unwrap();
    assert_eq!(first, vec![Some(true), Some(true)]);
    assert_eq!(
        second, first,
        "a concurrent caller joins the batch, not all-None"
    );
    assert_eq!(
        slow_calls.load(Ordering::SeqCst),
        2,
        "one batch, two entries"
    );
    assert_eq!(
        joiner_calls.load(Ordering::SeqCst),
        0,
        "the joiner must not start a second stat batch"
    );
}

#[tokio::test]
async fn ttl_expiry_restats_and_fresh_hits_do_not() {
    let (clock, cache) = fake_clock();
    let calls = Arc::new(AtomicUsize::new(0));
    let stat = {
        let calls = Arc::clone(&calls);
        move |_: &str| {
            calls.fetch_add(1, Ordering::SeqCst);
            true
        }
    };
    let paths = vec!["/workspace".to_string()];

    assert_eq!(
        cache
            .run_with(paths.clone(), STAT_BUDGET, stat.clone())
            .await,
        vec![Some(true)]
    );
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(
        cache
            .run_with(paths.clone(), STAT_BUDGET, stat.clone())
            .await,
        vec![Some(true)]
    );
    assert_eq!(
        calls.load(Ordering::SeqCst),
        1,
        "a fresh entry is served from cache"
    );

    advance(&clock, CACHE_TTL + Duration::from_millis(1));
    assert_eq!(
        cache
            .run_with(paths.clone(), STAT_BUDGET, stat.clone())
            .await,
        vec![Some(true)]
    );
    assert_eq!(calls.load(Ordering::SeqCst), 2, "expiry re-stats");
}

#[tokio::test]
async fn cache_is_keyed_by_the_cwd_vector() {
    let (_clock, cache) = fake_clock();
    let calls = Arc::new(AtomicUsize::new(0));
    let stat = {
        let calls = Arc::clone(&calls);
        move |_: &str| {
            calls.fetch_add(1, Ordering::SeqCst);
            true
        }
    };
    let small = vec!["/a".to_string()];
    let grown = vec!["/a".to_string(), "/b".to_string()];

    assert_eq!(
        cache.run_with(small, STAT_BUDGET, stat.clone()).await,
        vec![Some(true)]
    );
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(
        cache.run_with(grown, STAT_BUDGET, stat.clone()).await,
        vec![Some(true), Some(true)]
    );
    assert_eq!(
        calls.load(Ordering::SeqCst),
        3,
        "a new registry shape is never served the old shape"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_different_shape_is_not_served_another_batchs_answers() {
    let cache = CwdExistsCache::new();
    let (started_tx, started_rx) = std::sync::mpsc::channel::<()>();
    let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
    let release = Arc::new(Mutex::new(release_rx));
    let stat_slow = {
        let release = Arc::clone(&release);
        move |_: &str| {
            started_tx.send(()).ok();
            let _ = release.lock().unwrap().recv();
            true
        }
    };
    let first = {
        let cache = cache.clone();
        tokio::spawn(async move {
            cache
                .run_with(vec!["/one".into()], Duration::from_secs(5), stat_slow)
                .await
        })
    };
    started_rx.recv_timeout(Duration::from_secs(2)).unwrap();

    let other_calls = Arc::new(AtomicUsize::new(0));
    let stat_other = {
        let other_calls = Arc::clone(&other_calls);
        move |_: &str| {
            other_calls.fetch_add(1, Ordering::SeqCst);
            true
        }
    };
    let other = cache
        .run_with(vec!["/two".into()], Duration::from_secs(5), stat_other)
        .await;
    assert_eq!(other, vec![None], "unknown, never the other shape's answer");
    assert_eq!(
        other_calls.load(Ordering::SeqCst),
        0,
        "no second blocking thread for a different shape"
    );
    release_tx.send(()).unwrap();
    assert_eq!(first.await.unwrap(), vec![Some(true)]);
}

#[tokio::test]
async fn repeated_calls_keep_one_cached_snapshot() {
    let cache = CwdExistsCache::new();
    let stat = |_: &str| true;
    for i in 0..25 {
        let paths = vec![format!("/project/{i}")];
        assert_eq!(
            cache.run_with(paths, STAT_BUDGET, stat).await,
            vec![Some(true)]
        );
    }
    let inner = cache.inner.lock().unwrap();
    assert!(inner.flight.is_none());
    assert_eq!(
        inner.cached.as_ref().map(|(key, _, _)| key.len()),
        Some(1),
        "one slot, not one per call"
    );
}

mod stalled;
