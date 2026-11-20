//! Integration test: verify abort signal propagates within 100ms.

use std::time::Instant;
use tokio::sync::watch;

#[tokio::test]
async fn test_abort_wait_fires_promptly() {
    let (tx, rx) = watch::channel(false);
    let handle = tokio::spawn(kervan_core::engine::wait_for_abort(rx));
    tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    let send_time = Instant::now();
    tx.send(true).unwrap();
    handle.await.unwrap();
    let elapsed = send_time.elapsed();
    assert!(
        elapsed.as_millis() < 100,
        "wait_for_abort wakeup took {}ms, expected responsive wakeup (< 100ms)",
        elapsed.as_millis()
    );
}

#[tokio::test]
async fn test_abort_does_not_fire_on_dropped_sender() {
    let (tx, rx) = watch::channel(false);
    drop(tx); // dropped with value=false — NOT an abort
    let result = tokio::time::timeout(
        std::time::Duration::from_millis(50),
        kervan_core::engine::wait_for_abort(rx),
    )
    .await;
    assert!(result.is_err(), "should have timed out, not aborted");
}
