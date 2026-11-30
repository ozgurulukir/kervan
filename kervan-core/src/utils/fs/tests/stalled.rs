//! Regression test: a pinned batch must not be awaited again (#791).

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use super::super::CwdExistsCache;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_stalled_batch_is_not_awaited_again() {
    let cache = CwdExistsCache::new();
    let (started_tx, started_rx) = std::sync::mpsc::channel::<()>();
    let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
    let release = Arc::new(Mutex::new(release_rx));
    let stat_stall = {
        let release = Arc::clone(&release);
        move |path: &str| {
            if path == "stall" {
                started_tx.send(()).ok();
                let _ = release.lock().unwrap().recv();
            }
            true
        }
    };
    let paths = vec!["first".to_string(), "stall".to_string()];
    let owner = {
        let cache = cache.clone();
        let paths = paths.clone();
        tokio::spawn(async move {
            cache
                .run_with(paths, Duration::from_millis(100), stat_stall)
                .await
        })
    };
    started_rx.recv_timeout(Duration::from_secs(2)).unwrap();

    // The owner gives up at budget + GRACE (100 ms + 100 ms); the entry before
    // the stall is still published.
    let owner_answers = owner.await.unwrap();
    assert_eq!(owner_answers, vec![Some(true), None]);

    // A later caller must not wait another full budget for the pinned batch.
    let calls = Arc::new(AtomicUsize::new(0));
    let stat_joiner = {
        let calls = Arc::clone(&calls);
        move |_: &str| {
            calls.fetch_add(1, Ordering::SeqCst);
            true
        }
    };
    let joined = tokio::time::timeout(
        Duration::from_millis(100),
        cache.run_with(paths.clone(), Duration::from_millis(100), stat_joiner),
    )
    .await
    .expect("a stalled flight must not be awaited again");
    assert_eq!(joined, owner_answers);
    assert_eq!(calls.load(Ordering::SeqCst), 0, "no second stat batch");

    release_tx.send(()).unwrap();
    super::wait_until_idle(&cache).await;
}
