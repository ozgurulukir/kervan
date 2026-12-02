//! Memory archive management for low-importance memories (`memory_archive.jsonl`).
//! Supports archival, restoration, and size-bounded cleanup.

use std::path::{Path, PathBuf};
use tokio::sync::Mutex;
use tracing::error;

use crate::engine::memory::{DecayConfig, MemoryEntry};

/// Archive file name for stored archived memories.
const ARCHIVE_FILE: &str = "memory_archive.jsonl";

/// Default maximum number of archived entries before cleanup is triggered.
const DEFAULT_MAX_ARCHIVE_SIZE: usize = 1000;

/// Result of an archive operation. `Default` = nothing archived (refused/failed).
#[derive(Debug, Clone, Default)]
pub struct ArchiveResult {
    /// IDs of memories that were archived.
    pub archived_ids: Vec<String>,
    /// Number of memories that were permanently deleted during cleanup.
    pub deleted_count: usize,
}

/// Memory archive for storing low-importance memories.
///
/// Archived memories are stored in a separate JSONL file and can be
/// restored to the active memory store if needed.
pub struct MemoryArchive {
    /// Archived memory entries.
    entries: Mutex<Vec<MemoryEntry>>,
    /// Path to the archive file.
    file_path: Mutex<PathBuf>,
    /// Serializes disk mutations (appends, whole-file rewrites, rollbacks)
    /// against each other so concurrent callers cannot race on `.tmp` /
    /// `rename` or clobber mutations on rollback (#750).
    persist: Mutex<()>,
    /// Maximum number of entries before cleanup.
    max_entries: std::sync::atomic::AtomicUsize,
}

impl MemoryArchive {
    pub fn max_entries(&self) -> usize {
        self.max_entries.load(std::sync::atomic::Ordering::Relaxed)
    }

    pub fn set_max_entries(&self, max: usize) {
        self.max_entries
            .store(max, std::sync::atomic::Ordering::Relaxed);
    }

    /// Load the memory archive from the resolved state root
    /// (`$KERVAN_HOME/memory_archive.jsonl`, else `<user home>/.kervan/…`);
    /// [`Self::no_root`] when no state root resolves (#669).
    pub fn load() -> Self {
        Self::home_path().map_or_else(Self::no_root, |path| Self::bind(path, "memories"))
    }

    /// `<state root>/<ARCHIVE_FILE>`, or `None` when no state root resolves.
    fn home_path() -> Option<PathBuf> {
        crate::brand::home_opt().map(|home| home.join(ARCHIVE_FILE))
    }

    /// An archive bound to no file: every read is empty, every write fails.
    fn no_root() -> Self {
        error!(
            "No state root: neither {} nor HOME/USERPROFILE is set — the memory archive is \
             disabled for this process (nothing read, nothing written)",
            crate::brand::env("HOME")
        );
        Self {
            entries: Mutex::new(Vec::new()),
            file_path: Mutex::new(PathBuf::new()),
            persist: Mutex::new(()),
            max_entries: std::sync::atomic::AtomicUsize::new(DEFAULT_MAX_ARCHIVE_SIZE),
        }
    }

    /// Bind an archive to `file_path`, reading whatever is already there.
    fn bind(file_path: PathBuf, label: &str) -> Self {
        let entries = Self::read_file(&file_path);
        crate::log_lifecycle!(
            info,
            "Loaded {} archived {label} from {}",
            entries.len(),
            file_path.display()
        );
        Self {
            entries: Mutex::new(entries),
            file_path: Mutex::new(file_path),
            persist: Mutex::new(()),
            max_entries: std::sync::atomic::AtomicUsize::new(DEFAULT_MAX_ARCHIVE_SIZE),
        }
    }

    /// Load an archive from an explicit file path (test seam) — tests must
    /// never touch the user's real `~/.kervan` archive.
    pub fn load_with_path(file_path: PathBuf) -> Self {
        Self::bind(file_path, "memories")
    }

    /// Load archive with custom configuration.
    pub fn load_with_config(config: &DecayConfig) -> Self {
        let archive = Self::load();
        archive.set_max_entries(config.max_entries);
        archive
    }

    /// Load project-level archive from <cwd>/.kervan/memory_archive.jsonl.
    /// Falls back to the global archive, then to [`Self::no_root`] (#669).
    pub fn load_for_project(cwd: &std::path::Path) -> Self {
        let file_path = if cwd.join(".kervan").exists() {
            cwd.join(".kervan").join(ARCHIVE_FILE)
        } else {
            match Self::home_path() {
                Some(global) => global,
                None => return Self::no_root(),
            }
        };
        Self::bind(file_path, "project memories")
    }

    /// Read archived memories from file.
    fn read_file(path: &PathBuf) -> Vec<MemoryEntry> {
        let _ = crate::platform::perms::secure_file(path);
        let content = match std::fs::read_to_string(path) {
            Ok(c) => c,
            Err(_) => return Vec::new(),
        };
        content
            .lines()
            .filter(|l| !l.trim().is_empty())
            .filter_map(|l| serde_json::from_str(l).ok())
            .collect()
    }

    /// Write all archived memories to file asynchronously.
    ///
    /// An empty path means "no state root" (see [`Self::no_root`]): refuse,
    /// because `with_extension` on an empty path yields a cwd-relative temp
    /// name and would seed a stray file (#669).
    async fn write_all_async(path: &Path, entries: &[MemoryEntry]) -> std::io::Result<()> {
        if path.as_os_str().is_empty() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "no state root to write memory_archive.jsonl under",
            ));
        }
        let lines: Vec<String> = entries
            .iter()
            .filter_map(|e| serde_json::to_string(e).ok())
            .collect();
        let body = if lines.is_empty() {
            String::new()
        } else {
            lines.join("\n") + "\n"
        };
        let tmp = path.with_extension("tmp");
        tokio::fs::write(&tmp, body.as_bytes()).await?;
        crate::engine::memory::store::ensure_private_perms_async(&tmp).await;
        tokio::fs::rename(&tmp, path).await?;
        crate::engine::memory::store::ensure_private_perms_async(path).await;
        Ok(())
    }

    /// Archive a single memory entry.
    ///
    /// Moves the memory to the archive storage and marks it as archived.
    /// Returns the archived memory entry with `archived` flag set to true.
    pub async fn archive_memory(&self, mut memory: MemoryEntry) -> MemoryEntry {
        let _persist = self.persist.lock().await;
        memory.archived = true;

        let line = match serde_json::to_string(&memory) {
            Ok(l) => l,
            Err(e) => {
                crate::log_lifecycle!(
                    warn,
                    "[memory-archive] WARNING: serialization failed: {}",
                    e
                );
                return memory;
            }
        };

        // Add to archive
        {
            let mut entries = self.entries.lock().await;
            entries.push(memory.clone());
        }

        // Append to file without holding entries lock
        let fp = self.file_path.lock().await.clone();
        use tokio::io::AsyncWriteExt;
        match tokio::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&fp)
            .await
        {
            Ok(mut f) => {
                if let Err(e) = f.write_all(format!("{}\n", line).as_bytes()).await {
                    crate::log_lifecycle!(
                        warn,
                        "[memory-archive] WARNING: append failed: {} — entry may be lost",
                        e
                    );
                } else {
                    let _ = f.flush().await;
                    drop(f);
                    crate::engine::memory::store::ensure_private_perms_async(&fp).await;
                }
            }
            Err(e) => {
                crate::log_lifecycle!(
                    warn,
                    "[memory-archive] WARNING: open failed for append {}: {}",
                    fp.display(),
                    e
                );
            }
        }

        memory
    }

    /// Archive multiple memories at once.
    ///
    /// This is more efficient than calling `archive_memory` multiple times
    /// as it performs a single file write.
    ///
    /// Returns the number of memories archived and deleted.
    pub async fn archive_memories(&self, memories: Vec<MemoryEntry>) -> ArchiveResult {
        self.try_archive_memories(memories)
            .await
            .unwrap_or_else(|e| {
                crate::log_lifecycle!(warn, "[memory-archive] WARNING: archive write failed: {e}");
                ArchiveResult {
                    archived_ids: Vec::new(),
                    deleted_count: 0,
                }
            })
    }

    pub async fn try_archive_memories(
        &self,
        memories: Vec<MemoryEntry>,
    ) -> std::io::Result<ArchiveResult> {
        if memories.is_empty() {
            return Ok(ArchiveResult {
                archived_ids: Vec::new(),
                deleted_count: 0,
            });
        }

        let _persist = self.persist.lock().await;
        let mut archived_ids = Vec::with_capacity(memories.len());
        let (pre_write, entries_snapshot, deleted_count) = {
            let mut entries = self.entries.lock().await;

            // Exact pre-write state, restored if the write below fails so no
            // entry lives only in memory (#667 review).
            let pre_write = entries.clone();

            for mut memory in memories {
                memory.archived = true;
                archived_ids.push(memory.id.clone());
                entries.push(memory);
            }

            // Check if cleanup is needed
            let max = self.max_entries();
            let deleted_count = if entries.len() > max {
                let delete_count = entries.len() - max;
                // Remove oldest entries (at the beginning)
                entries.drain(0..delete_count);
                crate::log_lifecycle!(
                    info,
                    "Archive cleanup: removed {} old entries (limit: {})",
                    delete_count,
                    max
                );
                delete_count
            } else {
                0
            };
            (pre_write, entries.clone(), deleted_count)
        };
        let fp = self.file_path.lock().await.clone();
        if let Err(e) = Self::write_all_async(&fp, &entries_snapshot).await {
            *self.entries.lock().await = pre_write;
            return Err(e);
        }

        Ok(ArchiveResult {
            archived_ids,
            deleted_count,
        })
    }

    /// Restore a memory from the archive by ID prefix.
    ///
    /// Removes the memory from the archive and returns it with `archived`
    /// flag set to false. The caller is responsible for adding it back
    /// to the active memory store.
    ///
    /// Returns `None` if no memory matches the ID prefix.
    pub async fn restore_memory(&self, id_prefix: &str) -> Option<MemoryEntry> {
        let _persist = self.persist.lock().await;
        let (mut memory, entries_snapshot) = {
            let mut entries = self.entries.lock().await;

            // Find and remove the memory
            let pos = entries.iter().position(|e| e.id.starts_with(id_prefix))?;
            let memory = entries.remove(pos);
            (memory, entries.clone())
        };

        // Mark as not archived
        memory.archived = false;

        // Update file without holding entries lock
        let fp = self.file_path.lock().await.clone();
        if let Err(e) = Self::write_all_async(&fp, &entries_snapshot).await {
            crate::log_lifecycle!(warn, "[memory-archive] WARNING: {e}");
        }

        crate::log_lifecycle!(info, "Restored memory {} from archive", memory.id);
        Some(memory)
    }

    /// List all archived memories.
    pub async fn list_archived(&self) -> Vec<MemoryEntry> {
        self.entries.lock().await.clone()
    }

    /// Get an archived memory by ID prefix without removing it.
    pub async fn get_archived(&self, id_prefix: &str) -> Option<MemoryEntry> {
        let entries = self.entries.lock().await;
        entries
            .iter()
            .find(|e| e.id.starts_with(id_prefix))
            .cloned()
    }

    /// Permanently delete an archived memory by ID prefix.
    ///
    /// Returns `true` if a memory was deleted.
    pub async fn delete_archived(&self, id_prefix: &str) -> bool {
        let _persist = self.persist.lock().await;
        let (deleted, entries_snapshot) = {
            let mut entries = self.entries.lock().await;
            let before = entries.len();
            entries.retain(|e| !e.id.starts_with(id_prefix));

            if entries.len() < before {
                (true, Some(entries.clone()))
            } else {
                (false, None)
            }
        };

        if let Some(snapshot) = entries_snapshot {
            let fp = self.file_path.lock().await.clone();
            if let Err(e) = Self::write_all_async(&fp, &snapshot).await {
                crate::log_lifecycle!(warn, "[memory-archive] WARNING: {e}");
            }
        }
        deleted
    }

    /// Clear all archived memories.
    ///
    /// Returns the number of memories cleared.
    pub async fn clear(&self) -> usize {
        let _persist = self.persist.lock().await;
        let count = {
            let mut entries = self.entries.lock().await;
            let count = entries.len();
            entries.clear();
            count
        };

        let fp = self.file_path.lock().await.clone();
        if let Err(e) = tokio::fs::write(&fp, b"").await {
            crate::log_lifecycle!(
                warn,
                "[memory-archive] WARNING: could not truncate archive {}: {}",
                fp.display(),
                e
            );
        } else {
            crate::engine::memory::store::ensure_private_perms_async(&fp).await;
        }

        count
    }

    /// Get the number of archived memories.
    pub async fn count(&self) -> usize {
        self.entries.lock().await.len()
    }

    /// Check if the archive has exceeded the size limit.
    pub async fn needs_cleanup(&self) -> bool {
        self.entries.lock().await.len() > self.max_entries()
    }

    /// Perform cleanup on the archive.
    ///
    /// Removes oldest entries if the archive exceeds the size limit.
    /// Returns the number of entries removed.
    pub async fn cleanup(&self) -> usize {
        let _persist = self.persist.lock().await;
        let (delete_count, entries_snapshot) = {
            let mut entries = self.entries.lock().await;

            let max = self.max_entries();
            if entries.len() <= max {
                return 0;
            }

            let delete_count = entries.len() - max;
            entries.drain(0..delete_count);
            (delete_count, entries.clone())
        };
        let fp = self.file_path.lock().await.clone();
        if let Err(e) = Self::write_all_async(&fp, &entries_snapshot).await {
            crate::log_lifecycle!(warn, "[memory-archive] WARNING: {e}");
        }

        crate::log_lifecycle!(
            info,
            "Archive cleanup: removed {} old entries",
            delete_count
        );
        delete_count
    }

    /// Search archived memories by content (case-insensitive substring match).
    pub async fn search(&self, query: &str) -> Vec<MemoryEntry> {
        let query_lower = query.to_lowercase();
        let entries = self.entries.lock().await;
        entries
            .iter()
            .filter(|e| e.content.to_lowercase().contains(&query_lower))
            .cloned()
            .collect()
    }
}

#[cfg(test)]
#[path = "archive_tests.rs"]
mod tests;
