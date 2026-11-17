//! TTL expiration queue using [`tokio_util::time::DelayQueue`].
//!
//! Tracks time-to-live expiration for catalog entries using a single timing wheel,
//! marking expired entries Yellow / NeedsRecheck upon duration elapse.

use futures::StreamExt;
use std::collections::HashMap;
use std::time::Duration;
use tokio::sync::mpsc;
#[cfg(test)]
use tokio::sync::oneshot;
use tokio_util::time::delay_queue::Key;
use tokio_util::time::DelayQueue;

/// Commands sent to the background TTL manager.
#[derive(Debug)]
pub enum TtlCommand {
    Register {
        urn: String,
        ttl: Duration,
    },
    Stop,
    #[cfg(test)]
    Len(oneshot::Sender<usize>),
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
            // One live delay entry per URN. Without this map, every recheck
            // appends another node, keeps the *old* (shorter) deadline and
            // fires a duplicate expiry (issue #454 finding 1).
            let mut keys: HashMap<String, Key> = HashMap::new();

            loop {
                tokio::select! {
                    Some(cmd) = rx.recv() => {
                        match cmd {
                            TtlCommand::Register { urn, ttl } => {
                                if let Some(key) = keys.get(&urn) {
                                    // reset() replaces the deadline with the new
                                    // TTL, so a longer TTL actually extends it.
                                    queue.reset(key, ttl);
                                } else {
                                    let key = queue.insert(urn.clone(), ttl);
                                    keys.insert(urn, key);
                                }
                            }
                            TtlCommand::Stop => {
                                break;
                            }
                            #[cfg(test)]
                            TtlCommand::Len(resp) => {
                                let _ = resp.send(queue.len());
                            }
                        }
                    }
                    Some(expired) = queue.next(), if !queue.is_empty() => {
                        let urn = expired.into_inner();
                        keys.remove(&urn);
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

    /// Number of live delay entries (test seam for the keyed-replacement
    /// invariant; not part of the production API).
    #[cfg(test)]
    pub async fn len(&self) -> usize {
        let (tx, rx) = oneshot::channel();
        if self.tx.send(TtlCommand::Len(tx)).is_err() {
            return 0;
        }
        rx.await.unwrap_or(0)
    }

    #[cfg(test)]
    pub async fn is_empty(&self) -> bool {
        self.len().await == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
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

    #[tokio::test]
    async fn test_ttl_re_registration_replaces_entry() {
        let count = Arc::new(AtomicUsize::new(0));
        let c = count.clone();
        let manager = TtlManager::spawn(move |urn| {
            if urn == "urn:test:replace" {
                c.fetch_add(1, Ordering::SeqCst);
            }
        });

        for _ in 0..100 {
            manager.register("urn:test:replace", Duration::from_millis(80));
        }
        // Len is processed after every Register on the same channel.
        assert_eq!(manager.len().await, 1, "exactly one queue entry per URN");
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert_eq!(
            count.load(Ordering::SeqCst),
            1,
            "duplicate registrations must not fire duplicate expiries"
        );
        manager.stop();
    }

    #[tokio::test]
    async fn test_ttl_re_registration_extends_deadline() {
        let count = Arc::new(AtomicUsize::new(0));
        let c = count.clone();
        let manager = TtlManager::spawn(move |urn| {
            if urn == "urn:test:extend" {
                c.fetch_add(1, Ordering::SeqCst);
            }
        });

        manager.register("urn:test:extend", Duration::from_millis(60));
        manager.register("urn:test:extend", Duration::from_millis(250));
        tokio::time::sleep(Duration::from_millis(120)).await;
        assert_eq!(
            count.load(Ordering::SeqCst),
            0,
            "the old shorter deadline must no longer fire"
        );
        assert_eq!(manager.len().await, 1);
        tokio::time::sleep(Duration::from_millis(220)).await;
        assert_eq!(
            count.load(Ordering::SeqCst),
            1,
            "extended deadline fires once"
        );
        manager.stop();
    }
}
