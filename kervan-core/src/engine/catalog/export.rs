use std::future::Future;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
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

/// Debounced coordinator for background atomic snapshot exports.
pub struct DebouncedExporter {
    target_path: PathBuf,
    dirty: Arc<AtomicBool>,
    notify: Arc<Notify>,
    shutdown: Arc<AtomicBool>,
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

        let worker_dirty = dirty.clone();
        let worker_notify = notify.clone();
        let worker_shutdown = shutdown.clone();
        let worker_path = target_path.clone();

        tokio::spawn(async move {
            loop {
                worker_notify.notified().await;
                if worker_shutdown.load(Ordering::Relaxed) {
                    if worker_dirty.swap(false, Ordering::SeqCst) {
                        let entries = get_entries().await;
                        let path = worker_path.clone();
                        let _ =
                            tokio::task::spawn_blocking(move || export_snapshot(&path, &entries))
                                .await;
                    }
                    break;
                }

                // Debounce sleep
                tokio::time::sleep(debounce_duration).await;

                if worker_dirty.swap(false, Ordering::SeqCst) {
                    let entries = get_entries().await;
                    let path = worker_path.clone();
                    let _ =
                        tokio::task::spawn_blocking(move || export_snapshot(&path, &entries)).await;
                }
            }
        });

        Self {
            target_path,
            dirty,
            notify,
            shutdown,
        }
    }

    /// Mark the catalog as dirty and signal the debounced worker.
    pub fn schedule_export(&self) {
        self.dirty.store(true, Ordering::SeqCst);
        self.notify.notify_one();
    }

    /// Flush the snapshot immediately if dirty.
    pub async fn flush_now(&self, entries: Vec<IndexEntry>) -> Result<(), CatalogError> {
        self.dirty.store(false, Ordering::SeqCst);
        let path = self.target_path.clone();
        tokio::task::spawn_blocking(move || export_snapshot(&path, &entries))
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
mod tests {
    use super::*;
    use chrono::Utc;
    use std::path::PathBuf;
    use tempfile::tempdir;

    use crate::engine::catalog::entry::{IndexCategory, Provenance};

    fn make_test_entry(urn: &str) -> IndexEntry {
        IndexEntry {
            urn: urn.to_string(),
            category: IndexCategory::Artifact,
            name: "test".to_string(),
            relative_path: PathBuf::from("artifacts/test.txt"),
            content_hash: "abcd".to_string(),
            size_bytes: 42,
            created_at: Utc::now(),
            updated_at: Utc::now(),
            provenance: Provenance::default(),
            metadata: serde_json::json!({}),
        }
    }

    #[test]
    fn test_atomic_export_and_read() {
        let dir = tempdir().unwrap();
        let export_path = dir.path().join("catalog.jsonl");

        let entries = vec![
            make_test_entry("urn:kervan:artifact:proj:1"),
            make_test_entry("urn:kervan:artifact:proj:2"),
        ];

        export_snapshot(&export_path, &entries).unwrap();

        let content = std::fs::read_to_string(&export_path).unwrap();
        let lines: Vec<&str> = content.lines().collect();
        assert_eq!(lines.len(), 2);
    }
}
