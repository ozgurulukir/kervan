//! The minimal send surface the SmartUI channels need — a WebSocket sender
//! satisfies it, and tests record the messages instead.

/// Best-effort text sink. Errors are deliberately swallowed: a closed socket
/// must never turn a snapshot into a daemon-level failure.
pub trait MessageSink: Send + Sync {
    fn send(&self, text: &str);
}

/// Bridges the channel sink to the WebSocket writer task.
impl MessageSink for tokio::sync::mpsc::UnboundedSender<String> {
    fn send(&self, text: &str) {
        let _ = tokio::sync::mpsc::UnboundedSender::send(self, text.to_owned());
    }
}
