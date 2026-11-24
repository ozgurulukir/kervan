//! Turn-end message sync: copy the message buffer a detached query loop owns
//! back into the engine, and the engine/session accessors that let the wait for
//! that buffer happen with **no engine lock held** (AGENTS.md §3D).
//!
//! Split out of `query_engine.rs` so the sync path and its `Arc::ptr_eq`
//! staleness guard live in one place and the file-length ratchet stays honest.
//!
//! The buffer (`pending_messages`) is held by a `tokio::spawn`ed query loop for
//! the *entire* turn, so locking it while holding the session's engine write
//! guard parks every abort and history reader for the rest of an orphaned turn
//! (#676). A second submit is refused earlier, by the submitter slot.

use std::sync::Arc;

use tokio::sync::Mutex;

use crate::engine::query_engine::QueryEngine;
use crate::engine::shared_session::SharedSession;
use crate::models::message::Message;

impl QueryEngine {
    /// Sync messages back from the spawned query loop task.
    /// Must be called after the query loop completes (after draining the event rx).
    pub async fn sync_messages(&mut self) {
        if let Some(pending) = self.pending_messages.take() {
            let msgs = pending.lock().await;
            self.messages = msgs.clone();
        }
        // Clean up incomplete tool calls at the end of message history.
        // After abort, the last assistant message may contain tool_use blocks
        // without a corresponding tool_result user message, which causes API errors.
        self.cleanup_incomplete_tool_calls();
    }

    /// Clone the handle to the message buffer the in-flight query loop owns,
    /// without taking it. `None` when no turn is in flight.
    pub fn pending_messages_handle(&self) -> Option<Arc<Mutex<Vec<Message>>>> {
        self.pending_messages.clone()
    }

    /// Register the buffer a freshly spawned query loop owns, so the turn-end
    /// sync knows whose messages to copy back.
    pub fn adopt_pending_messages(&mut self, handle: Arc<Mutex<Vec<Message>>>) {
        self.pending_messages = Some(handle);
    }

    /// Install a snapshot captured while `handle` was locked, clearing the
    /// registered buffer so it is consumed once.
    ///
    /// No-op returning `false` when `handle` is no longer the registered buffer
    /// (`Arc::ptr_eq`): a newer turn has adopted its own buffer, and adopting
    /// this snapshot would clobber messages that turn already owns.
    pub fn install_synced_messages(
        &mut self,
        handle: &Arc<Mutex<Vec<Message>>>,
        snapshot: Vec<Message>,
    ) -> bool {
        let still_current = self
            .pending_messages
            .as_ref()
            .is_some_and(|current| Arc::ptr_eq(current, handle));
        if !still_current {
            // A newer turn owns the session; normalise what we already hold.
            self.cleanup_incomplete_tool_calls();
            return false;
        }
        self.pending_messages = None;
        self.messages = snapshot;
        // Same normalisation `sync_messages` runs: after an abort the last
        // assistant message can carry tool_use blocks with no tool_result,
        // which the API rejects.
        self.cleanup_incomplete_tool_calls();
        true
    }
}

impl SharedSession {
    /// Wait for the turn's producer to release its message buffer, then install
    /// the snapshot — the wait happens with **no** engine lock held (#676).
    ///
    /// Returns `false` when no turn is in flight, or when a newer turn has taken
    /// the engine over and the snapshot was dropped. The staleness branch is
    /// defence-in-depth: the submitter slot is held until after this call, so
    /// today's callers cannot reach it — it exists so a future cl::release
    /// ordering change degrades to "drop the stale snapshot", not to
    /// "install last turn's history over the new one".
    pub async fn sync_turn_messages(&self) -> bool {
        // Clone the handle under a read lock, then release it before parking.
        let handle = self.engine_read().await.pending_messages_handle();
        let Some(handle) = handle else {
            // Nothing in flight: the stored history is already the truth.
            return false;
        };
        // The detached loop holds this mutex for its whole run; this is the only
        // place allowed to park on it, and it parks lock-free on our side.
        let snapshot = handle.lock().await.clone();
        self.engine_write()
            .await
            .install_synced_messages(&handle, snapshot)
    }
}
