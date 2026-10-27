//! TTL expiration queue using [`tokio_util::time::DelayQueue`].
//!
//! Tracks time-to-live expiration for catalog entries using a single timing wheel,
//! marking expired entries Yellow / NeedsRecheck upon duration elapse.

use futures::StreamExt;
use std::time::Duration;
use tokio::sync::mpsc;
use tokio_util::time::DelayQueue;

/// Commands sent to the background TTL manager.
#[derive(Debug)]
pub enum TtlCommand {
    Register { urn: String, ttl: Duration },
    Stop,
}

/// Handle to register TTL expirations.
#[derive(Clone)]
pub struct TtlManager {
    tx: mpsc::UnboundedSender<TtlCommand>,
}

impl TtlManager {
    /// Spawn a background task managing the DelayQueue for TTL entries.
    ///
    /// When an entry expires, `on_expire(urn)` is invoked to trigger re-evaluation.
    pub fn spawn<F>(mut on_expire: F) -> Self
    where
        F: FnMut(String) + Send + 'static,
    {
        let (tx, mut rx) = mpsc::unbounded_channel::<TtlCommand>();

        tokio::spawn(async move {
            let mut queue = DelayQueue::new();

            loop {
                tokio::select! {
                    Some(cmd) = rx.recv() => {
                        match cmd {
                            TtlCommand::Register { urn, ttl } => {
                                queue.insert(urn, ttl);
                            }
                            TtlCommand::Stop => {
                                break;
                            }
                        }
                    }
                    Some(expired) = queue.next(), if !queue.is_empty() => {
                        let urn = expired.into_inner();
                        on_expire(urn);
                    }
                    else => {
                        break;
                    }
                }
            }
        });

        Self { tx }
    }

    /// Register a URN with a time-to-live duration.
    pub fn register(&self, urn: impl Into<String>, ttl: Duration) {
        let _ = self.tx.send(TtlCommand::Register {
            urn: urn.into(),
            ttl,
        });
    }

    /// Stop the TTL manager task.
    pub fn stop(&self) {
        let _ = self.tx.send(TtlCommand::Stop);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;

    #[tokio::test]
    async fn test_ttl_manager_expires_entry() {
        let expired_flag = Arc::new(AtomicBool::new(false));
        let flag_clone = expired_flag.clone();

        let manager = TtlManager::spawn(move |urn| {
            if urn == "urn:test:ttl" {
                flag_clone.store(true, Ordering::SeqCst);
            }
        });

        manager.register("urn:test:ttl", Duration::from_millis(50));

        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(expired_flag.load(Ordering::SeqCst));

        manager.stop();
    }
}
