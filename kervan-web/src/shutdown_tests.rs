use super::{channel, dispatch, run_with_cap, Shutdown, Signal, SignalBridgeLost};
use std::io;
use std::time::Duration;

#[tokio::test]
async fn first_signal_wins_and_receivers_see_it() {
    let (mut shutdown, sender) = channel();
    let mut clone: Shutdown = shutdown.clone();
    assert!(sender.fire("SIGTERM"));
    assert!(!sender.fire("SIGINT"));
    assert_eq!(shutdown.wait().await.unwrap(), "SIGTERM");
    assert_eq!(clone.wait().await.unwrap(), "SIGTERM");
}

#[tokio::test]
async fn signal_dispatch_maps_both_signals() {
    let (mut shutdown, sender) = channel();
    dispatch(&sender, Signal::Terminate);
    assert_eq!(shutdown.wait().await.unwrap(), "SIGTERM");

    let (mut shutdown, sender) = channel();
    dispatch(&sender, Signal::Interrupt);
    assert_eq!(shutdown.wait().await.unwrap(), "SIGINT");
}

#[tokio::test]
async fn a_lost_bridge_fails_fast_instead_of_hanging() {
    let (mut shutdown, sender) = channel();
    drop(sender);
    assert_eq!(shutdown.wait().await, Err(SignalBridgeLost));

    let (shutdown, sender) = channel();
    drop(sender);
    let pending = std::future::pending::<Result<(), io::Error>>();
    let error = run_with_cap(shutdown, pending, Duration::from_millis(20))
        .await
        .unwrap_err();
    assert!(error.to_string().contains("signal bridge was lost"));
}

#[tokio::test]
async fn force_cap_is_not_armed_before_a_signal() {
    let (shutdown, _sender) = channel();
    let pending = std::future::pending::<Result<(), io::Error>>();
    let result = tokio::time::timeout(
        Duration::from_millis(20),
        run_with_cap(shutdown, pending, Duration::from_millis(1)),
    )
    .await;
    assert!(
        result.is_err(),
        "a healthy server must never be force-exited"
    );
}

#[tokio::test]
async fn clean_drain_returns_false() {
    let (shutdown, sender) = channel();
    sender.fire("SIGTERM");
    let clean = async { Ok::<(), io::Error>(()) };
    assert!(!run_with_cap(shutdown, clean, Duration::from_millis(50))
        .await
        .unwrap());
}

#[tokio::test]
async fn stuck_drain_hits_the_cap() {
    let (shutdown, sender) = channel();
    sender.fire("SIGINT");
    let stuck = std::future::pending::<Result<(), io::Error>>();
    assert!(run_with_cap(shutdown, stuck, Duration::from_millis(20))
        .await
        .unwrap());
}

#[tokio::test]
async fn server_errors_are_propagated() {
    let (shutdown, sender) = channel();
    sender.fire("SIGTERM");
    let failing = async { Err::<(), _>(io::Error::other("boom")) };
    assert_eq!(
        run_with_cap(shutdown, failing, Duration::from_millis(50))
            .await
            .unwrap_err()
            .to_string(),
        "boom"
    );
}
