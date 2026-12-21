//! Dedicated control connection so abort and permission responses land while
//! the main connection's serial loop is parked inside a turn.
//!
//! Mirrors `ts-ipc/controlChannel.ts`: setup failure degrades to the main
//! connection with timeouts disabled; a drop after setup clears the channel
//! so the next request transparently falls back.

use crate::ipc_stream::{IpcHandle, IpcSession, RpcError, SessionEvent};
use serde_json::Value;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const SETUP_TIMEOUT: Duration = Duration::from_secs(60);

static NEXT_GENERATION: AtomicU64 = AtomicU64::new(1);

struct Live {
    generation: u64,
    handle: IpcHandle,
    session: Arc<IpcSession>,
}

impl Drop for Live {
    fn drop(&mut self) {
        self.session.close();
    }
}

struct Inner {
    live: Arc<Mutex<Option<Live>>>,
    fallback: IpcHandle,
}

impl Drop for Inner {
    fn drop(&mut self) {
        let live = self.live.lock().unwrap_or_else(|e| e.into_inner()).take();
        drop(live);
    }
}

#[derive(Clone)]
pub struct ControlChannel {
    inner: Arc<Inner>,
}

impl ControlChannel {
    pub async fn attach(socket_path: &Path, init_params: Value, fallback: IpcHandle) -> Self {
        let live = Arc::new(Mutex::new(None));
        let channel = Self {
            inner: Arc::new(Inner {
                live: Arc::clone(&live),
                fallback,
            }),
        };
        let mut session = match IpcSession::connect(socket_path).await {
            Ok(session) => session,
            Err(error) => {
                tracing::warn!(
                    "[web] control channel setup failed ({error}); control RPCs degrade to the main connection"
                );
                return channel;
            }
        };
        let handle = session.handle();
        if let Err(error) = handle
            .request("initialize", init_params, Some(SETUP_TIMEOUT))
            .await
        {
            tracing::warn!(
                "[web] control channel initialize failed ({error}); control RPCs degrade to the main connection"
            );
            session.close();
            return channel;
        }
        let events = session.take_events();
        let session = Arc::new(session);
        let generation = NEXT_GENERATION.fetch_add(1, Ordering::Relaxed);
        {
            let mut guard = live.lock().unwrap_or_else(|e| e.into_inner());
            *guard = Some(Live {
                generation,
                handle,
                session: Arc::clone(&session),
            });
        }
        tokio::spawn(async move {
            let mut events = events;
            while let Some(event) = events.recv().await {
                if matches!(event, SessionEvent::Disconnected) {
                    break;
                }
            }
            {
                let mut guard = live.lock().unwrap_or_else(|e| e.into_inner());
                if guard
                    .as_ref()
                    .is_some_and(|entry| entry.generation == generation)
                {
                    guard.take();
                }
            }
            session.close();
        });
        channel
    }

    async fn fallback_request(&self, method: &str, params: Value) -> Result<Value, RpcError> {
        self.inner.fallback.request(method, params, None).await
    }

    /// Send an abort/permission RPC; a transport failure retries once on the
    /// main connection (the control loop is parked only mid-turn, not dead).
    pub async fn request(&self, method: &str, params: Value) -> Result<Value, RpcError> {
        let live_handle = {
            let guard = self.inner.live.lock().unwrap_or_else(|e| e.into_inner());
            guard
                .as_ref()
                .map(|entry| (entry.generation, entry.handle.clone()))
        };
        let Some((generation, handle)) = live_handle else {
            return self.fallback_request(method, params).await;
        };
        match handle.request(method, params.clone(), None).await {
            Err(error @ (RpcError::Closed | RpcError::Transport(_))) => {
                tracing::warn!("[web] control channel request failed ({error}); falling back");
                {
                    let mut guard = self.inner.live.lock().unwrap_or_else(|e| e.into_inner());
                    if guard
                        .as_ref()
                        .is_some_and(|entry| entry.generation == generation)
                    {
                        guard.take();
                    }
                }
                self.fallback_request(method, params).await
            }
            other => other,
        }
    }
}
