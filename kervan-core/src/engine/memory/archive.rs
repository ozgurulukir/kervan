//! Memory archive management for low-importance memories (`memory_archive.jsonl`).
//! Supports archival, restoration, and size-bounded cleanup.

use std::io::{Error as IoError, ErrorKind, Result as IoResult};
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
    /// Why the last read failed. The in-memory entries are then a failed
    /// read's emptiness (or a partial read), so every rewrite refuses instead
    /// of publishing that loss over the operator's archive (#1189).
    degraded: std::sync::Mutex<Option<String>>,
    /// Maximum number of entries before cleanup.
    max_entries: std::sync::atomic::AtomicUsize,
    /// Test-only write-failure injection (#1245): `(writes to let succeed,
    /// writes left to fail)`. Lets a test fail exactly the compensating
    /// write of a two-file move — the double-failure shape a blocked path
    /// cannot reach, because the first write must succeed. Always present
    /// (one mutex) but only ever armed under `cfg(test)`.
    fail_writes: std::sync::Mutex<Option<(usize, usize)>>,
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
            degraded: std::sync::Mutex::new(Some(
                "no state root (KERVAN_HOME / HOME) to root memory_archive.jsonl under".into(),
            )),
            max_entries: std::sync::atomic::AtomicUsize::new(DEFAULT_MAX_ARCHIVE_SIZE),
            fail_writes: std::sync::Mutex::new(None),
        }
    }

    /// Bind an archive to `file_path`, reading whatever is already there.
    /// A read error or a malformed line degrades the archive: no partial
    /// snapshot is ever republished (#1189).
    fn bind(file_path: PathBuf, label: &str) -> Self {
        // Replay a pending two-file journal first (#1245): the archive file
        // may hold a half-moved state whose pre-images the journal carries.
        // A failed replay degrades the archive instead of publishing that
        // half-state as the operator's archive.
        let read_result = crate::engine::memory::journal::recover_pending_journal(
            &crate::engine::memory::journal::journal_path_for(&file_path),
        )
        .map_err(|e| IoError::new(ErrorKind::InvalidData, e))
        .and_then(|_| Self::read_file(&file_path));
        let (entries, degraded) = match read_result {
            Ok(entries) => (entries, None),
            Err(e) => {
                error!(
                    "Failed to read memory archive {}: {} — archive is degraded, rewrites refused",
                    file_path.display(),
                    e
                );
                (Vec::new(), Some(format!("read failed: {e}")))
            }
        };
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
            degraded: std::sync::Mutex::new(degraded),
            max_entries: std::sync::atomic::AtomicUsize::new(DEFAULT_MAX_ARCHIVE_SIZE),
            fail_writes: std::sync::Mutex::new(None),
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

    /// The archive file this instance writes. Used by the two-file journal
    /// to record both halves' paths before a move (#1245).
    pub(crate) async fn file_path(&self) -> PathBuf {
        self.file_path.lock().await.clone()
    }

    /// Arm write-failure injection: let `skip` writes succeed, then fail
    /// `count` writes. Test seam for deterministic double failures (#1245) —
    /// a blocked path cannot express "first write lands, compensating write
    /// fails", which is exactly the shape that used to lose entries.
    #[cfg(test)]
    pub(crate) fn fail_writes_for_tests(&self, skip: usize, count: usize) {
        *self.fail_writes.lock().unwrap_or_else(|e| e.into_inner()) = Some((skip, count));
    }

    /// Replace the whole archive with an exact snapshot, persisting first
    /// and only then publishing in memory. The rollback half of a two-file
    /// move (#1245): unlike delete-per-id undo, this also restores entries
    /// a retention eviction inside the failed operation already removed.
    pub(crate) async fn replace_all(&self, entries: &[MemoryEntry]) -> IoResult<()> {
        let _persist = self.persist.lock().await;
        self.write_all_async(entries).await?;
        *self.entries.lock().await = entries.to_vec();
        Ok(())
    }

    /// Force the in-memory entries without a disk write. Used when a
    /// two-file rollback's disk write failed: memory returns to the
    /// pre-operation state and the retained journal owns the disk's
    /// recovery on the next load (#1245).
    pub(crate) async fn force_entries(&self, entries: Vec<MemoryEntry>) {
        *self.entries.lock().await = entries;
    }

    /// Why the last read failed, if it did.
    pub fn degraded_reason(&self) -> Option<String> {
        self.degraded
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Read archived memories from file. NotFound is a clean empty file;
    /// every other error and every malformed line is preserved as an error
    /// so an empty/partial snapshot can never be republished (#1189).
    fn read_file(path: &Path) -> IoResult<Vec<MemoryEntry>> {
        let _ = crate::platform::perms::secure_file(path);
        let content = match std::fs::read_to_string(path) {
            Ok(c) => c,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(e),
        };
        let mut entries = Vec::new();
        for (line_no, line) in content.lines().enumerate() {
            if line.trim().is_empty() {
                continue;
            }
            let mut entry: MemoryEntry = serde_json::from_str(line).map_err(|e| {
                IoError::new(
                    ErrorKind::InvalidData,
                    format!(
                        "corrupted archived memory at line {} in {}: {e}",
                        line_no + 1,
                        path.display()
                    ),
                )
            })?;
            // Same on-load topic derivation as the active store (#1361);
            // validity fields themselves are preserved verbatim.
            if entry.topic_key.is_none() {
                entry.topic_key = crate::engine::memory::temporal::derive_topic_key(&entry.source);
            }
            entries.push(entry);
        }
        Ok(entries)
    }

    /// Refuse a whole-file rewrite when the archive is degraded or has no
    /// path: the in-memory snapshot is not the operator's archive (#1189).
    async fn write_all_async(&self, entries: &[MemoryEntry]) -> IoResult<()> {
        // Deterministic double-failure injection (#1245): fail exactly the
        // compensating write a two-file move depends on. Guard scoped to
        // this block, never held across the await below.
        {
            let mut injected = self.fail_writes.lock().unwrap_or_else(|e| e.into_inner());
            if let Some((skip, remaining)) = injected.as_mut() {
                if *skip > 0 {
                    *skip -= 1;
                } else if *remaining > 0 {
                    *remaining -= 1;
                    if *remaining == 0 {
                        *injected = None;
                    }
                    return Err(IoError::new(
                        ErrorKind::StorageFull,
                        "injected archive write failure (test seam, #1245)",
                    ));
                }
            }
        }
        let fp = self.file_path.lock().await.clone();
        if fp.as_os_str().is_empty() {
            return Err(IoError::new(
                ErrorKind::InvalidInput,
                "no state root to write memory_archive.jsonl under",
            ));
        }
        if let Some(reason) = self.degraded_reason() {
            return Err(IoError::new(
                ErrorKind::InvalidData,
                format!(
                    "memory archive is degraded ({reason}); refusing to rewrite {}",
                    fp.display()
                ),
            ));
        }
        Self::write_all_to_async(&fp, entries).await
    }

    /// Write all archived memories through a unique sibling temp and rename.
    /// A fixed temp name lets concurrent writers collide; a crash mid-write
    /// must never leave a truncated archive (#561, #1189).
    async fn write_all_to_async(path: &Path, entries: &[MemoryEntry]) -> IoResult<()> {
        let lines = entries
            .iter()
            .map(serde_json::to_string)
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| IoError::new(ErrorKind::InvalidData, e))?;
        let body = if lines.is_empty() {
            String::new()
        } else {
            lines.join("\n") + "\n"
        };
        let tmp = crate::engine::memory::store::temp_path_for(path);
        let result = async {
            use tokio::io::AsyncWriteExt;
            let mut file = tokio::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&tmp)
                .await?;
            file.write_all(body.as_bytes()).await?;
            file.sync_all().await?;
            drop(file);
            // Restrict the temp before rename so the final path is never
            // briefly visible with default (group/world-readable) perms.
            crate::engine::memory::store::ensure_private_perms_async(&tmp).await;
            tokio::fs::rename(&tmp, path).await?;
            #[cfg(unix)]
            if let Some(parent) = path.parent() {
                if let Ok(dir) = tokio::fs::File::open(parent).await {
                    let _ = dir.sync_all().await;
                }
            }
            Ok::<(), IoError>(())
        }
        .await;
        if result.is_err() {
            let _ = tokio::fs::remove_file(&tmp).await;
        }
        result?;
        crate::engine::memory::store::ensure_private_perms_async(path).await;
        Ok(())
    }

    /// Archive a single memory entry. Returns the archived entry only after
    /// the write succeeds; a failure rolls back the in-memory push (#1189).
    pub async fn archive_memory(&self, mut memory: MemoryEntry) -> IoResult<MemoryEntry> {
        let _persist = self.persist.lock().await;
        memory.archived = true;
        let mut snapshot = { self.entries.lock().await.clone() };
        snapshot.push(memory.clone());
        if let Err(e) = self.write_all_async(&snapshot).await {
            error!("ERROR: memory archive append failed: {e}");
            return Err(e);
        }
        *self.entries.lock().await = snapshot;
        Ok(memory)
    }

    /// Archive multiple memories at once.
    ///
    /// This is more efficient than calling `archive_memory` multiple times
    /// as it performs a single file write.
    pub async fn archive_memories(&self, memories: Vec<MemoryEntry>) -> IoResult<ArchiveResult> {
        self.try_archive_memories(memories).await
    }

    /// The fail-loud implementation shared with maintenance paths.
    pub async fn try_archive_memories(
        &self,
        memories: Vec<MemoryEntry>,
    ) -> IoResult<ArchiveResult> {
        if memories.is_empty() {
            return Ok(ArchiveResult::default());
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
        if let Err(e) = self.write_all_async(&entries_snapshot).await {
            *self.entries.lock().await = pre_write;
            error!("ERROR: memory archive write failed: {e}");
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
    /// to the active memory store. The removal is rolled back if the
    /// rewrite fails (#1189).
    pub async fn restore_memory(&self, id_prefix: &str) -> IoResult<Option<MemoryEntry>> {
        let _persist = self.persist.lock().await;
        let (mut memory, pre_write, entries_snapshot) = {
            let mut entries = self.entries.lock().await;
            let Some(pos) = entries.iter().position(|e| e.id.starts_with(id_prefix)) else {
                return Ok(None);
            };
            let pre_write = entries.clone();
            let memory = entries.remove(pos);
            (memory, pre_write, entries.clone())
        };

        // Mark as not archived
        memory.archived = false;

        if let Err(e) = self.write_all_async(&entries_snapshot).await {
            *self.entries.lock().await = pre_write;
            error!("ERROR: memory archive restore write failed: {e}");
            return Err(e);
        }

        crate::log_lifecycle!(info, "Restored memory {} from archive", memory.id);
        Ok(Some(memory))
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
    /// Returns `true` if a memory was deleted; a failed rewrite rolls the
    /// removal back and returns the error (#1189).
    pub async fn delete_archived(&self, id_prefix: &str) -> IoResult<bool> {
        let _persist = self.persist.lock().await;
        let (pre_write, entries_snapshot) = {
            let mut entries = self.entries.lock().await;
            let before = entries.len();
            let pre_write = entries.clone();
            entries.retain(|e| !e.id.starts_with(id_prefix));
            if entries.len() < before {
                (Some(pre_write), Some(entries.clone()))
            } else {
                (None, None)
            }
        };

        let Some(entries_snapshot) = entries_snapshot else {
            return Ok(false);
        };
        if let Err(e) = self.write_all_async(&entries_snapshot).await {
            *self.entries.lock().await = pre_write.expect("a deletion always has a pre-write");
            error!("ERROR: memory archive delete write failed: {e}");
            return Err(e);
        }
        Ok(true)
    }

    /// Clear all archived memories. Returns the number cleared on success.
    pub async fn clear(&self) -> IoResult<usize> {
        let _persist = self.persist.lock().await;
        let (count, pre_write) = {
            let entries = self.entries.lock().await;
            (entries.len(), entries.clone())
        };
        if let Err(e) = self.write_all_async(&[]).await {
            *self.entries.lock().await = pre_write;
            return Err(e);
        }
        *self.entries.lock().await = Vec::new();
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

    /// Perform cleanup on the archive, removing oldest entries if needed.
    /// A failed rewrite restores the exact pre-cleanup state (#1189).
    pub async fn cleanup(&self) -> IoResult<usize> {
        let _persist = self.persist.lock().await;
        let (delete_count, pre_write, entries_snapshot) = {
            let mut entries = self.entries.lock().await;
            let max = self.max_entries();
            if entries.len() <= max {
                return Ok(0);
            }
            let delete_count = entries.len() - max;
            let pre_write = entries.clone();
            entries.drain(0..delete_count);
            (delete_count, pre_write, entries.clone())
        };
        if let Err(e) = self.write_all_async(&entries_snapshot).await {
            *self.entries.lock().await = pre_write;
            error!("ERROR: memory archive cleanup write failed: {e}");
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
