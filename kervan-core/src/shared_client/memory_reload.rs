//! `memoryReload` IPC handler: explicit reload of live stores from disk (#1368).

use kervan_core::engine::memory::{reload_succeeded, StoreReloadOutcome};
use kervan_core::ipc::protocol::RequestId;

use super::WriterRef;
use crate::SharedState;

pub(super) async fn scm_memory_reload(shared: &SharedState, writer: WriterRef<'_>, id: RequestId) {
    let outcomes: Vec<StoreReloadOutcome> = shared.memory_stores.reload_all().await;
    let success = reload_succeeded(&outcomes);
    let mut conn_guard = writer.lock().await;
    super::log_send(
        conn_guard
            .send_response(
                id,
                serde_json::json!({
                    "success": success,
                    "stores": outcomes,
                }),
            )
            .await,
    );
}
