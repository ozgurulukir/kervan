//! SmartUI live-data actor: owns one connection's data watches so file reads
//! and watch callbacks never contend with the WebSocket loop.

use crate::data_channel::{
    handle_data_action, DataMsg, DataOpts, DATA_ALLOWED_FILES, MAX_DATA_WATCHES_PER_CONNECTION,
};
use crate::data_watch::ConnectionWatches;
use crate::sink::MessageSink;
use serde_json::json;
use std::sync::Arc;
use tokio::sync::mpsc;

pub(crate) async fn run(
    root: Option<std::path::PathBuf>,
    sink: Arc<dyn MessageSink>,
    mut data_rx: mpsc::UnboundedReceiver<DataMsg>,
    mut close_rx: mpsc::UnboundedReceiver<()>,
) {
    let mut watches: Option<ConnectionWatches> = root
        .as_ref()
        .and_then(|root| ConnectionWatches::new(root.clone(), DATA_ALLOWED_FILES).ok());
    loop {
        tokio::select! {
            _ = close_rx.recv() => break,
            message = data_rx.recv() => {
                let Some(message) = message else { break };
                let Some(root) = root.as_deref() else {
                    send_data_error(&sink, &message, "No state root: neither KERVAN_HOME nor HOME/USERPROFILE is set, so the live data channel is disabled");
                    continue;
                };
                let Some(watches) = watches.as_mut() else {
                    send_data_error(&sink, &message, "Live data watcher unavailable");
                    continue;
                };
                let opts = DataOpts {
                    allowed: DATA_ALLOWED_FILES,
                    max_watches: MAX_DATA_WATCHES_PER_CONNECTION,
                };
                handle_data_action(Some(root), watches, Arc::clone(&sink), message, &opts).await;
            }
        }
    }
    drop(watches);
}

pub(crate) fn send_data_error(sink: &Arc<dyn MessageSink>, message: &DataMsg, error: &str) {
    if message.id.is_empty() {
        return;
    }
    sink.send(
        &json!({ "type": "data", "id": message.id, "op": "error", "message": error }).to_string(),
    );
}
