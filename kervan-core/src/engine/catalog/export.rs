use std::future::Future;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use tokio::sync::Notify;

use atomic_write_file::AtomicWriteFile;

use crate::engine::catalog::entry::IndexEntry;
use crate::engine::catalog::CatalogError;

/// Synchronously writes a snapshot of catalog entries to disk atomically using `atomic-write-file`.
pub fn export_snapshot(path: &Path, entries: &[IndexEntry]) -> Result<(), CatalogError> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent).map_err(CatalogError::Io)?;
        }
    }

    let mut file = AtomicWriteFile::options()
        .open(path)
        .map_err(|e| CatalogError::Storage(format!("Failed to open atomic export file: {}", e)))?;

    for entry in entries {
        let mut line =
            serde_json::to_string(entry).map_err(|e| CatalogError::Serialization(e.to_string()))?;
        line.push('\n');
        file.write_all(line.as_bytes())
            .map_err(|e| CatalogError::Storage(format!("Failed writing export line: {}", e)))?;
    }

    file.commit()
        .map_err(|e| CatalogError::Storage(format!("Failed to commit atomic export: {}", e)))?;

    Ok(())
}

/// Snapshot source for the debounced worker.
///
/// The worker runs inside a tokio task, so the getter is async by construction:
/// a blocking read there panics with "Cannot block the current thread from
/// within a runtime", and under the release profile (`panic = "abort"`) that
/// panic takes the whole process down (#843).
///
/// The worker awaits this with no deadline. Every catalog writer holds the lock
/// in a block scope, so a read cannot park behind a writer indefinitely; if that
/// ever stops being true, the exporter goes quiet rather than panicking, which
/// is exactly the failure mode #843 taught us to look for (#848).
pub type EntriesFuture = Pin<Box<dyn Future<Output = Vec<IndexEntry>> + Send>>;

/// Commit a snapshot only if no newer snapshot has already reached disk.
///
/// An explicit flush and a worker write can both be queued on the blocking pool
/// at the same time. Without this guard a slow worker write of an older snapshot
/// could land after the flush and roll `catalog.jsonl` back to a stale tail.
/// The mutex serialises check-and-commit; it is held only inside the blocking
/// task, never across an await.
fn write_if_current(
    path: &Path,
    entries: &[IndexEntry],
    generation: u64,
    committed: &std::sync::Mutex<u64>,
) -> Result<(), CatalogError> {
    let mut guard = committed.lock().unwrap_or_else(|e| e.into_inner());
    if generation > *guard {
        export_snapshot(path, entries)?;
        *guard = generation;
    }
    Ok(())
}

/// Debounced coordinator for background atomic snapshot exports.
pub struct DebouncedExporter {
    target_path: PathBuf,
    dirty: Arc<AtomicBool>,
    notify: Arc<Notify>,
    shutdown: Arc<AtomicBool>,
    /// Bumped on every dirty signal and every explicit flush: a snapshot is
    /// identified by the generation observed when it was taken.
    generation: Arc<AtomicU64>,
    /// Highest generation whose snapshot has reached disk.
    committed_generation: Arc<std::sync::Mutex<u64>>,
}

impl DebouncedExporter {
    pub fn new(
        target_path: PathBuf,
        get_entries: impl Fn() -> EntriesFuture + Send + Sync + 'static,
        debounce_duration: std::time::Duration,
    ) -> Self {
        let dirty = Arc::new(AtomicBool::new(false));
        let notify = Arc::new(Notify::new());
        let shutdown = Arc::new(AtomicBool::new(false));
        let generation = Arc::new(AtomicU64::new(0));
        let committed_generation = Arc::new(std::sync::Mutex::new(0));

        let worker_dirty = dirty.clone();
        let worker_notify = notify.clone();
        let worker_shutdown = shutdown.clone();
        let worker_generation = generation.clone();
        let worker_committed = committed_generation.clone();
        let worker_path = target_path.clone();

        tokio::spawn(async move {
            loop {
                worker_notify.notified().await;
                if worker_shutdown.load(Ordering::Relaxed) {
                    if worker_dirty.swap(false, Ordering::SeqCst) {
                        let gen = worker_generation.load(Ordering::SeqCst);
                        let entries = get_entries().await;
                        let path = worker_path.clone();
                        let committed = worker_committed.clone();
                        let _ = tokio::task::spawn_blocking(move || {
                            write_if_current(&path, &entries, gen, &committed)
                        })
                        .await;
                    }
                    break;
                }

                // Debounce sleep
                tokio::time::sleep(debounce_duration).await;

                if worker_dirty.swap(false, Ordering::SeqCst) {
                    let gen = worker_generation.load(Ordering::SeqCst);
                    let entries = get_entries().await;
                    let path = worker_path.clone();
                    let committed = worker_committed.clone();
                    let _ = tokio::task::spawn_blocking(move || {
                        write_if_current(&path, &entries, gen, &committed)
                    })
                    .await;
                }
            }
        });

        Self {
            target_path,
            dirty,
            notify,
            shutdown,
            generation,
            committed_generation,
        }
    }

    /// Mark the catalog as dirty and signal the debounced worker.
    pub fn schedule_export(&self) {
        self.dirty.store(true, Ordering::SeqCst);
        self.generation.fetch_add(1, Ordering::SeqCst);
        self.notify.notify_one();
    }

    /// Flush the snapshot immediately if dirty.
    pub async fn flush_now(&self, entries: Vec<IndexEntry>) -> Result<(), CatalogError> {
        self.dirty.store(false, Ordering::SeqCst);
        let gen = self.generation.fetch_add(1, Ordering::SeqCst) + 1;
        let path = self.target_path.clone();
        let committed = self.committed_generation.clone();
        tokio::task::spawn_blocking(move || write_if_current(&path, &entries, gen, &committed))
            .await
            .map_err(|e| CatalogError::Storage(format!("Export flush join error: {}", e)))?
    }
}

impl Drop for DebouncedExporter {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::Relaxed);
        self.notify.notify_one();
    }
}

#[cfg(test)]
#[path = "export_tests.rs"]
mod tests;
