//! Shared executor channel handles (#1194): lifted out of the oversized
//! `executor.rs` so the permission-audit additions keep the length ratchet.

use serde_json::Value;

use super::trait_def::ProgressSender;
use crate::engine::query_engine::EngineEvent;

/// A ProgressSender that forwards progress events through an mpsc channel as EngineEvents.
pub struct ChannelProgressSender {
    tx: tokio::sync::mpsc::Sender<EngineEvent>,
}

impl ChannelProgressSender {
    pub fn new(tx: tokio::sync::mpsc::Sender<EngineEvent>) -> Self {
        Self { tx }
    }
}

#[async_trait::async_trait]
impl ProgressSender for ChannelProgressSender {
    async fn send_progress(&self, tool_use_id: &str, data: Value) {
        let _ = self
            .tx
            .send(EngineEvent::Progress {
                tool_use_id: tool_use_id.to_string(),
                data,
            })
            .await;
    }
}

/// Working handle for interactive permission checks inside the executor: the
/// engine's PermissionBridge joined with the event channel of the turn
/// currently being executed.
#[derive(Clone)]
pub struct PermissionChannels {
    pub bridge: crate::permissions::PermissionBridge,
    pub event_tx: tokio::sync::mpsc::Sender<EngineEvent>,
}

impl PermissionChannels {
    pub fn new(
        bridge: crate::permissions::PermissionBridge,
        event_tx: tokio::sync::mpsc::Sender<EngineEvent>,
    ) -> Self {
        Self { bridge, event_tx }
    }
}
