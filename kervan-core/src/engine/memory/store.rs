//! Memory store implementation.
//!
//! Persistent memory store backed by a JSONL file.
//! Supports both global (~/.kervan/) and project-level (<cwd>/.kervan/) memory.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use tokio::sync::Mutex;
use tokio::task::JoinHandle;

use crate::engine::memory::apply_decay;
use crate::engine::memory::archive::{ArchiveResult, MemoryArchive};
use crate::engine::memory::decay::{boost_on_recall, days_since_anchor, decay_score, DecayConfig};
use crate::engine::security::validate_memory_content;

const MEMORY_FILE: &str = "memory.jsonl";
static TEMP_FILE_COUNTER: AtomicU64 = AtomicU64::new(1);

/// Unique sibling temp path for a whole-file rewrite. Several processes own a
/// store over the same file, so the name carries the pid and a counter — a
/// fixed name lets one writer truncate and publish another's partial body.
fn temp_path_for(path: &std::path::Path) -> std::path::PathBuf {
    let suffix = TEMP_FILE_COUNTER.fetch_add(1, Ordering::Relaxed);
    // A crash can leave a temp behind and the OS can reuse the pid for a later
    // writer. Include the wall clock so the first write after a restart cannot
    // collide with that orphan and fail on `create_new`.
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    path.with_extension(format!(
        "jsonl.tmp.{}.{}.{}",
        std::process::id(),
        nanos,
        suffix
    ))
}

/// Quiet window for recall persistence. The first recall in a burst writes
/// immediately; subsequent recalls coalesce into ONE trailing write so the
/// final boost is never dropped (#545).
const RECALL_PERSIST_DEBOUNCE: std::time::Duration = std::time::Duration::from_millis(500);

/// Errors that can occur during memory store operations.
#[derive(Debug)]
pub enum MemoryError {
    /// IO error (file read/write failure, permission denied, etc.)
    Io(std::io::Error),
    /// Serialization or deserialization error
    Serde(serde_json::Error),
    /// A corrupted entry was encountered during read.
    /// The entry is skipped but the error is surfaced for logging.
    Corrupted { line: usize, reason: String },
    /// Content rejected by the memory security scan (credential patterns,
    /// invisible unicode, prompt-injection phrasing).
    Rejected(String),
    /// Invalid or ambiguous memory ID prefix
    InvalidId(String),
}

impl std::fmt::Display for MemoryError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(e) => write!(f, "IO error: {}", e),
            Self::Serde(e) => write!(f, "Serialization error: {}", e),
            Self::Corrupted { line, reason } => {
                write!(f, "Corrupted entry at line {}: {}", line, reason)
            }
            Self::Rejected(reason) => write!(f, "{}", reason),
            Self::InvalidId(reason) => write!(f, "Invalid ID: {}", reason),
        }
    }
}

impl std::error::Error for MemoryError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(e) => Some(e),
            Self::Serde(e) => Some(e),
            Self::Corrupted { .. } | Self::Rejected(_) | Self::InvalidId(_) => None,
        }
    }
}

impl From<std::io::Error> for MemoryError {
    fn from(e: std::io::Error) -> Self {
        Self::Io(e)
    }
}

impl From<serde_json::Error> for MemoryError {
    fn from(e: serde_json::Error) -> Self {
        Self::Serde(e)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum MemoryCategory {
    #[serde(rename = "fact")]
    Fact,
    #[serde(rename = "preference")]
    Preference,
    #[serde(rename = "decision")]
    Decision,
}

impl std::fmt::Display for MemoryCategory {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Fact => write!(f, "fact"),
            Self::Preference => write!(f, "preference"),
            Self::Decision => write!(f, "decision"),
        }
    }
}

/// Default importance for new memories
const DEFAULT_IMPORTANCE: f64 = 0.5;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MemoryEntry {
    pub id: String,
    pub content: String,
    pub category: MemoryCategory,
    pub created_at: String,
    pub source: String,
    /// Importance score (0.0-1.0), used for memory decay.
    /// Higher values indicate more important memories that should be retained longer.
    /// Default: 0.5
    #[serde(default = "default_importance")]
    pub importance: f64,
    /// Number of times this memory has been recalled.
    /// Increases each time the memory is accessed/referenced.
    #[serde(default)]
    pub recall_count: u32,
    /// ISO8601 timestamp of the last time this memory was recalled.
    /// Updated when the memory is referenced in a response.
    #[serde(default)]
    pub last_recalled_at: Option<String>,
    /// Whether this memory has been archived.
    /// Archived memories are moved to a separate storage file.
    #[serde(default)]
    pub archived: bool,
}

fn default_importance() -> f64 {
    DEFAULT_IMPORTANCE
}

/// Outcome of a store add: the stored entry plus whether this call created
/// it. An exact-content duplicate returns the existing entry unmodified
/// (`created: false`) instead of accumulating an identical line.
#[derive(Debug, Clone)]
pub struct AddOutcome {
    pub entry: MemoryEntry,
    pub created: bool,
}

/// Persistent memory store backed by a JSONL file.
/// Supports both global (~/.kervan/) and project-level (<cwd>/.kervan/) memory.
pub struct MemoryStore {
    /// `Arc` so the trailing recall-write task can read the latest snapshot at
    /// fire time without borrowing `self` across `tokio::spawn` (#545).
    entries: Arc<Mutex<Vec<MemoryEntry>>>,
    file_path: Arc<Mutex<PathBuf>>,
    /// Serializes file mutations (appends and whole-file rewrites) against
    /// each other. Without it, a rewrite's entries snapshot could clobber a
    /// concurrently appended entry on disk (in-memory state would heal it
    /// only at the next rewrite — or lose it at process exit).
    persist: Arc<Mutex<()>>,
    /// Active memory decay and budget configuration.
    decay_config: std::sync::RwLock<DecayConfig>,
    /// Timestamp of last record_recall file write for debouncing (#517).
    last_recall_write: Arc<Mutex<Option<std::time::Instant>>>,
    /// Bumped on `switch_project` to invalidate trailing writes scheduled for
    /// the previous project (#545).
    recall_generation: Arc<AtomicU64>,
    /// The single coalesced trailing recall write currently scheduled, if any.
    pending_recall_write: Mutex<Option<JoinHandle<()>>>,
}

impl MemoryStore {
    /// Path of the global long-term memory file (`$HOME/.kervan/memory.jsonl`).
    pub fn default_memory_path() -> PathBuf {
        let home = std::env::var("HOME").unwrap_or_else(|_| "/tmp".to_string());
        PathBuf::from(home).join(".kervan").join(MEMORY_FILE)
    }

    /// Path of a project's memory file (`<cwd>/.kervan/memory.jsonl`).
    pub fn project_memory_path(cwd: &std::path::Path) -> PathBuf {
        cwd.join(".kervan").join(MEMORY_FILE)
    }

    /// Load global memories from ~/.kervan/memory.jsonl.
    pub fn load() -> Self {
        Self::load_with_path(Self::default_memory_path())
    }

    /// Load memories from an explicit file path (test seam) — tests must
    /// never touch the user's real `~/.kervan/memory.jsonl`.
    pub fn load_with_path(file_path: PathBuf) -> Self {
        let entries = Self::read_file(&file_path);
        eprintln!(
            "Loaded {} long-term memories from {}",
            entries.len(),
            file_path.display()
        );
        Self {
            entries: Arc::new(Mutex::new(entries)),
            file_path: Arc::new(Mutex::new(file_path)),
            persist: Arc::new(Mutex::new(())),
            decay_config: std::sync::RwLock::new(DecayConfig::default()),
            last_recall_write: Arc::new(Mutex::new(None)),
            recall_generation: Arc::new(AtomicU64::new(0)),
            pending_recall_write: Mutex::new(None),
        }
    }

    /// Returns the active decay configuration without disk I/O.
    pub fn decay_config(&self) -> DecayConfig {
        self.decay_config.read().unwrap().clone()
    }

    /// Sets the active decay configuration without disk I/O.
    pub fn set_decay_config(&self, config: DecayConfig) {
        *self.decay_config.write().unwrap() = config;
    }

    /// The memory file this store currently reads and writes. Inspection seam
    /// used by the per-session isolation test to assert a switch in one
    /// session never retargets another session's store.
    pub async fn file_path(&self) -> PathBuf {
        self.file_path.lock().await.clone()
    }

    /// Load project-level memories from <cwd>/.kervan/memory.jsonl.
    /// Falls back to global if project dir doesn't have .kervan/.
    pub fn load_for_project(cwd: &std::path::Path) -> Self {
        let file_path = if cwd.join(".kervan").exists() {
            Self::project_memory_path(cwd)
        } else {
            Self::default_memory_path()
        };
        let entries = Self::read_file(&file_path);
        eprintln!(
            "Loaded {} project memories from {}",
            entries.len(),
            file_path.display()
        );
        Self {
            entries: Arc::new(Mutex::new(entries)),
            file_path: Arc::new(Mutex::new(file_path)),
            persist: Arc::new(Mutex::new(())),
            decay_config: std::sync::RwLock::new(DecayConfig::default()),
            last_recall_write: Arc::new(Mutex::new(None)),
            recall_generation: Arc::new(AtomicU64::new(0)),
            pending_recall_write: Mutex::new(None),
        }
    }

    /// Switch to a different project's memory store.
    pub async fn switch_project(&self, cwd: &std::path::Path) {
        let _persist = self.persist.lock().await;
        // Invalidate and cancel any trailing recall write scheduled for the
        // previous project, and clear the debounce timestamp so a recall on
        // the new project inside the quiet window is not skipped (#545).
        self.recall_generation.fetch_add(1, Ordering::SeqCst);
        *self.last_recall_write.lock().await = None;
        if let Some(handle) = self.pending_recall_write.lock().await.take() {
            handle.abort();
        }
        let new_path = if cwd.join(".kervan").exists() {
            cwd.join(".kervan").join(MEMORY_FILE)
        } else {
            let home = std::env::var("HOME").unwrap_or_else(|_| "/tmp".to_string());
            PathBuf::from(&home).join(".kervan").join(MEMORY_FILE)
        };
        let new_entries = Self::read_file_async(&new_path).await;
        eprintln!(
            "Switched memory to {} ({} entries)",
            new_path.display(),
            new_entries.len()
        );
        *self.entries.lock().await = new_entries;
        *self.file_path.lock().await = new_path;
    }

    fn parse_entries(content: &str, path: &std::path::Path) -> Vec<MemoryEntry> {
        let mut entries = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for (line_no, line) in content.lines().enumerate() {
            if line.trim().is_empty() {
                continue;
            }
            match serde_json::from_str::<MemoryEntry>(line) {
                Ok(e) => {
                    // Order-preserving dedup: an exact-content duplicate (e.g.
                    // from the pre-store MemoryTool that appended blindly)
                    // renders twice in every prompt; keep the first occurrence.
                    if !seen.insert(e.content.clone()) {
                        eprintln!(
                            "WARNING: duplicate memory entry at line {} in {} skipped",
                            line_no,
                            path.display()
                        );
                        continue;
                    }
                    entries.push(e);
                }
                Err(e) => {
                    // Log corrupted line but don't abort reading (degraded mode: skip + warn)
                    eprintln!(
                        "WARNING: corrupted memory entry at line {} in {}: {}",
                        line_no,
                        path.display(),
                        e
                    );
                }
            }
        }
        entries
    }

    fn read_file(path: &std::path::Path) -> Vec<MemoryEntry> {
        let content = match std::fs::read_to_string(path) {
            Ok(c) => c,
            Err(_) => return Vec::new(), // File doesn't exist yet → empty Vec (not an error)
        };
        Self::parse_entries(&content, path)
    }

    async fn read_file_async(path: &std::path::Path) -> Vec<MemoryEntry> {
        let content = match tokio::fs::read_to_string(path).await {
            Ok(c) => c,
            Err(_) => return Vec::new(),
        };
        Self::parse_entries(&content, path)
    }

    async fn write_all_async(
        path: &std::path::Path,
        entries: &[MemoryEntry],
    ) -> Result<(), MemoryError> {
        use tokio::io::AsyncWriteExt;
        let lines: Vec<String> = entries
            .iter()
            .map(serde_json::to_string)
            .collect::<Result<Vec<_>, _>>()?;
        let body = if lines.is_empty() {
            String::new()
        } else {
            lines.join("\n") + "\n"
        };
        // Write to a unique sibling temp and rename: a crash mid-write must
        // never leave a truncated active file, and a fixed temp name would let
        // one process publish another's partial body (#561).
        let tmp = temp_path_for(path);
        let result = async {
            let mut file = tokio::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&tmp)
                .await?;
            file.write_all(body.as_bytes()).await?;
            file.sync_all().await?;
            drop(file);
            tokio::fs::rename(&tmp, path).await?;
            // Fsync the parent so the rename itself survives a crash. Windows
            // has no portable directory fsync; the rename stays atomic there.
            #[cfg(unix)]
            if let Some(parent) = path.parent() {
                if let Ok(dir) = tokio::fs::File::open(parent).await {
                    let _ = dir.sync_all().await;
                }
            }
            Ok::<(), std::io::Error>(())
        }
        .await;
        if result.is_err() {
            let _ = tokio::fs::remove_file(&tmp).await;
        }
        result?;
        ensure_private_perms_async(path).await;
        Ok(())
    }

    /// Add a new memory entry.
    ///
    /// Returns the created entry on success, or `MemoryError` on write failure.
    /// The entry is always added to in-memory state; the error reflects a
    /// filesystem persistence failure.
    pub async fn add(
        &self,
        content: String,
        category: MemoryCategory,
        source: String,
    ) -> Result<AddOutcome, MemoryError> {
        self.add_with_importance(content, category, source, DEFAULT_IMPORTANCE)
            .await
    }

    /// Add a new memory entry with an explicit importance score.
    ///
    /// The write path enforces the store's invariants regardless of caller
    /// (model tool or user IPC): content must pass the memory security scan,
    /// and an exact-content duplicate is idempotent — the existing entry is
    /// returned with `created: false` instead of being re-appended.
    ///
    /// `importance` is clamped to `0.0..=1.0`; values above the default make a
    /// memory decay slower and rank higher in the budgeted prompt fragment.
    pub async fn add_with_importance(
        &self,
        content: String,
        category: MemoryCategory,
        source: String,
        importance: f64,
    ) -> Result<AddOutcome, MemoryError> {
        validate_memory_content(&content).map_err(MemoryError::Rejected)?;

        let entry = MemoryEntry {
            id: uuid::Uuid::new_v4().to_string()[..8].to_string(),
            content,
            category,
            created_at: chrono::Utc::now().to_rfc3339(),
            source,
            importance: importance.clamp(0.0, 1.0),
            recall_count: 0,
            last_recalled_at: None,
            archived: false,
        };

        // Lock order: persist → entries (same as every whole-file rewrite).
        let _persist = self.persist.lock().await;

        {
            let entries = self.entries.lock().await;
            if let Some(existing) = entries
                .iter()
                .filter(|e| !e.archived)
                .find(|e| e.content == entry.content)
            {
                return Ok(AddOutcome {
                    entry: existing.clone(),
                    created: false,
                });
            }
        }

        // Serialize before acquiring any locks
        let serialized_line = serde_json::to_string(&entry)?;

        // Phase 1: acquire entries lock, push, release
        {
            let mut entries = self.entries.lock().await;
            entries.push(entry.clone());
        }

        // Phase 2: acquire file_path lock, clone path, release (deadlock prevention:
        //          never hold entries lock while acquiring file_path lock)
        let fp = {
            let fp_guard = self.file_path.lock().await;
            fp_guard.clone()
        };

        // Phase 3: asynchronous append using tokio::fs
        let write_res = async {
            use tokio::io::AsyncWriteExt;
            let mut f = tokio::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&fp)
                .await?;
            f.write_all(format!("{}\n", serialized_line).as_bytes())
                .await?;
            f.flush().await?;
            ensure_private_perms_async(&fp).await;
            Ok::<(), MemoryError>(())
        }
        .await;

        match write_res {
            Ok(()) => Ok(AddOutcome {
                entry,
                created: true,
            }),
            Err(e) => {
                eprintln!("ERROR: memory write failed for entry {}: {}", entry.id, e);
                Err(e)
            }
        }
    }

    /// Upsert an architectural decision extracted from a deliverable artifact.
    ///
    /// Locates an existing active entry with matching `source` and `category == MemoryCategory::Decision`.
    /// - If found and content is unchanged: no-op, returns existing entry with `created: false`.
    /// - If found and content changed: updates content, refreshes timestamp and bump recall, rewrites file atomically.
    /// - If not found: creates new entry with high importance (`importance`), appends to in-memory state and disk.
    pub async fn upsert_deliverable_decision(
        &self,
        source: &str,
        content: String,
        importance: f64,
    ) -> Result<AddOutcome, MemoryError> {
        validate_memory_content(&content).map_err(MemoryError::Rejected)?;

        let _persist = self.persist.lock().await;

        let mut entries = self.entries.lock().await;
        if let Some(existing) = entries
            .iter_mut()
            .filter(|e| !e.archived)
            .find(|e| e.source == source && e.category == MemoryCategory::Decision)
        {
            if existing.content == content {
                return Ok(AddOutcome {
                    entry: existing.clone(),
                    created: false,
                });
            }

            existing.content = content;
            existing.importance = importance.clamp(0.0, 1.0);
            existing.last_recalled_at = Some(chrono::Utc::now().to_rfc3339());
            existing.recall_count = existing.recall_count.saturating_add(1);

            let updated_entry = existing.clone();
            let snapshot = entries.clone();
            drop(entries);

            let fp = self.file_path.lock().await.clone();
            if let Err(e) = Self::write_all_async(&fp, &snapshot).await {
                eprintln!("ERROR: memory decision upsert rewrite failed: {}", e);
                return Err(e);
            }

            return Ok(AddOutcome {
                entry: updated_entry,
                created: false,
            });
        }

        let entry = MemoryEntry {
            id: uuid::Uuid::new_v4().to_string()[..8].to_string(),
            content,
            category: MemoryCategory::Decision,
            created_at: chrono::Utc::now().to_rfc3339(),
            source: source.to_string(),
            importance: importance.clamp(0.0, 1.0),
            recall_count: 0,
            last_recalled_at: None,
            archived: false,
        };

        let serialized_line = serde_json::to_string(&entry)?;
        entries.push(entry.clone());
        drop(entries);

        let fp = self.file_path.lock().await.clone();
        let write_res = async {
            use tokio::io::AsyncWriteExt;
            let mut f = tokio::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&fp)
                .await?;
            f.write_all(format!("{}\n", serialized_line).as_bytes())
                .await?;
            f.flush().await?;
            ensure_private_perms_async(&fp).await;
            Ok::<(), MemoryError>(())
        }
        .await;

        match write_res {
            Ok(()) => Ok(AddOutcome {
                entry,
                created: true,
            }),
            Err(e) => {
                eprintln!(
                    "ERROR: memory decision append failed for entry {}: {}",
                    entry.id, e
                );
                Err(e)
            }
        }
    }

    /// Upsert an episodic incident case into long-term memory.
    ///
    /// Persists under `category == MemoryCategory::Fact` with `source: format!("incident:{}", incident.dedup_key())`
    /// and high initial importance (`0.85`).
    /// - If an active entry with matching source exists:
    ///   - If content is unchanged: returns existing entry with `created: false`.
    ///   - If content changed: updates content and importance, rewrites file atomically.
    /// - If not found: appends new memory entry and returns `created: true`.
    pub async fn upsert_incident(
        &self,
        incident: &super::incidents::EpisodicIncident,
    ) -> Result<AddOutcome, MemoryError> {
        let content = incident.render_markdown();
        validate_memory_content(&content).map_err(MemoryError::Rejected)?;

        let source = format!("incident:{}", incident.dedup_key());
        let _persist = self.persist.lock().await;

        let mut entries = self.entries.lock().await;
        if let Some(existing) = entries
            .iter_mut()
            .filter(|e| !e.archived)
            .find(|e| e.source == source && e.category == MemoryCategory::Fact)
        {
            if existing.content == content {
                return Ok(AddOutcome {
                    entry: existing.clone(),
                    created: false,
                });
            }

            existing.content = content;
            existing.importance = 0.85;
            existing.last_recalled_at = Some(chrono::Utc::now().to_rfc3339());
            existing.recall_count = existing.recall_count.saturating_add(1);

            let updated_entry = existing.clone();
            let snapshot = entries.clone();
            drop(entries);

            let fp = self.file_path.lock().await.clone();
            if let Err(e) = Self::write_all_async(&fp, &snapshot).await {
                eprintln!("ERROR: memory incident upsert rewrite failed: {}", e);
                return Err(e);
            }

            return Ok(AddOutcome {
                entry: updated_entry,
                created: false,
            });
        }

        let entry = MemoryEntry {
            id: uuid::Uuid::new_v4().to_string()[..8].to_string(),
            content,
            category: MemoryCategory::Fact,
            created_at: chrono::Utc::now().to_rfc3339(),
            source,
            importance: 0.85,
            recall_count: 0,
            last_recalled_at: None,
            archived: false,
        };

        let serialized_line = serde_json::to_string(&entry)?;
        entries.push(entry.clone());
        drop(entries);

        let fp = self.file_path.lock().await.clone();
        let write_res = async {
            use tokio::io::AsyncWriteExt;
            let mut f = tokio::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&fp)
                .await?;
            f.write_all(format!("{}\n", serialized_line).as_bytes())
                .await?;
            f.flush().await?;
            ensure_private_perms_async(&fp).await;
            Ok::<(), MemoryError>(())
        }
        .await;

        match write_res {
            Ok(()) => Ok(AddOutcome {
                entry,
                created: true,
            }),
            Err(e) => {
                eprintln!(
                    "ERROR: memory incident append failed for entry {}: {}",
                    entry.id, e
                );
                Err(e)
            }
        }
    }

    /// List all memories.
    pub async fn list(&self) -> Vec<MemoryEntry> {
        self.entries.lock().await.clone()
    }

    /// Search memory entries with importance-weighted scoring and optional category or incident filtering.
    pub async fn search_scored(
        &self,
        query: &str,
        category: Option<MemoryCategory>,
        incident_only: bool,
        limit: usize,
    ) -> Vec<(f64, MemoryEntry)> {
        let entries = self.list().await;
        super::search::score_entries(&entries, query, category, incident_only, limit)
    }

    /// Delete a memory by ID prefix.
    ///
    /// Returns `Ok(true)` if a memory was deleted, `Ok(false)` if no match found.
    /// Returns `Err(MemoryError)` if the file rewrite fails or prefix is invalid/ambiguous.
    pub async fn delete(&self, id_prefix: &str) -> Result<bool, MemoryError> {
        let id_prefix = id_prefix.trim();
        if id_prefix.len() < 8 {
            return Err(MemoryError::InvalidId(
                "Memory ID prefix must be at least 8 characters".to_string(),
            ));
        }
        // Lock order: persist → entries, so a delete's whole-file rewrite can
        // never interleave with an add's append (which would drop it).
        let _persist = self.persist.lock().await;
        let mut entries = self.entries.lock().await;
        let matching_indices: Vec<usize> = entries
            .iter()
            .enumerate()
            .filter(|(_, e)| e.id.starts_with(id_prefix))
            .map(|(i, _)| i)
            .collect();
        if matching_indices.is_empty() {
            return Ok(false);
        }
        if matching_indices.len() > 1 {
            return Err(MemoryError::InvalidId(format!(
                "Ambiguous memory ID '{}' matches {} entries",
                id_prefix,
                matching_indices.len()
            )));
        }
        entries.remove(matching_indices[0]);
        let entries_snapshot = entries.clone();
        drop(entries);
        let fp = self.file_path.lock().await.clone();
        // Asynchronous whole-file atomic rewrite — entries lock already released
        if let Err(e) = Self::write_all_async(&fp, &entries_snapshot).await {
            eprintln!("ERROR: memory delete write failed: {}", e);
            return Err(e);
        }
        Ok(true)
    }

    /// Clear all memories.
    ///
    /// Returns the number of cleared memories on success.
    /// Returns `Err(MemoryError)` if the file truncation fails.
    pub async fn clear(&self) -> Result<usize, MemoryError> {
        let _persist = self.persist.lock().await;
        let count = {
            let mut entries = self.entries.lock().await;
            let count = entries.len();
            entries.clear();
            count
        };
        // Drop entries lock, then do file I/O
        let fp = self.file_path.lock().await.clone();
        tokio::fs::write(&fp, b"").await?;
        ensure_private_perms_async(&fp).await;
        Ok(count)
    }

    /// Build the long-term memory system prompt fragment.
    ///
    /// Entries are ranked by decayed importance and rendered within a
    /// character budget (`DecayConfig::prompt_char_budget`) so the always-on
    /// prompt cost stays bounded as the store grows. Entries that don't fit
    /// stay reachable through the MemorySearch tool, which is pointed to in a
    /// trailing note. Returns None if no memories exist (or nothing fits).
    pub async fn build_prompt_fragment(&self) -> Option<String> {
        let config = self.decay_config();
        self.build_prompt_fragment_with(&config).await
    }

    /// Config-injectable variant of [`build_prompt_fragment`] (test seam).
    pub async fn build_prompt_fragment_with(&self, config: &DecayConfig) -> Option<String> {
        let entries = self.entries.lock().await;
        let candidates: Vec<&MemoryEntry> = entries
            .iter()
            .filter(|e| !e.archived && !e.content.trim().is_empty())
            .collect();
        if candidates.is_empty() {
            return None;
        }

        // Rank by decayed importance (highest first; stable on ties so file
        // order breaks them deterministically).
        let mut ranked: Vec<(&MemoryEntry, f64)> = candidates
            .iter()
            .map(|e| (*e, decayed_score(e, config)))
            .collect();
        ranked.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));

        // Greedy budget fill on the ranked order.
        let mut selected: Vec<&MemoryEntry> = Vec::new();
        let mut used = 0usize;
        for (entry, _) in &ranked {
            // Char (not byte) accounting so the budget means the same thing
            // for CJK content, which costs ~3 bytes per char.
            let line_len = entry.content.chars().count() + 2; // "- " prefix
            if used + line_len > config.prompt_char_budget {
                continue;
            }
            used += line_len;
            selected.push(entry);
        }
        if selected.is_empty() {
            return None;
        }
        let omitted = ranked.len() - selected.len();

        let mut parts = Vec::new();
        parts.push(format!(
            "# Long-term Memory [{}/{} memories · {}/{} chars]\n\n\
             The following are facts, preferences, and decisions remembered from previous conversations. \
             Use them to provide personalized responses.\n",
            selected.len(),
            ranked.len(),
            used,
            config.prompt_char_budget
        ));

        // Render selected entries grouped by category, in canonical order.
        for (category, title) in [
            (MemoryCategory::Fact, "## Facts"),
            (MemoryCategory::Preference, "## Preferences"),
            (MemoryCategory::Decision, "## Decisions"),
        ] {
            let group: Vec<&&MemoryEntry> =
                selected.iter().filter(|e| e.category == category).collect();
            if group.is_empty() {
                continue;
            }
            parts.push(title.to_string());
            for e in group {
                parts.push(format!("- {}", e.content));
            }
        }

        if omitted > 0 {
            parts.push(format!(
                "\n[{} lower-priority memories not shown — recall them with the MemorySearch tool.]",
                omitted
            ));
        }

        Some(parts.join("\n"))
    }

    /// Record a recall event for the given entry IDs.
    ///
    /// Applies the decay module's recall boost (importance bump, recall
    /// counter, last-recalled timestamp) and persists the updated entries.
    /// This is what keeps frequently-searched memories off the decay
    /// death-clock; without it the time-only decay archives everything
    /// purely by age.
    pub async fn record_recall(&self, ids: &[String], config: &DecayConfig) {
        // Persist lock held across mutation, snapshot AND write so the rewrite can
        // never clobber a concurrently appended entry or race with switch_project (#517).
        let _persist = self.persist.lock().await;
        let snapshot = {
            let mut entries = self.entries.lock().await;
            let mut changed = 0usize;
            for entry in entries.iter_mut() {
                if ids.iter().any(|id| entry.id.starts_with(id.as_str())) {
                    boost_on_recall(entry, config);
                    changed += 1;
                }
            }
            if changed == 0 {
                return;
            }
            entries.clone()
        };

        // Leading-edge write plus ONE coalesced trailing write (#545). A burst
        // of recalls must not drop the final boost: the first recall writes
        // immediately, and every later recall in the quiet window reschedules
        // a single trailing write of the LATEST in-memory snapshot.
        let mut last_write = self.last_recall_write.lock().await;
        let now = std::time::Instant::now();
        if let Some(prev) = *last_write {
            let elapsed = now.duration_since(prev);
            if elapsed < RECALL_PERSIST_DEBOUNCE {
                let delay = RECALL_PERSIST_DEBOUNCE - elapsed;
                let entries = Arc::clone(&self.entries);
                let file_path = Arc::clone(&self.file_path);
                let persist = Arc::clone(&self.persist);
                let last_write_clock = Arc::clone(&self.last_recall_write);
                let generation = self.recall_generation.load(Ordering::SeqCst);
                let gen = Arc::clone(&self.recall_generation);

                let mut pending = self.pending_recall_write.lock().await;
                if let Some(handle) = pending.take() {
                    handle.abort();
                }
                *pending = Some(tokio::spawn(async move {
                    tokio::time::sleep(delay).await;
                    let _p = persist.lock().await;
                    // A project switch while we slept invalidates this write:
                    // never persist the old project's entries to the new file.
                    if gen.load(Ordering::SeqCst) != generation {
                        return;
                    }
                    let latest = entries.lock().await.clone();
                    let fp = file_path.lock().await.clone();
                    if let Err(e) = Self::write_all_async(&fp, &latest).await {
                        eprintln!("ERROR: memory recall trailing persist failed: {}", e);
                    }
                    *last_write_clock.lock().await = Some(std::time::Instant::now());
                }));
                return;
            }
        }
        *last_write = Some(now);

        let fp = self.file_path.lock().await.clone();
        if let Err(e) = Self::write_all_async(&fp, &snapshot).await {
            eprintln!("ERROR: memory recall persist failed: {}", e);
        }
    }

    /// Archive low-importance memories.
    ///
    /// Uses the decay algorithm to identify memories below the archive threshold.
    /// Moves them to the archive and removes them from active memory.
    ///
    /// # Arguments
    /// * `archive` - The MemoryArchive instance to use
    /// * `config` - Decay configuration parameters
    ///
    /// # Returns
    /// ArchiveResult with IDs of archived memories and cleanup count.
    /// If the file rewrite fails, logs the error but still archives in-memory.
    pub async fn archive_low_importance(
        &self,
        archive: &MemoryArchive,
        config: &DecayConfig,
    ) -> ArchiveResult {
        let _persist = self.persist.lock().await;
        let (to_archive, entries_snapshot) = {
            let mut entries = self.entries.lock().await;

            // Apply decay and find memories to archive
            let to_archive_ids = apply_decay(&mut entries, config);

            if to_archive_ids.is_empty() {
                return ArchiveResult {
                    archived_ids: Vec::new(),
                    deleted_count: 0,
                };
            }

            // Collect memories to archive
            let to_archive: Vec<MemoryEntry> = entries
                .iter()
                .filter(|e| to_archive_ids.contains(&e.id))
                .cloned()
                .collect();

            // Remove from active memory
            entries.retain(|e| !to_archive_ids.contains(&e.id));
            (to_archive, entries.clone())
        };

        // Write updated memory file
        let fp = self.file_path.lock().await.clone();
        if let Err(e) = Self::write_all_async(&fp, &entries_snapshot).await {
            eprintln!(
                "ERROR: memory file rewrite during archive_low_importance failed: {}",
                e
            );
        }

        // Add to archive
        let result = archive.archive_memories(to_archive).await;

        eprintln!(
            "Archived {} low-importance memories",
            result.archived_ids.len()
        );

        result
    }

    /// Archive a specific memory by ID.
    ///
    /// Moves the memory to the archive regardless of its importance score.
    /// If the file rewrite fails, logs the error but still returns the archived entry.
    ///
    /// # Arguments
    /// * `id_prefix` - ID prefix of the memory to archive
    /// * `archive` - The MemoryArchive instance to use
    ///
    /// # Returns
    /// The archived memory entry, or None if not found
    pub async fn archive_by_id(
        &self,
        id_prefix: &str,
        archive: &MemoryArchive,
    ) -> Option<MemoryEntry> {
        let id_prefix = id_prefix.trim();
        if id_prefix.len() < 8 {
            eprintln!("archive_by_id rejected: prefix '{id_prefix}' is under 8 characters");
            return None;
        }
        let _persist = self.persist.lock().await;
        let (memory, entries_snapshot) = {
            let mut entries = self.entries.lock().await;
            let matching_indices: Vec<usize> = entries
                .iter()
                .enumerate()
                .filter(|(_, e)| e.id.starts_with(id_prefix))
                .map(|(i, _)| i)
                .collect();
            if matching_indices.len() != 1 {
                if matching_indices.len() > 1 {
                    eprintln!(
                        "archive_by_id rejected: ambiguous prefix '{id_prefix}' matches {} entries",
                        matching_indices.len()
                    );
                }
                return None;
            }
            let memory = entries.remove(matching_indices[0]);
            (memory, entries.clone())
        };

        // Write updated memory file
        let fp = self.file_path.lock().await.clone();
        if let Err(e) = Self::write_all_async(&fp, &entries_snapshot).await {
            eprintln!(
                "ERROR: memory file rewrite during archive_by_id failed: {}",
                e
            );
        }

        // Add to archive
        let archived = archive.archive_memory(memory).await;

        eprintln!("Manually archived memory {}", id_prefix);
        Some(archived)
    }

    /// Restore a memory from the archive.
    ///
    /// Removes the memory from the archive and adds it back to active memory.
    /// Resets the importance to default (0.5) to prevent immediate re-archival.
    /// If the file write fails, logs the error but still returns the restored entry.
    ///
    /// # Arguments
    /// * `id_prefix` - ID prefix of the memory to restore
    /// * `archive` - The MemoryArchive instance to use
    ///
    /// # Returns
    /// The restored memory entry, or None if not found in archive
    pub async fn restore_from_archive(
        &self,
        id_prefix: &str,
        archive: &MemoryArchive,
    ) -> Option<MemoryEntry> {
        // Restore from archive
        let mut memory = archive.restore_memory(id_prefix).await?;

        // Reset importance to prevent immediate re-archival
        memory.importance = DEFAULT_IMPORTANCE;
        memory.archived = false;

        let line = match serde_json::to_string(&memory) {
            Ok(l) => l,
            Err(e) => {
                eprintln!(
                    "ERROR: failed to serialize restored memory {}: {}",
                    id_prefix, e
                );
                return Some(memory);
            }
        };

        let _persist = self.persist.lock().await;
        // Add back to active memory
        {
            let mut entries = self.entries.lock().await;
            entries.push(memory.clone());
        }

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
                    eprintln!("ERROR: memory restore write failed: {}", e);
                } else {
                    let _ = f.flush().await;
                    ensure_private_perms_async(&fp).await;
                }
            }
            Err(e) => {
                eprintln!(
                    "ERROR: failed to open memory file for restore of {}: {}",
                    id_prefix, e
                );
            }
        }

        eprintln!("Restored memory {} from archive", id_prefix);
        Some(memory)
    }

    /// Run periodic memory maintenance.
    ///
    /// This should be called periodically (e.g., daily) to:
    /// 1. Apply decay to all memories
    /// 2. Archive low-importance memories
    /// 3. Clean up archive if needed
    ///
    /// # Arguments
    /// * `archive` - The MemoryArchive instance to use
    /// * `config` - Decay configuration parameters
    ///
    /// # Returns
    /// ArchiveResult with maintenance statistics
    pub async fn run_maintenance(
        &self,
        archive: &MemoryArchive,
        config: &DecayConfig,
    ) -> ArchiveResult {
        eprintln!("Running memory maintenance...");

        // Archive low-importance memories
        let result = self.archive_low_importance(archive, config).await;

        // Run archive cleanup
        let cleanup_count = archive.cleanup().await;

        eprintln!(
            "Maintenance complete: {} archived, {} cleaned up",
            result.archived_ids.len(),
            cleanup_count
        );

        ArchiveResult {
            archived_ids: result.archived_ids,
            deleted_count: result.deleted_count + cleanup_count,
        }
    }

    /// Get memory statistics.
    ///
    /// Returns counts of memories by category and archive status.
    pub async fn stats(&self) -> MemoryStats {
        let entries = self.entries.lock().await;

        let total = entries.len();
        let facts = entries
            .iter()
            .filter(|e| matches!(e.category, MemoryCategory::Fact))
            .count();
        let preferences = entries
            .iter()
            .filter(|e| matches!(e.category, MemoryCategory::Preference))
            .count();
        let decisions = entries
            .iter()
            .filter(|e| matches!(e.category, MemoryCategory::Decision))
            .count();
        let archived = entries.iter().filter(|e| e.archived).count();

        let avg_importance = if total > 0 {
            entries.iter().map(|e| e.importance).sum::<f64>() / total as f64
        } else {
            0.0
        };

        MemoryStats {
            total,
            facts,
            preferences,
            decisions,
            archived,
            avg_importance,
        }
    }
}

/// Memory statistics.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MemoryStats {
    /// Total number of memories.
    pub total: usize,
    /// Number of fact memories.
    pub facts: usize,
    /// Number of preference memories.
    pub preferences: usize,
    /// Number of decision memories.
    pub decisions: usize,
    /// Number of archived memories.
    pub archived: usize,
    /// Average importance score.
    pub avg_importance: f64,
}

/// Parse a category string into MemoryCategory.
pub fn parse_category(s: &str) -> MemoryCategory {
    match s.to_lowercase().as_str() {
        "preference" | "pref" => MemoryCategory::Preference,
        "decision" | "dec" => MemoryCategory::Decision,
        _ => MemoryCategory::Fact,
    }
}

/// Decayed importance of an entry right now: the ranking signal for the
/// prompt fragment. Uses the same recency-anchor rule as maintenance decay
/// ([`days_since_anchor`]) so ranking and archival can't drift apart.
fn decayed_score(entry: &MemoryEntry, config: &DecayConfig) -> f64 {
    decay_score(entry, days_since_anchor(entry), config)
}

#[cfg(test)]
impl MemoryStore {
    /// Test-only injection for entries `add()` can't create (e.g. archived
    /// ones) — used by tests in other modules.
    pub async fn seed_for_tests(&self, entry: MemoryEntry) {
        self.entries.lock().await.push(entry);
    }
}

/// Restrict a memory file to owner-only permissions (best-effort, unix only).
/// The store holds everything the model has been told across sessions, so a
/// world-readable file would leak it to every local account.
pub(crate) async fn ensure_private_perms_async(path: &std::path::Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Ok(meta) = tokio::fs::metadata(path).await {
            let mut perms = meta.permissions();
            if perms.mode() & 0o777 != 0o600 {
                perms.set_mode(0o600);
                let _ = tokio::fs::set_permissions(path, perms).await;
            }
        }
    }
    #[cfg(not(unix))]
    {
        let _ = path;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_store(name: &str) -> (tempfile::TempDir, MemoryStore) {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join(name);
        (dir, MemoryStore::load_with_path(path))
    }

    fn entry(id: &str, content: &str, category: MemoryCategory, importance: f64) -> MemoryEntry {
        MemoryEntry {
            id: id.to_string(),
            content: content.to_string(),
            category,
            created_at: chrono::Utc::now().to_rfc3339(),
            source: "test".to_string(),
            importance,
            recall_count: 0,
            last_recalled_at: None,
            archived: false,
        }
    }

    async fn seed(store: &MemoryStore, entries: Vec<MemoryEntry>) {
        // Bypass add() so tests control ids/importance directly.
        *store.entries.lock().await = entries;
    }

    #[tokio::test]
    async fn fragment_includes_everything_within_budget() {
        let (_dir, store) = temp_store("memory.jsonl");
        seed(
            &store,
            vec![
                entry(
                    "a1",
                    "User prefers concise answers",
                    MemoryCategory::Preference,
                    0.8,
                ),
                entry(
                    "a2",
                    "Deploy target is the staging cluster",
                    MemoryCategory::Fact,
                    0.5,
                ),
            ],
        )
        .await;
        let frag = store
            .build_prompt_fragment_with(&DecayConfig {
                prompt_char_budget: 5000,
                ..DecayConfig::default()
            })
            .await
            .expect("fragment");
        assert!(frag.contains("[2/2 memories"));
        assert!(frag.contains("## Preferences"));
        assert!(frag.contains("- User prefers concise answers"));
        assert!(frag.contains("## Facts"));
        // Nothing omitted → no search pointer.
        assert!(!frag.contains("MemorySearch"));
    }

    #[tokio::test]
    async fn fragment_ranks_by_importance_within_budget() {
        let (_dir, store) = temp_store("memory.jsonl");
        let filler = "f".repeat(120);
        let mut entries = vec![entry(
            "hi",
            "Critical: production DB is postgres on port 5433",
            MemoryCategory::Fact,
            1.0,
        )];
        for i in 0..20 {
            entries.push(entry(
                &format!("low{i}"),
                &format!("memory {i}: {filler}"),
                MemoryCategory::Fact,
                0.2,
            ));
        }
        seed(&store, entries).await;
        let frag = store
            .build_prompt_fragment_with(&DecayConfig {
                prompt_char_budget: 400,
                ..DecayConfig::default()
            })
            .await
            .expect("fragment");
        // The high-importance entry must survive the budget cut.
        assert!(frag.contains("postgres on port 5433"));
        assert!(frag.contains("[3/21 memories"));
        // Omitted entries are pointed at the recall tool.
        assert!(frag.contains("lower-priority memories not shown"));
        assert!(frag.contains("MemorySearch"));
        assert!(frag.len() < 700);
    }

    #[tokio::test]
    async fn fragment_none_when_store_empty() {
        let (_dir, store) = temp_store("memory.jsonl");
        assert!(store
            .build_prompt_fragment_with(&DecayConfig::default())
            .await
            .is_none());
    }

    #[tokio::test]
    async fn read_file_dedups_exact_content() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("memory.jsonl");
        let dup = entry("d1", "same content", MemoryCategory::Fact, 0.5);
        let dup2 = {
            let mut e = entry("d2", "same content", MemoryCategory::Fact, 0.5);
            e.created_at = chrono::Utc::now().to_rfc3339();
            e
        };
        std::fs::write(
            &path,
            format!(
                "{}\n{}\n{}\n",
                serde_json::to_string(&dup).unwrap(),
                serde_json::to_string(&dup2).unwrap(),
                serde_json::to_string(&entry("u", "unique", MemoryCategory::Fact, 0.5)).unwrap()
            ),
        )
        .unwrap();
        let store = MemoryStore::load_with_path(path);
        let list = store.list().await;
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].id, "d1");
        assert_eq!(list[1].id, "u");
    }

    #[tokio::test]
    async fn add_with_importance_clamps_and_persists() {
        let (_dir, store) = temp_store("memory.jsonl");
        let outcome = store
            .add_with_importance(
                "User runs NixOS".to_string(),
                MemoryCategory::Fact,
                "auto".to_string(),
                7.5,
            )
            .await
            .expect("add");
        assert!(outcome.created);
        assert!((outcome.entry.importance - 1.0).abs() < f64::EPSILON);
        // Reload from disk: the entry (with clamped importance) round-trips.
        let reloaded = MemoryStore::load_with_path(_dir.path().join("memory.jsonl"));
        let list = reloaded.list().await;
        assert_eq!(list.len(), 1);
        assert!((list[0].importance - 1.0).abs() < f64::EPSILON);
    }

    #[tokio::test]
    async fn add_exact_duplicate_is_idempotent() {
        let (_dir, store) = temp_store("memory.jsonl");
        let first = store
            .add(
                "User prefers dark mode".to_string(),
                MemoryCategory::Preference,
                "auto".to_string(),
            )
            .await
            .unwrap();
        assert!(first.created);
        let second = store
            .add(
                "User prefers dark mode".to_string(),
                MemoryCategory::Preference,
                "user".to_string(),
            )
            .await
            .unwrap();
        assert!(!second.created);
        assert_eq!(second.entry.id, first.entry.id);
        // Case-differences are a different fact, not a duplicate.
        let third = store
            .add(
                "user prefers dark mode".to_string(),
                MemoryCategory::Preference,
                "auto".to_string(),
            )
            .await
            .unwrap();
        assert!(third.created);
        let list = store.list().await;
        assert_eq!(list.len(), 2);
    }

    #[tokio::test]
    async fn add_rejects_content_failing_security_scan() {
        let (_dir, store) = temp_store("memory.jsonl");
        let result = store
            .add(
                "The API key is sk-test0123456789abcdefghij".to_string(),
                MemoryCategory::Fact,
                "auto".to_string(),
            )
            .await;
        match result {
            Err(MemoryError::Rejected(reason)) => {
                assert!(reason.contains("credential"));
            }
            other => panic!("expected Rejected, got {:?}", other.map(|o| o.entry.id)),
        }
        assert!(store.list().await.is_empty());
        assert!(!_dir.path().join("memory.jsonl").exists());
    }

    #[tokio::test]
    async fn record_recall_boosts_importance_and_persists() {
        let (_dir, store) = temp_store("memory.jsonl");
        let e = store
            .add(
                "Deploy key lives in vault".to_string(),
                MemoryCategory::Fact,
                "auto".to_string(),
            )
            .await
            .unwrap();
        assert!((e.entry.importance - 0.5).abs() < f64::EPSILON);
        store
            .record_recall(std::slice::from_ref(&e.entry.id), &DecayConfig::default())
            .await;
        let list = store.list().await;
        assert!((list[0].importance - 0.6).abs() < f64::EPSILON);
        assert_eq!(list[0].recall_count, 1);
        assert!(list[0].last_recalled_at.is_some());
        // The boost survives a reload from disk.
        let reloaded = MemoryStore::load_with_path(_dir.path().join("memory.jsonl"));
        let persisted = reloaded.list().await;
        assert_eq!(persisted.len(), 1);
        assert!((persisted[0].importance - 0.6).abs() < f64::EPSILON);
        assert_eq!(persisted[0].recall_count, 1);
    }

    #[tokio::test]
    async fn record_recall_trailing_write_persists_last_boost_in_burst() {
        let (_dir, store) = temp_store("memory.jsonl");
        let e = store
            .add(
                "Burst recall memory".to_string(),
                MemoryCategory::Fact,
                "auto".to_string(),
            )
            .await
            .unwrap();
        let id = e.entry.id.clone();

        // First recall writes immediately (importance 0.5 -> 0.6).
        store
            .record_recall(std::slice::from_ref(&id), &DecayConfig::default())
            .await;
        // Second recall inside the quiet window is debounced; its boost
        // (0.6 -> 0.7) must be persisted by the trailing write (#545).
        store
            .record_recall(std::slice::from_ref(&id), &DecayConfig::default())
            .await;
        assert!((store.list().await[0].importance - 0.7).abs() < 1e-9);

        tokio::time::sleep(std::time::Duration::from_millis(650)).await;
        let reloaded = MemoryStore::load_with_path(_dir.path().join("memory.jsonl"));
        let persisted = reloaded.list().await;
        assert_eq!(
            persisted[0].recall_count, 2,
            "trailing write must persist the final recall of the burst"
        );
        assert!((persisted[0].importance - 0.7).abs() < 1e-9);
    }

    #[tokio::test]
    async fn switch_project_resets_recall_debounce() {
        let (dir, store) = temp_store("memory.jsonl");
        let first = store
            .add(
                "first project memory".to_string(),
                MemoryCategory::Fact,
                "auto".to_string(),
            )
            .await
            .unwrap();
        // Arms the debounce timestamp (immediate leading-edge write).
        store
            .record_recall(
                std::slice::from_ref(&first.entry.id),
                &DecayConfig::default(),
            )
            .await;

        // A second project with its own memory file.
        let new_project = dir.path().join("new-project");
        std::fs::create_dir_all(new_project.join(".kervan")).unwrap();
        let second = entry(
            "second-id",
            "second project memory",
            MemoryCategory::Fact,
            0.5,
        );
        std::fs::write(
            new_project.join(".kervan").join("memory.jsonl"),
            serde_json::to_string(&second).unwrap() + "\n",
        )
        .unwrap();

        store.switch_project(&new_project).await;
        // Immediately recall on the new project: must NOT be skipped by the
        // debounce timestamp left over from the old project (#545).
        store
            .record_recall(&["second-id".to_string()], &DecayConfig::default())
            .await;

        tokio::time::sleep(std::time::Duration::from_millis(650)).await;
        let reloaded =
            MemoryStore::load_with_path(new_project.join(".kervan").join("memory.jsonl"));
        let persisted = reloaded.list().await;
        assert_eq!(persisted.len(), 1);
        assert_eq!(
            persisted[0].recall_count, 1,
            "recall right after a project switch must not be skipped"
        );
    }

    #[tokio::test]
    async fn record_recall_with_no_matches_skips_rewrite() {
        let (_dir, store) = temp_store("memory.jsonl");
        store
            .add(
                "something".to_string(),
                MemoryCategory::Fact,
                "auto".to_string(),
            )
            .await
            .unwrap();
        // Must not panic or touch the file.
        store
            .record_recall(&["zzzz".to_string()], &DecayConfig::default())
            .await;
        let list = store.list().await;
        assert_eq!(list[0].recall_count, 0);
    }

    #[tokio::test]
    async fn memory_file_gets_owner_only_permissions() {
        let (_dir, store) = temp_store("memory.jsonl");
        store
            .add(
                "secret-ish memory".to_string(),
                MemoryCategory::Fact,
                "auto".to_string(),
            )
            .await
            .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let meta = std::fs::metadata(_dir.path().join("memory.jsonl")).unwrap();
            assert_eq!(meta.permissions().mode() & 0o777, 0o600);
        }
    }

    #[tokio::test]
    async fn high_concurrency_stress_test_100_concurrent_operations() {
        let (_dir, store) = temp_store("memory.jsonl");
        let store = std::sync::Arc::new(store);

        let mut handles = Vec::new();
        // 50 concurrent writers and 50 concurrent readers
        for i in 0..50 {
            let s = std::sync::Arc::clone(&store);
            handles.push(tokio::spawn(async move {
                s.add(
                    format!("concurrent memory entry {}", i),
                    MemoryCategory::Fact,
                    "stress_test".to_string(),
                )
                .await
                .unwrap();
            }));
        }
        for _ in 0..50 {
            let s = std::sync::Arc::clone(&store);
            handles.push(tokio::spawn(async move {
                let _ = s.list().await;
            }));
        }

        for h in handles {
            h.await.unwrap();
        }

        let all = store.list().await;
        assert_eq!(all.len(), 50);

        // Verify reloaded store matches
        let path = _dir.path().join("memory.jsonl");
        let reloaded = MemoryStore::load_with_path(path);
        let reloaded_entries = reloaded.list().await;
        assert_eq!(reloaded_entries.len(), 50);
    }

    #[tokio::test]
    async fn test_upsert_deliverable_decision_flow() {
        let (_dir, store) = temp_store("memory.jsonl");
        let source = "deliverable:urn:kervan:artifact:myproj:rfc-001.md";

        // 1. Initial insert
        let outcome1 = store
            .upsert_deliverable_decision(
                source,
                "[RFC-001] We adopt SQLite append-only log.".to_string(),
                0.85,
            )
            .await
            .unwrap();
        assert!(outcome1.created);
        assert_eq!(outcome1.entry.category, MemoryCategory::Decision);
        assert_eq!(outcome1.entry.importance, 0.85);
        assert_eq!(outcome1.entry.recall_count, 0);

        // 2. Exact same content -> idempotent (created: false, same id)
        let outcome2 = store
            .upsert_deliverable_decision(
                source,
                "[RFC-001] We adopt SQLite append-only log.".to_string(),
                0.85,
            )
            .await
            .unwrap();
        assert!(!outcome2.created);
        assert_eq!(outcome2.entry.id, outcome1.entry.id);

        let list_after_idempotent = store.list().await;
        assert_eq!(list_after_idempotent.len(), 1);

        // 3. Content updated in v2 of deliverable
        let outcome3 = store
            .upsert_deliverable_decision(
                source,
                "[RFC-001] We adopt SQLite in WAL mode with petgraph indexing.".to_string(),
                0.90,
            )
            .await
            .unwrap();
        assert!(!outcome3.created);
        assert_eq!(outcome3.entry.id, outcome1.entry.id);
        assert_eq!(outcome3.entry.importance, 0.90);
        assert_eq!(outcome3.entry.recall_count, 1);
        assert!(outcome3.entry.last_recalled_at.is_some());

        // Verify disk matches
        let path = _dir.path().join("memory.jsonl");
        let reloaded = MemoryStore::load_with_path(path);
        let entries = reloaded.list().await;
        assert_eq!(entries.len(), 1);
        assert_eq!(
            entries[0].content,
            "[RFC-001] We adopt SQLite in WAL mode with petgraph indexing."
        );
        assert_eq!(entries[0].recall_count, 1);

        // 4. Security rejection
        let rejected = store
            .upsert_deliverable_decision(
                source,
                "sk-123456789012345678901234567890".to_string(),
                0.85,
            )
            .await;
        assert!(rejected.is_err());
    }

    #[test]
    fn temp_path_is_unique_per_writer() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("memory.jsonl");
        let a = temp_path_for(&path);
        let b = temp_path_for(&path);
        assert_ne!(a, b, "each writer must get a distinct temp path");
        let name = a.file_name().unwrap().to_string_lossy();
        assert!(name.starts_with("memory.jsonl.tmp."), "got {name}");
        assert!(name.contains(&std::process::id().to_string()), "got {name}");
    }

    #[tokio::test]
    async fn concurrent_rewrites_never_publish_a_partial_body() {
        // Two writers rewrite the same file concurrently (#561). Each body is
        // internally complete; the published file must equal one whole body,
        // never an interleaved or truncated mix.
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("memory.jsonl");

        for round in 0..8 {
            let writer_a: Vec<MemoryEntry> = (0..40)
                .map(|i| {
                    entry(
                        &format!("a{i}"),
                        &format!("writer-a-{i}"),
                        MemoryCategory::Fact,
                        0.5,
                    )
                })
                .collect();
            let writer_b: Vec<MemoryEntry> = (0..40)
                .map(|i| {
                    entry(
                        &format!("b{i}"),
                        &format!("writer-b-{i}"),
                        MemoryCategory::Fact,
                        0.5,
                    )
                })
                .collect();

            let (ra, rb) = tokio::join!(
                MemoryStore::write_all_async(&path, &writer_a),
                MemoryStore::write_all_async(&path, &writer_b),
            );
            ra.expect("writer A must succeed");
            rb.expect("writer B must succeed");

            let content = std::fs::read_to_string(&path).expect("read published file");
            let published: Vec<MemoryEntry> = content
                .lines()
                .filter(|line| !line.trim().is_empty())
                .map(|line| {
                    serde_json::from_str::<MemoryEntry>(line)
                        .expect("every published line must be complete JSON")
                })
                .collect();
            assert_eq!(
                published.len(),
                40,
                "round {round}: published a partial body"
            );
            let all_a = published.iter().all(|e| e.content.starts_with("writer-a-"));
            let all_b = published.iter().all(|e| e.content.starts_with("writer-b-"));
            assert!(
                all_a || all_b,
                "round {round}: published an interleaved mix of two writers"
            );
        }
    }

    // Re-exec handshake for the two-process regression below. The child is the
    // same test binary, selected by a unique name filter; these vars tell it
    // which distinct entry set to publish and to which file (#561).
    #[cfg(unix)]
    const CHILD_ENV: &str = "KERVAN_MEMORY_CHILD";
    #[cfg(unix)]
    const CHILD_TAG_ENV: &str = "KERVAN_MEMORY_CHILD_TAG";
    #[cfg(unix)]
    const CHILD_PATH_ENV: &str = "KERVAN_MEMORY_CHILD_PATH";
    #[cfg(unix)]
    const CHILD_MODE_ENV: &str = "KERVAN_MEMORY_CHILD_MODE";
    #[cfg(unix)]
    const CHILD_FILTER: &str = "child_writer_process";

    /// Child half of the two-process regressions below. Inert during a normal
    /// `cargo test` run; only the parent's re-exec sets the sentinel. It never
    /// spawns anything, so it cannot recurse.
    #[cfg(unix)]
    #[tokio::test]
    async fn child_writer_process() {
        if std::env::var(CHILD_ENV).ok().as_deref() != Some("1") {
            return;
        }
        let tag = std::env::var(CHILD_TAG_ENV).expect("child tag");
        let path = std::path::PathBuf::from(std::env::var(CHILD_PATH_ENV).expect("child path"));
        let mode = std::env::var(CHILD_MODE_ENV).unwrap_or_default();
        if mode == "add" {
            // Exercise the real append path two store instances take in
            // production (daemon + CLI/team), not the whole-file rewriter.
            let store = MemoryStore::load_with_path(path);
            for i in 0..40 {
                store
                    .add(
                        format!("writer-{tag}-{i}"),
                        MemoryCategory::Fact,
                        "test".to_string(),
                    )
                    .await
                    .expect("child add must succeed");
            }
            return;
        }
        let entries: Vec<MemoryEntry> = (0..40)
            .map(|i| {
                entry(
                    &format!("{tag}{i}"),
                    &format!("writer-{tag}-{i}"),
                    MemoryCategory::Fact,
                    0.5,
                )
            })
            .collect();
        MemoryStore::write_all_async(&path, &entries)
            .await
            .expect("child write must succeed");
    }

    /// Regression for #561: two *distinct processes* append through `add` (the
    /// production path for a daemon and a CLI/team run sharing one file). No
    /// entry may be lost, so the published file must contain both writers'
    /// entries — the union, 80 in total.
    #[cfg(unix)]
    #[tokio::test]
    async fn concurrent_adds_from_separate_processes_lose_no_entry() {
        if std::env::var(CHILD_ENV).is_ok() {
            return;
        }

        let exe = std::env::current_exe().expect("test binary path");
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("memory.jsonl");

        let spawn_child = |tag: &str| {
            std::process::Command::new(&exe)
                .arg(CHILD_FILTER)
                .env(CHILD_ENV, "1")
                .env(CHILD_MODE_ENV, "add")
                .env(CHILD_TAG_ENV, tag)
                .env(CHILD_PATH_ENV, &path)
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::piped())
                .spawn()
                .expect("spawn child writer")
        };

        let a = spawn_child("a");
        let b = spawn_child("b");
        let out_a = a.wait_with_output().expect("wait for child A");
        let out_b = b.wait_with_output().expect("wait for child B");
        assert!(
            out_a.status.success(),
            "child A failed: {}",
            String::from_utf8_lossy(&out_a.stderr)
        );
        assert!(
            out_b.status.success(),
            "child B failed: {}",
            String::from_utf8_lossy(&out_b.stderr)
        );

        let content = std::fs::read_to_string(&path).expect("read published file");
        let published: Vec<MemoryEntry> = content
            .lines()
            .filter(|line| !line.trim().is_empty())
            .map(|line| {
                serde_json::from_str::<MemoryEntry>(line)
                    .expect("every published line must be complete JSON")
            })
            .collect();
        assert_eq!(published.len(), 80, "concurrent add lost an entry");
        let contents: std::collections::HashSet<&str> =
            published.iter().map(|e| e.content.as_str()).collect();
        for tag in ["a", "b"] {
            for i in 0..40 {
                let expected = format!("writer-{tag}-{i}");
                assert!(contents.contains(expected.as_str()), "lost {expected}");
            }
        }
    }

    /// A whole-file rewrite from two *distinct processes* must publish one
    /// complete body (last rename wins) — never a truncated line or an
    /// interleaved mix. `tokio::join!` in one process shares a PID, so it
    /// cannot catch a temp path that collides across PIDs.
    #[cfg(unix)]
    #[tokio::test]
    async fn concurrent_whole_file_rewrites_never_publish_a_torn_body() {
        // Never run the parent flow inside a re-exec'd child, even if a filter
        // mistake would otherwise select it.
        if std::env::var(CHILD_ENV).is_ok() {
            return;
        }

        let exe = std::env::current_exe().expect("test binary path");
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("memory.jsonl");

        let spawn_child = |tag: &str| {
            std::process::Command::new(&exe)
                .arg(CHILD_FILTER)
                .env(CHILD_ENV, "1")
                .env(CHILD_TAG_ENV, tag)
                .env(CHILD_PATH_ENV, &path)
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::piped())
                .spawn()
                .expect("spawn child writer")
        };

        // Spawn both before waiting so the writes genuinely overlap.
        let a = spawn_child("a");
        let b = spawn_child("b");
        let out_a = a.wait_with_output().expect("wait for child A");
        let out_b = b.wait_with_output().expect("wait for child B");
        assert!(
            out_a.status.success(),
            "child A failed: {}",
            String::from_utf8_lossy(&out_a.stderr)
        );
        assert!(
            out_b.status.success(),
            "child B failed: {}",
            String::from_utf8_lossy(&out_b.stderr)
        );

        let content = std::fs::read_to_string(&path).expect("read published file");
        let published: Vec<MemoryEntry> = content
            .lines()
            .filter(|line| !line.trim().is_empty())
            .map(|line| {
                serde_json::from_str::<MemoryEntry>(line)
                    .expect("every published line must be complete JSON")
            })
            .collect();
        assert_eq!(published.len(), 40, "published a partial body");
        let all_a = published.iter().all(|e| e.content.starts_with("writer-a-"));
        let all_b = published.iter().all(|e| e.content.starts_with("writer-b-"));
        assert!(
            all_a || all_b,
            "published an interleaved mix of two processes"
        );
    }
}
