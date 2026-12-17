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
    /// against each other so concurrent callers cannot clobber each other or
    /// race a rollback (#750, #1189).
    persist: Mutex<()>,
    /// Why the last read failed. A failed read yields an empty in-memory
    /// snapshot; publishing it over the real file would erase it, so every
    /// rewrite refuses while this is set (#667, #1189).
    degraded: std::sync::Mutex<Option<String>>,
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
        Self::new(
            Vec::new(),
            PathBuf::new(),
            Some("no state root to root memory_archive.jsonl under".into()),
        )
    }

    /// Bind an archive to `file_path`, reading whatever is already there.
    /// A read failure degrades the archive rather than yielding a blank one
    /// that a later mutation would republish (#1189).
    fn bind(file_path: PathBuf, label: &str) -> Self {
        let (entries, degraded) = match Self::read_file(&file_path) {
            Ok(entries) => (entries, None),
            Err(e) => {
                error!(
                    "Failed to read {label} archive {}: {e} — rewrites refused",
                    file_path.display()
                );
                (Vec::new(), Some(format!("archive read failed: {e}")))
            }
        };
        crate::log_lifecycle!(
            info,
            "Loaded {} archived {label} from {}",
            entries.len(),
            file_path.display()
        );
        Self::new(entries, file_path, degraded)
    }

    fn new(entries: Vec<MemoryEntry>, file_path: PathBuf, degraded: Option<String>) -> Self {
        Self {
            entries: Mutex::new(entries),
            file_path: Mutex::new(file_path),
            persist: Mutex::new(()),
            degraded: std::sync::Mutex::new(degraded),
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

    /// Read archived memories from file. `NotFound` is a new archive, but
    /// unreadable files and malformed lines are errors: silently dropping
    /// either would let the next rewrite publish the loss (#1189).
    fn read_file(path: &Path) -> std::io::Result<Vec<MemoryEntry>> {
        super::jsonl::read_lines(path)?
            .iter()
            .enumerate()
            .map(|(index, line)| {
                serde_json::from_str(line).map_err(|e| {
                    std::io::Error::new(
                        std::io::ErrorKind::InvalidData,
                        format!("malformed archive line {}: {e}", index + 1),
                    )
                })
            })
            .collect()
    }

    /// Refuse to publish an in-memory snapshot that came from a failed read.
    /// Called inside the `persist` critical section, as in `MemoryStore`.
    fn degraded_reason(&self) -> Option<String> {
        self.degraded
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Atomic whole-file rewrite; the temp name is unique per process, thread
    /// and instant, so concurrent rewrites cannot collide (#1189).
    async fn write_all(&self, entries: &[MemoryEntry]) -> std::io::Result<()> {
        if let Some(reason) = self.degraded_reason() {
            return Err(std::io::Error::other(format!(
                "memory archive is degraded ({reason}); refusing to rewrite its file"
            )));
        }
        let fp = self.file_path.lock().await.clone();
        let lines = entries
            .iter()
            .map(serde_json::to_string)
            .collect::<Result<Vec<_>, _>>()
            .map_err(std::io::Error::other)?;
        let body = if lines.is_empty() {
            String::new()
        } else {
            lines.join("\n") + "\n"
        };
        super::jsonl::write_all_atomic(&fp, body.as_bytes()).await
    }

    /// Archive a single memory entry. The in-memory push happens only after a
    /// successful atomic write, and is rolled back if the write fails (#1189).
    pub async fn archive_memory(&self, mut memory: MemoryEntry) -> std::io::Result<MemoryEntry> {
        let _persist = self.persist.lock().await;
        if let Some(reason) = self.degraded_reason() {
            return Err(std::io::Error::other(format!(
                "memory archive is degraded ({reason}); refusing to archive"
            )));
        }
        memory.archived = true;
        let (pre_write, snapshot) = {
            let mut entries = self.entries.lock().await;
            let pre_write = entries.clone();
            entries.push(memory.clone());
            (pre_write, entries.clone())
        };
        if let Err(e) = self.write_all(&snapshot).await {
            *self.entries.lock().await = pre_write;
            return Err(e);
        }
        Ok(memory)
    }

    /// Archive multiple memories at once with one atomic rewrite.
    pub async fn try_archive_memories(
        &self,
        memories: Vec<MemoryEntry>,
    ) -> std::io::Result<ArchiveResult> {
        if memories.is_empty() {
            return Ok(ArchiveResult::default());
        }

        let _persist = self.persist.lock().await;
        if let Some(reason) = self.degraded_reason() {
            return Err(std::io::Error::other(format!(
                "memory archive is degraded ({reason}); refusing to archive"
            )));
        }
        let mut archived_ids = Vec::with_capacity(memories.len());
        let (pre_write, entries_snapshot, deleted_count) = {
            let mut entries = self.entries.lock().await;
            let pre_write = entries.clone();
            for mut memory in memories {
                memory.archived = true;
                archived_ids.push(memory.id.clone());
                entries.push(memory);
            }
            let max = self.max_entries();
            let deleted_count = if entries.len() > max {
                let delete_count = entries.len() - max;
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
        if let Err(e) = self.write_all(&entries_snapshot).await {
            *self.entries.lock().await = pre_write;
            return Err(e);
        }
        Ok(ArchiveResult {
            archived_ids,
            deleted_count,
        })
    }

    /// Restore a memory from the archive by ID prefix. The removal is rolled
    /// back if the rewrite fails, so a failed restore never loses the archive
    /// copy (#1189). `Ok(None)` means the prefix genuinely matched nothing.
    pub async fn restore_memory(&self, id_prefix: &str) -> std::io::Result<Option<MemoryEntry>> {
        let _persist = self.persist.lock().await;
        if let Some(reason) = self.degraded_reason() {
            return Err(std::io::Error::other(format!(
                "memory archive is degraded ({reason}); cannot distinguish absent entries"
            )));
        }
        let (pre_write, mut memory, snapshot) = {
            let mut entries = self.entries.lock().await;
            let Some(pos) = entries.iter().position(|e| e.id.starts_with(id_prefix)) else {
                return Ok(None);
            };
            let pre_write = entries.clone();
            let memory = entries.remove(pos);
            (pre_write, memory, entries.clone())
        };
        memory.archived = false;
        if let Err(e) = self.write_all(&snapshot).await {
            *self.entries.lock().await = pre_write;
            return Err(e);
        }
        crate::log_lifecycle!(info, "Restored memory {} from archive", memory.id);
        Ok(Some(memory))
    }

    /// Permanently replace the in-memory archive with a known-good snapshot
    /// and persist it. Used to roll back a cross-file maintenance failure
    /// (#1189): the archive half must not keep an entry still active on disk.
    pub async fn try_replace_entries(&self, entries: Vec<MemoryEntry>) -> std::io::Result<()> {
        let _persist = self.persist.lock().await;
        self.write_all(&entries).await?;
        *self.entries.lock().await = entries;
        Ok(())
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
    /// Returns `Ok(true)` only after the rewrite succeeds (#1189).
    pub async fn delete_archived(&self, id_prefix: &str) -> std::io::Result<bool> {
        let _persist = self.persist.lock().await;
        if let Some(reason) = self.degraded_reason() {
            return Err(std::io::Error::other(format!(
                "memory archive is degraded ({reason}); cannot distinguish absent entries"
            )));
        }
        let (pre_write, snapshot) = {
            let mut entries = self.entries.lock().await;
            let before = entries.len();
            let pre_write = entries.clone();
            entries.retain(|e| !e.id.starts_with(id_prefix));
            if entries.len() == before {
                return Ok(false);
            }
            (pre_write, entries.clone())
        };
        if let Err(e) = self.write_all(&snapshot).await {
            *self.entries.lock().await = pre_write;
            return Err(e);
        }
        Ok(true)
    }

    /// Clear all archived memories, returning the number cleared on success.
    pub async fn clear(&self) -> std::io::Result<usize> {
        let _persist = self.persist.lock().await;
        let (pre_write, count) = {
            let mut entries = self.entries.lock().await;
            let pre_write = entries.clone();
            let count = entries.len();
            entries.clear();
            (pre_write, count)
        };
        if let Err(e) = self.write_all(&[]).await {
            *self.entries.lock().await = pre_write;
            return Err(e);
        }
        Ok(count)
    }

    /// Get the number of archived memories.
    pub async fn count(&self) -> usize {
        self.entries.lock().await.len()
    }

    /// Check if the archive has exceeded the size limit.
    pub async fn needs_cleanup(&self) -> bool {
        self.entries.lock().await.len() > self.max_entries()
    }

    /// Remove oldest entries if over the size limit, persisting before the
    /// in-memory removal is kept (#1189).
    pub async fn cleanup(&self) -> std::io::Result<usize> {
        let _persist = self.persist.lock().await;
        let (pre_write, delete_count, snapshot) = {
            let mut entries = self.entries.lock().await;
            let max = self.max_entries();
            if entries.len() <= max {
                return Ok(0);
            }
            let pre_write = entries.clone();
            let delete_count = entries.len() - max;
            entries.drain(0..delete_count);
            (pre_write, delete_count, entries.clone())
        };
        if let Err(e) = self.write_all(&snapshot).await {
            *self.entries.lock().await = pre_write;
            return Err(e);
        }
        crate::log_lifecycle!(
            info,
            "Archive cleanup: removed {} old entries",
            delete_count
        );
        Ok(delete_count)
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

#[cfg(test)]
#[path = "archive_write_tests.rs"]
mod write_tests;
