//! Per-connection filesystem watch registry for the SmartUI data channel.
//! Port of `gateways/web/src/dataWatch.ts`.
//!
//! One debounced OS watcher per parent directory, shared by every bound file in
//! it: the daemon replaces state files via write-temp + rename, which swaps the
//! inode, so a per-file watch would go dead on the first rewrite. Directory
//! events name the changed entry; each bound file filters to its own path and
//! pushes a re-read through its sink. Watches are bounded by the caller's cap.

use crate::data_channel::{parse_data_file, safe_data_path, DataError};
use crate::data_path::is_data_path_allowed_in;
use crate::sink::MessageSink;
use notify::RecursiveMode;
use notify_debouncer_full::{new_debouncer, DebounceEventResult, Debouncer, RecommendedCache};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

/// Coalesce the event burst a single rewrite produces into one re-read.
pub const DATA_UPDATE_DEBOUNCE_MS: u64 = 150;
/// One-shot compensating re-read after a rotation rename gap (ENOENT).
pub const ROTATION_RETRY_MS: u64 = DATA_UPDATE_DEBOUNCE_MS * 2;

#[derive(Clone)]
struct Binding {
    id: String,
    tail: Option<usize>,
    dir: PathBuf,
    sink: Arc<dyn MessageSink>,
}

struct WatchShared {
    root: PathBuf,
    allowed: &'static [&'static str],
    bindings: Mutex<HashMap<PathBuf, Binding>>,
    changes: mpsc::UnboundedSender<PathBuf>,
}

/// One registry per WebSocket connection; dropped wholesale on close.
pub struct ConnectionWatches {
    shared: Arc<WatchShared>,
    watched_dirs: HashSet<PathBuf>,
    debouncer: Debouncer<notify::RecommendedWatcher, RecommendedCache>,
    push_task: JoinHandle<()>,
}

impl ConnectionWatches {
    pub fn new(root: PathBuf, allowed: &'static [&'static str]) -> Result<Self, notify::Error> {
        let (changes_tx, changes_rx) = mpsc::unbounded_channel::<PathBuf>();
        let shared = Arc::new(WatchShared {
            root,
            allowed,
            bindings: Mutex::new(HashMap::new()),
            changes: changes_tx,
        });

        let callback_shared = Arc::clone(&shared);
        let debouncer = new_debouncer(
            Duration::from_millis(DATA_UPDATE_DEBOUNCE_MS),
            None,
            move |result: DebounceEventResult| {
                let Ok(events) = result else { return };
                let guard = callback_shared
                    .bindings
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                for event in events {
                    if event.event.paths.is_empty() {
                        for path in guard.keys() {
                            let _ = callback_shared.changes.send(path.clone());
                        }
                    } else {
                        for path in &event.event.paths {
                            if guard.contains_key(path) {
                                let _ = callback_shared.changes.send(path.clone());
                            }
                        }
                    }
                }
            },
        )?;

        let push_shared = Arc::clone(&shared);
        let push_task = tokio::spawn(Self::push_loop(push_shared, changes_rx));
        Ok(Self {
            shared,
            watched_dirs: HashSet::new(),
            debouncer,
            push_task,
        })
    }

    /// Bind one path; the first requested tail wins. Returns false when the
    /// parent cannot be watched (snapshot-only mode).
    pub fn bind(
        &mut self,
        path: PathBuf,
        id: String,
        tail: Option<usize>,
        sink: Arc<dyn MessageSink>,
    ) -> bool {
        if self.has(&path) {
            return true; // one bind per path — first tail wins
        }
        let Some(dir) = path.parent().map(Path::to_path_buf) else {
            return false;
        };
        // Watch first: a directory that cannot be watched must not consume a
        // slot in the per-connection cap (snapshot-only mode, as in the TS).
        if !self.watched_dirs.contains(&dir) {
            if self
                .debouncer
                .watch(&dir, RecursiveMode::NonRecursive)
                .is_err()
            {
                return false;
            }
            self.watched_dirs.insert(dir.clone());
        }
        self.shared
            .bindings
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(
                path,
                Binding {
                    id,
                    tail,
                    dir,
                    sink,
                },
            );
        true
    }

    pub fn has(&self, path: &Path) -> bool {
        self.shared
            .bindings
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains_key(path)
    }

    pub fn len(&self) -> usize {
        self.shared
            .bindings
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Drop one bound file; unwatch its parent when it empties.
    pub fn unbind(&mut self, path: &Path) {
        let dir = self
            .shared
            .bindings
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(path)
            .map(|binding| binding.dir);
        if let Some(dir) = dir {
            let still_used = self
                .shared
                .bindings
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .values()
                .any(|binding| binding.dir == dir);
            if !still_used && self.watched_dirs.remove(&dir) {
                let _ = self.debouncer.unwatch(&dir);
            }
        }
    }

    /// Drop every binding and watcher for this connection.
    pub fn close_all(&mut self) {
        self.shared
            .bindings
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        for dir in std::mem::take(&mut self.watched_dirs) {
            let _ = self.debouncer.unwatch(&dir);
        }
    }

    async fn push_loop(shared: Arc<WatchShared>, mut changes: mpsc::UnboundedReceiver<PathBuf>) {
        while let Some(path) = changes.recv().await {
            let binding = {
                let guard = shared.bindings.lock().unwrap_or_else(|e| e.into_inner());
                guard.get(&path).cloned()
            };
            let Some(binding) = binding else { continue };
            let raw = path.to_string_lossy();
            let Some(rechecked) = safe_data_path(&shared.root, &raw, None) else {
                drop_binding(&shared, &path); // a symlink was planted — stop pushing
                continue;
            };
            if !is_data_path_allowed_in(&shared.root, &rechecked, shared.allowed) {
                drop_binding(&shared, &path);
                continue;
            }
            match parse_data_file(&rechecked, binding.tail).await {
                Ok(body) => push(&binding, &path, body),
                Err(DataError::NotFound) => {
                    // Rotation can leave the file briefly absent between rename
                    // and recreate; one compensating re-read covers the gap.
                    tokio::time::sleep(Duration::from_millis(ROTATION_RETRY_MS)).await;
                    if let Ok(body) = parse_data_file(&rechecked, binding.tail).await {
                        push(&binding, &path, body);
                    }
                }
                Err(_) => {} // mid-write or removed — the next event compensates
            }
        }
    }
}

impl Drop for ConnectionWatches {
    fn drop(&mut self) {
        self.push_task.abort();
    }
}

fn drop_binding(shared: &WatchShared, path: &Path) {
    shared
        .bindings
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(path);
}

fn push(binding: &Binding, path: &Path, body: serde_json::Value) {
    let message = serde_json::json!({
        "type": "data",
        "id": binding.id,
        "op": "update",
        "path": path,
        "body": body,
    });
    binding.sink.send(&message.to_string());
}

#[cfg(test)]
#[path = "data_watch_tests.rs"]
mod tests;
