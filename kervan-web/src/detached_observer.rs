//! Detached-observer cap (#651, #741).
//!
//! Ported from `gateways/web/src/detachedObserver.ts`. A socket that closes
//! mid-turn keeps its IPC connection attached so the run can finish. A
//! reattached tab listens on the session record's sinks, so the cap settles it
//! there — under the key the run BEGAN with, captured at arm time.

use crate::session_turns::SessionTurnRegistry;
use crate::ws_frames::{to_string, StreamFrame};
use std::sync::Arc;
use std::time::Duration;
use tokio::task::AbortHandle;

pub const DETACHED_CAP_CODE: &str = "detached_turn_cap";
pub const DETACHED_TURN_CAP_MS: u64 = 10 * 60_000;
pub const DETACHED_CAP_MESSAGE: &str =
    "The gateway stopped observing this turn (10m cap); its final state is unknown.";

/// A cancellation handle: dropping or stopping it releases the IPC observer.
pub struct DetachedCapHandle {
    abort: AbortHandle,
}

impl DetachedCapHandle {
    pub fn stop(self) {
        self.abort.abort();
    }
}

/// Arm the cap. `key` is moved into the task, so a later `/projects` switch
/// cannot redirect the settlement to a record the run never used.
pub fn arm_detached_cap(
    key: String,
    turns: Arc<SessionTurnRegistry>,
    release: impl FnOnce() + Send + 'static,
    session: String,
    warn: impl Fn(&str) + Send + Sync + 'static,
    cap_ms: u64,
) -> DetachedCapHandle {
    let task = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(cap_ms)).await;
        warn(&format!(
            "[web] detached turn cap elapsed (session={session}); releasing IPC"
        ));
        turns.broadcast(
            &key,
            &to_string(&StreamFrame::terminal(
                DETACHED_CAP_CODE,
                DETACHED_CAP_MESSAGE,
            )),
        );
        turns.release_sinks(&key);
        release();
    });
    DetachedCapHandle {
        abort: task.abort_handle(),
    }
}

#[cfg(test)]
#[path = "detached_observer_tests.rs"]
mod tests;
