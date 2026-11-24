//! Lock-scope regressions for the turn-end sync (#676): the producer's message
//! buffer is held by a detached query loop for the whole turn, so the wait for
//! it must happen with no engine guard held.

use super::super::drain_submit_events;
use super::{make_ipc_pair, make_state};
use crate::SharedSession;
use kervan_core::engine::query_engine::EngineEvent;
use kervan_core::ipc::protocol::RequestId;
use kervan_core::models::message::Message;
use std::sync::Arc;
use std::time::Duration;
use tempfile::tempdir;
use tokio::sync::{mpsc, Mutex as TokioMutex};

/// Register `handle` as the buffer the freshly spawned loop owns.
async fn adopt(session: &Arc<SharedSession>, handle: &Arc<TokioMutex<Vec<Message>>>) {
    session
        .engine_write()
        .await
        .adopt_pending_messages(Arc::clone(handle));
}

#[tokio::test]
async fn disconnect_sync_waits_for_producer_outside_engine_lock() {
    let dir = tempdir().unwrap();
    let (writer, client) = make_ipc_pair(&dir.path().join("t.sock")).await;
    let (budget, registry, session) = make_state(dir.path(), "s_lock").await;

    // The detached query loop holds this buffer for its whole (orphaned) turn.
    let buffer = Arc::new(TokioMutex::new(Vec::new()));
    adopt(&session, &buffer).await;
    let producer_guard = buffer.lock().await;

    let (tx, rx) = mpsc::channel::<EngineEvent>(4);
    drop(tx);
    drop(client); // client gone: the drain takes the #666 disconnect path

    let drain = tokio::spawn(drain_submit_events(
        rx,
        budget,
        registry,
        Arc::clone(&session),
        writer,
        "s_lock".into(),
        1,
        RequestId::Number(9),
    ));

    // Abort/history/lifecycle must still be served while the drain waits for
    // the producer to release its buffer. Assert on the WRITE lock: a read
    // lock is shared, so it stays acquirable even when the sync holds a read
    // guard across the await — which would still block every submit/install.
    tokio::time::sleep(Duration::from_millis(100)).await;
    let exclusive = tokio::time::timeout(Duration::from_millis(500), async {
        session.engine_write().await.get_messages().len()
    })
    .await;
    assert!(
        exclusive.is_ok(),
        "engine write blocked: the disconnect sync held a guard across the producer await"
    );

    drop(producer_guard);
    tokio::time::timeout(Duration::from_secs(5), drain)
        .await
        .expect("drain did not finish after the producer released its buffer")
        .unwrap();
}

#[tokio::test]
async fn stale_pending_handle_is_not_installed() {
    let dir = tempdir().unwrap();
    let (_budget, _registry, session) = make_state(dir.path(), "s_stale").await;

    let stale = Arc::new(TokioMutex::new(Vec::new()));
    let current = Arc::new(TokioMutex::new(Vec::new()));
    adopt(&session, &stale).await;
    // A newer turn adopts its own buffer before the orphan's sync lands.
    adopt(&session, &current).await;

    let mut engine = session.engine_write().await;
    assert!(!engine.install_synced_messages(&stale, Vec::new()));
    drop(engine);
    // The stale call cleared nothing: the newer turn's buffer is still current.
    let registered = session.engine_read().await.pending_messages_handle();
    assert!(Arc::ptr_eq(&registered.expect("buffer cleared"), &current));

    let mut engine = session.engine_write().await;
    assert!(engine.install_synced_messages(&current, Vec::new()));
    assert!(engine.pending_messages_handle().is_none());
}
