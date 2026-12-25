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
use tracing::{error, info, warn};

use crate::engine::memory::apply_decay;
use crate::engine::memory::archive::{ArchiveResult, MemoryArchive};
use crate::engine::memory::decay::{boost_on_recall, days_since_anchor, decay_score, DecayConfig};
use crate::engine::security::validate_memory_content;

const MEMORY_FILE: &str = "memory.jsonl";
static TEMP_FILE_COUNTER: AtomicU64 = AtomicU64::new(1);

/// Unique sibling temp path for a whole-file rewrite. Several processes own a
/// store over the same file, so the name carries the pid and a counter — a
/// fixed name lets one writer truncate and publish another's partial body.
pub(crate) fn temp_path_for(path: &std::path::Path) -> std::path::PathBuf {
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
#[derive(Debug, thiserror::Error)]
pub enum MemoryError {
    /// IO error (file read/write failure, permission denied, etc.)
    #[error("IO error: {0}")]
    Io(#[from] std::io::Error),
    /// Serialization or deserialization error
    #[error("Serialization error: {0}")]
    Serde(#[from] serde_json::Error),
    /// A corrupted entry was encountered during read.
    /// The entry is skipped but the error is surfaced for logging.
    #[error("Corrupted entry at line {line}: {reason}")]
    Corrupted { line: usize, reason: String },
    /// Content rejected by the memory security scan (credential patterns,
    /// invisible unicode, prompt-injection phrasing).
    #[error("{0}")]
    Rejected(String),
    /// Invalid or ambiguous memory ID prefix
    #[error("Invalid ID: {0}")]
    InvalidId(String),
    /// A whole-file rewrite was refused because the last read of the store
    /// failed. The in-memory snapshot is a failed read's emptiness (or another
    /// project's entries), so publishing it would erase the real `memory.jsonl`
    /// (#667).
    #[error("Memory store is degraded ({reason}); refusing to rewrite {path}")]
    Degraded { reason: String, path: String },
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum MemoryCategory {
    #[default]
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

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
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
    /// Bi-temporal topic key (e.g. `deliverable:<urn>`, `incident:<key>`),
    /// derived from `source` on load when absent; `None` for unstructured
    /// sources (`auto`, `user`). See `temporal::derive_topic_key`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub topic_key: Option<String>,
    /// ISO8601 start of validity; empty means `created_at`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub valid_from: String,
    /// ISO8601 end of validity; `None` (or empty) means still active.
    /// Set when a successor supersedes this entry.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub valid_until: Option<String>,
    /// Id of the previous entry this one supersedes, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supersedes: Option<String>,
    /// Id of the next entry that superseded this one, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub superseded_by: Option<String>,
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
    /// Why the last read of this store failed, if it did. A degraded store
    /// looks empty to every reader (prompt fragment, search, IPC), so the
    /// whole-file rewrites refuse instead of publishing that emptiness over the
    /// file the read could not parse (#667). `std::sync` rather than
    /// `tokio::sync` because the loaders are synchronous constructors; the
    /// marker is only ever held for a clone, never across an await. `Arc` so the
    /// detached trailing recall write can re-check it at fire time.
    degraded: Arc<std::sync::Mutex<Option<String>>>,
}

impl MemoryStore {
    /// Path of the global long-term memory file — `$KERVAN_HOME/memory.jsonl`,
    /// else `<user home>/.kervan/memory.jsonl`. `None` when neither resolves
    /// (`env -i`, systemd, cron): the caller must then seed **nothing**, rather
    /// than a `/tmp/.kervan` or a cwd-relative `./.kervan` path that any local
    /// process can pre-create (#669).
    pub fn default_memory_path() -> Option<PathBuf> {
        crate::brand::home_opt().map(|home| home.join(MEMORY_FILE))
    }

    /// Path of a project's memory file (`<cwd>/.kervan/memory.jsonl`).
    pub fn project_memory_path(cwd: &std::path::Path) -> PathBuf {
        cwd.join(".kervan").join(MEMORY_FILE)
    }

    /// The memory file a session rooted at `cwd` owns: the project's own
    /// `<cwd>/.kervan/memory.jsonl` when that directory exists, else the global
    /// file. `None` when the project has no `.kervan/` **and** no state root
    /// resolves — the caller then seeds nothing (#669).
    pub fn path_for_cwd(cwd: &std::path::Path) -> Option<PathBuf> {
        if cwd.join(".kervan").exists() {
            Some(Self::project_memory_path(cwd))
        } else {
            Self::default_memory_path()
        }
    }

    /// A store bound to no file at all: every read is empty and every write
    /// fails, so a process with no resolvable state root seeds nothing. The
    /// degraded marker makes the dedup/upsert paths refuse with the same reason
    /// the log carries instead of republishing an empty snapshot (#667, #669).
    pub fn no_root() -> Self {
        error!(
            "No state root: neither {} nor HOME/USERPROFILE is set — long-term memory is \
             disabled for this process (nothing read, nothing written)",
            crate::brand::env("HOME")
        );
        let store = Self::from_entries(Vec::new(), PathBuf::new());
        store.set_degraded(Some(
            "no state root (KERVAN_HOME / HOME) to root memory.jsonl under".into(),
        ));
        store
    }

    /// Load global memories from the resolved state root.
    pub fn load() -> Self {
        match Self::default_memory_path() {
            Some(path) => Self::load_with_path(path),
            None => Self::no_root(),
        }
    }

    /// Load memories from an explicit file path (test seam) — tests must
    /// never touch the user's real `~/.kervan/memory.jsonl`.
    fn from_entries(entries: Vec<MemoryEntry>, file_path: PathBuf) -> Self {
        Self {
            entries: Arc::new(Mutex::new(entries)),
            file_path: Arc::new(Mutex::new(file_path)),
            persist: Arc::new(Mutex::new(())),
            decay_config: std::sync::RwLock::new(DecayConfig::default()),
            last_recall_write: Arc::new(Mutex::new(None)),
            recall_generation: Arc::new(AtomicU64::new(0)),
            pending_recall_write: Mutex::new(None),
            degraded: Arc::new(std::sync::Mutex::new(None)),
        }
    }

    /// Load memories from an explicit file path (test seam).
    ///
    /// A failed read does NOT produce a silently-empty store: the store comes
    /// back degraded (see [`Self::degraded_reason`]) and its whole-file rewrites
    /// refuse, because publishing the empty snapshot is what erases the file the
    /// read could not parse (#667).
    pub fn load_with_path(file_path: PathBuf) -> Self {
        match Self::try_load_with_path(file_path.clone()) {
            Ok(store) => store,
            Err(e) => {
                error!(
                    "Failed to read memory store {}: {} — store is degraded, whole-file rewrites refused",
                    file_path.display(),
                    e
                );
                let store = Self::from_entries(Vec::new(), file_path);
                store.set_degraded(Some(format!("read failed: {e}")));
                store
            }
        }
    }

    /// Load memories from an explicit file path, propagating non-NotFound I/O
    /// errors (#667). The single read path: [`Self::load_with_path`] delegates
    /// here, so `Ok` always means a clean store and `Err` the degraded one.
    pub fn try_load_with_path(file_path: PathBuf) -> std::io::Result<Self> {
        // Replay a pending two-file journal before reading (#1245): the
        // active file may hold a half-moved state whose pre-images the
        // journal carries. A failed replay propagates, so `load_with_path`
        // degrades the store with the journal named instead of reading it.
        super::journal::recover_pending_journal(&super::journal::journal_path_for(&file_path))
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        let entries = Self::read_file(&file_path)?;
        info!(
            "Loaded {} long-term memories from {}",
            entries.len(),
            file_path.display()
        );
        Ok(Self::from_entries(entries, file_path))
    }

    /// Returns the active decay configuration without disk I/O.
    pub fn decay_config(&self) -> DecayConfig {
        self.decay_config
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Sets the active decay configuration without disk I/O.
    pub fn set_decay_config(&self, config: DecayConfig) {
        *self.decay_config.write().unwrap_or_else(|e| e.into_inner()) = config;
    }

    /// The memory file this store currently reads and writes. Inspection seam
    /// used by the per-session isolation test to assert a switch in one
    /// session never retargets another session's store.
    pub async fn file_path(&self) -> PathBuf {
        self.file_path.lock().await.clone()
    }

    /// Load project-level memories from <cwd>/.kervan/memory.jsonl.
    ///
    /// Falls back to the global store when the project has no `.kervan/`, and
    /// to [`Self::no_root`] when nothing resolves at all (#669).
    pub fn load_for_project(cwd: &std::path::Path) -> Self {
        let Some(file_path) = Self::path_for_cwd(cwd) else {
            return Self::no_root();
        };
        // Same journal replay as `try_load_with_path` (#1245).
        let read_result =
            super::journal::recover_pending_journal(&super::journal::journal_path_for(&file_path))
                .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))
                .and_then(|_| Self::read_file(&file_path));
        match read_result {
            Ok(entries) => {
                info!(
                    "Loaded {} project memories from {}",
                    entries.len(),
                    file_path.display()
                );
                Self::from_entries(entries, file_path)
            }
            Err(e) => {
                error!(
                    "Failed to read project memory {}: {} — store is degraded, whole-file rewrites refused",
                    file_path.display(),
                    e
                );
                let store = Self::from_entries(Vec::new(), file_path);
                store.set_degraded(Some(format!("project read failed: {e}")));
                store
            }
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
        let Some(new_path) = Self::path_for_cwd(cwd) else {
            // No project `.kervan/` and no resolvable state root: staying on the
            // current file is the no-op outcome — switching to `/tmp/.kervan` or
            // a cwd-relative `./.kervan` would move the single-writer file under
            // a path any local process can pre-create (#669).
            error!(
                "Cannot switch memory store to {}: no .kervan/ in the project and no \
                 resolvable state root — keeping the current memory file",
                cwd.display()
            );
            return;
        };
        // Replay a pending two-file journal before reading the new project
        // (#1245). Synchronous, but a no-op unless a journal is present —
        // the rare double-failure leftover — so the blocking cost is
        // confined to that recovery.
        let read_result = match super::journal::recover_pending_journal(
            &super::journal::journal_path_for(&new_path),
        ) {
            Ok(_) => Self::read_file_async(&new_path).await,
            Err(e) => Err(std::io::Error::new(std::io::ErrorKind::InvalidData, e)),
        };
        let new_entries = match read_result {
            Ok(e) => {
                // A successful read of the new project clears a marker left by
                // an earlier failed load (#667).
                self.set_degraded(None);
                e
            }
            Err(e) => {
                error!(
                    "Failed to read switched memory {}: {} — store is degraded, whole-file rewrites refused",
                    new_path.display(),
                    e
                );
                self.set_degraded(Some(format!("project read failed: {e}")));
                Vec::new()
            }
        };
        info!(
            "Switched memory to {} ({} entries)",
            new_path.display(),
            new_entries.len()
        );
        *self.entries.lock().await = new_entries;
        *self.file_path.lock().await = new_path;
    }

    /// Why the last read of this store failed, if it did.
    ///
    /// `Some` means the in-memory entries are NOT the operator's memories: the
    /// file could not be read, so the store treats them as unknown and refuses
    /// every whole-file rewrite. Set by a failed load, `load_for_project` or
    /// `switch_project`; cleared only by a successful load or `switch_project`
    /// (there is no runtime reload, so a repaired file needs a restart or a
    /// project switch to be picked up).
    pub async fn degraded_reason(&self) -> Option<String> {
        self.degraded
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    fn set_degraded(&self, reason: Option<String>) {
        *self.degraded.lock().unwrap_or_else(|e| e.into_inner()) = reason;
    }

    /// Guard for every operation that would publish the in-memory snapshot over
    /// the file: while degraded that snapshot is a failed read's emptiness, so
    /// writing it would erase the operator's real `memory.jsonl` — the one file
    /// the store cannot afford to lose (AGENTS.md §6, single writer) (#667).
    ///
    /// Callers that hold the `persist` lock call this *inside* that critical
    /// section: a `switch_project` that fails to read the new project's file can
    /// mark the store degraded while the caller is queued on the lock, so a
    /// check taken before the lock is already stale (review round 1).
    async fn refuse_degraded_rewrite(&self) -> Result<(), MemoryError> {
        let Some(reason) = self.degraded_reason().await else {
            return Ok(());
        };
        let path = self.file_path.lock().await.display().to_string();
        error!(
            "Refusing to rewrite memory store {}: store is degraded ({})",
            path, reason
        );
        Err(MemoryError::Degraded { reason, path })
    }

    /// Write the two-file journal for a move between this store and
    /// `archive`, capturing both halves' exact pre-operation entries
    /// (#1245). MUST be called before either half is persisted: if the
    /// journal cannot be written the caller aborts with nothing moved on
    /// disk, which is what makes a disk-full state root lose nothing.
    /// Returns the journal path and the archive pre-image.
    async fn begin_two_file_journal(
        &self,
        archive: &MemoryArchive,
        op: &str,
        active_pre: &[MemoryEntry],
    ) -> Result<(PathBuf, Vec<MemoryEntry>), MemoryError> {
        let archive_path = archive.file_path().await;
        if archive_path.as_os_str().is_empty() {
            return Err(MemoryError::Io(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "no archive path to journal a two-file memory move under",
            )));
        }
        let active_path = self.file_path.lock().await.clone();
        let archive_pre = archive.list_archived().await;
        let journal = super::journal::TwoFileJournal {
            op: op.to_string(),
            active_path: active_path.clone(),
            archive_path,
            active_entries: active_pre.to_vec(),
            archive_entries: archive_pre.clone(),
        };
        let journal_path = super::journal::journal_path_for(&active_path);
        super::journal::write_journal_async(&journal_path, &journal)
            .await
            .map_err(MemoryError::Io)?;
        Ok((journal_path, archive_pre))
    }

    /// Roll both halves back to their exact pre-operation snapshots and
    /// clear the journal (#1245). Attempts BOTH rewrites even when the
    /// first fails. Returns `true` only when disk matches the pre-images
    /// and the journal is gone; otherwise the journal is retained (and the
    /// archive's in-memory entries forced to the pre-image) so the next
    /// load replays the recovery deterministically. The caller restores
    /// the active in-memory snapshot itself.
    async fn rollback_two_file(
        &self,
        archive: &MemoryArchive,
        journal_path: &std::path::Path,
        active_pre: &[MemoryEntry],
        archive_pre: &[MemoryEntry],
    ) -> bool {
        let archive_res = archive.replace_all(archive_pre).await;
        let fp = self.file_path.lock().await.clone();
        let active_res = Self::write_all_async(&fp, active_pre).await;
        if archive_res.is_ok() && active_res.is_ok() {
            return match super::journal::clear_journal_async(journal_path).await {
                Ok(()) => true,
                Err(e) => {
                    error!(
                        "ERROR: two-file rollback landed but journal {} could not be cleared: {} \
                         — next load will replay the same pre-images (idempotent)",
                        journal_path.display(),
                        e
                    );
                    false
                }
            };
        }
        archive.force_entries(archive_pre.to_vec()).await;
        let archive_desc = match &archive_res {
            Ok(()) => "ok".to_string(),
            Err(e) => e.to_string(),
        };
        let active_desc = match &active_res {
            Ok(()) => "ok".to_string(),
            Err(e) => e.to_string(),
        };
        error!(
            "ERROR: two-file rollback incomplete (archive: {}, active: {}); recovery journal \
             retained at {} — the next load will restore both files to the pre-operation state",
            archive_desc,
            active_desc,
            journal_path.display()
        );
        false
    }

    /// Commit a two-file move by clearing its journal (#1245). Returns
    /// `false` when the clear failed: the disk already holds the moved
    /// state, so the caller rolls both halves back and reports failure —
    /// never a false success over a journal that would silently undo the
    /// operation at the next load.
    async fn finish_two_file(
        &self,
        archive: &MemoryArchive,
        journal_path: &std::path::Path,
        active_pre: &[MemoryEntry],
        archive_pre: &[MemoryEntry],
    ) -> bool {
        match super::journal::clear_journal_async(journal_path).await {
            Ok(()) => true,
            Err(e) => {
                error!(
                    "ERROR: two-file move committed on disk but journal {} could not be cleared: {} \
                     — rolling both halves back",
                    journal_path.display(),
                    e
                );
                self.rollback_two_file(archive, journal_path, active_pre, archive_pre)
                    .await;
                false
            }
        }
    }

    /// The error for a move whose rollback could not complete: names the
    /// retained journal so the operator (and the log) can find the durable
    /// recovery marker instead of a bare write failure (#1245).
    fn journal_retained_error(journal_path: &std::path::Path, cause: &str) -> MemoryError {
        MemoryError::Io(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!(
                "{cause}; recovery journal retained at {} — the next load will restore both \
                 memory files to the pre-operation state, so no entry is lost",
                journal_path.display()
            ),
        ))
    }

    /// Clear the journal after a move that failed BEFORE either half
    /// persisted (the archive write rolled itself back, active untouched):
    /// nothing to undo. A failed clear leaves the journal, whose pre-images
    /// equal the current disk state, so the next load's replay is a no-op
    /// rewrite — logged, never silent (#1245).
    async fn clear_journal_after_failed_move(journal_path: &std::path::Path) {
        if let Err(clear) = super::journal::clear_journal_async(journal_path).await {
            error!(
                "ERROR: could not clear two-file journal {} after failed move: {} \
                 — next load will replay the same pre-images (idempotent)",
                journal_path.display(),
                clear
            );
        }
    }

    fn parse_entries(content: &str, path: &std::path::Path) -> Vec<MemoryEntry> {
        let mut entries = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for (line_no, line) in content.lines().enumerate() {
            if line.trim().is_empty() {
                continue;
            }
            match serde_json::from_str::<MemoryEntry>(line) {
                Ok(mut e) => {
                    // Pre-temporal rows carry no topic_key: derive it from
                    // the structured source prefix in memory only — the
                    // file is not rewritten on load (#1361).
                    super::temporal::normalize_loaded_entry(&mut e);
                    // Order-preserving dedup: an exact-content duplicate (e.g.
                    // from the pre-store MemoryTool that appended blindly)
                    // renders twice in every prompt; keep the first occurrence.
                    if !seen.insert(e.content.clone()) {
                        warn!(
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
                    warn!(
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

    fn read_file(path: &std::path::Path) -> std::io::Result<Vec<MemoryEntry>> {
        let content = match std::fs::read_to_string(path) {
            Ok(c) => c,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(e),
        };
        Ok(Self::parse_entries(&content, path))
    }

    async fn read_file_async(path: &std::path::Path) -> std::io::Result<Vec<MemoryEntry>> {
        let content = match tokio::fs::read_to_string(path).await {
            Ok(c) => c,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(e),
        };
        Ok(Self::parse_entries(&content, path))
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
    ///
    /// # The policy on a degraded store
    ///
    /// **Operations that must FIND an entry refuse; blind appends are
    /// allowed.** The upserts have to locate an existing entry to update, and
    /// every whole-file rewrite would publish a snapshot that is not the
    /// operator's data — neither promise survives a store whose in-memory index
    /// cannot see what is on disk, so both refuse
    /// ([`Self::refuse_degraded_rewrite`]). A blind append is different: writing
    /// one more line never republishes the entries the failed load could not
    /// read, so `add` / [`Self::add_with_importance`] keep working and the
    /// memory added while degraded survives (#667).
    ///
    /// The cost of that exemption is exact-content dedup: an append cannot see
    /// a duplicate sitting on the unreadable disk, so it adds a second line and
    /// reports `created: true`. The duplicate is dropped at the next load, where
    /// `parse_entries` de-duplicates by content in file order.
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
    /// and an exact-content duplicate **already in this store** is idempotent —
    /// the existing entry is returned with `created: false` instead of being
    /// re-appended. On a degraded store the index cannot see the disk, so this
    /// dedup does not apply; the duplicate line is dropped at the next load.
    ///
    /// `importance` is clamped to `0.0..=1.0`; values above the default make a
    /// memory decay slower and rank higher in the budgeted prompt fragment.
    ///
    /// An append is allowed on a degraded store, unlike the dedup-promising
    /// upserts: writing one more line never republishes existing entries, so the
    /// file the failed load could not read is left as it is. [`Self::add`] states
    /// the rule once for the whole store.
    pub async fn add_with_importance(
        &self,
        content: String,
        category: MemoryCategory,
        source: String,
        importance: f64,
    ) -> Result<AddOutcome, MemoryError> {
        validate_memory_content(&content).map_err(|e| MemoryError::Rejected(e.to_string()))?;

        let entry = MemoryEntry::new(content, category, source, importance);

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
                // Roll back the in-memory push while still holding `_persist`
                // so a failed disk append never leaves a ghost entry (#750).
                let mut entries = self.entries.lock().await;
                if let Some(pos) = entries.iter().rposition(|x| x.id == entry.id) {
                    entries.remove(pos);
                }
                error!("ERROR: memory write failed for entry {}: {}", entry.id, e);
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
        validate_memory_content(&content).map_err(|e| MemoryError::Rejected(e.to_string()))?;

        // Dedup-promising, so it refuses while degraded (see [`Self::add`]): an
        // upsert has to *find* an existing entry to update, and the in-memory
        // index cannot see what is on disk — the "insert" would duplicate a
        // decision that is already there, and the update branch would rewrite the
        // whole file from that blind snapshot. The check sits inside the persist
        // critical section because a project switch can degrade the store while
        // this call waits for the lock (#667).
        let _persist = self.persist.lock().await;
        self.refuse_degraded_rewrite().await?;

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

            let prev_entry = existing.clone();
            existing.content = content;
            existing.importance = importance.clamp(0.0, 1.0);
            existing.last_recalled_at = Some(chrono::Utc::now().to_rfc3339());
            existing.recall_count = existing.recall_count.saturating_add(1);

            let updated_entry = existing.clone();
            let snapshot = entries.clone();
            drop(entries);

            let fp = self.file_path.lock().await.clone();
            if let Err(e) = Self::write_all_async(&fp, &snapshot).await {
                // Roll back the in-memory update while still holding `_persist` (#750).
                let mut entries = self.entries.lock().await;
                if let Some(slot) = entries.iter_mut().find(|x| x.id == prev_entry.id) {
                    *slot = prev_entry;
                }
                error!("ERROR: memory decision upsert rewrite failed: {}", e);
                return Err(e);
            }

            return Ok(AddOutcome {
                entry: updated_entry,
                created: false,
            });
        }

        let entry = MemoryEntry::new(
            content,
            MemoryCategory::Decision,
            source.to_string(),
            importance,
        );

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
                // Roll back the in-memory push while still holding `_persist` (#750).
                let mut entries = self.entries.lock().await;
                if let Some(pos) = entries.iter().rposition(|x| x.id == entry.id) {
                    entries.remove(pos);
                }
                error!(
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
        validate_memory_content(&content).map_err(|e| MemoryError::Rejected(e.to_string()))?;

        let source = format!("incident:{}", incident.dedup_key());
        // Same rule as `upsert_deliverable_decision`: dedup-promising, so it
        // refuses while degraded — the incident is keyed by `source`, and a blind
        // index cannot see whether that incident is already on disk — and the
        // check sits inside the persist critical section for the same reason
        // (#667).
        let _persist = self.persist.lock().await;
        self.refuse_degraded_rewrite().await?;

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

            // Snapshot the exact pre-upsert entry: a failed rewrite must not
            // leave the unpersisted update in the in-memory index (#1189).
            let prev_entry = existing.clone();
            existing.content = content;
            existing.importance = 0.85;
            existing.last_recalled_at = Some(chrono::Utc::now().to_rfc3339());
            existing.recall_count = existing.recall_count.saturating_add(1);

            let updated_entry = existing.clone();
            let snapshot = entries.clone();
            drop(entries);

            let fp = self.file_path.lock().await.clone();
            if let Err(e) = Self::write_all_async(&fp, &snapshot).await {
                let mut entries = self.entries.lock().await;
                if let Some(slot) = entries.iter_mut().find(|x| x.id == prev_entry.id) {
                    *slot = prev_entry;
                }
                error!("ERROR: memory incident upsert rewrite failed: {}", e);
                return Err(e);
            }

            return Ok(AddOutcome {
                entry: updated_entry,
                created: false,
            });
        }

        let entry = MemoryEntry::new(content, MemoryCategory::Fact, source, 0.85);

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
                // No ghost entry: the failed append must not leave an entry
                // that exists only in memory (#1189).
                let mut entries = self.entries.lock().await;
                if let Some(pos) = entries.iter().rposition(|x| x.id == entry.id) {
                    entries.remove(pos);
                }
                error!(
                    "ERROR: memory incident append failed for entry {}: {}",
                    entry.id, e
                );
                Err(e)
            }
        }
    }

    /// List all memories visible under the store's temporal config.
    ///
    /// With `memory.temporal_enabled` at its default `false` this is every
    /// entry, exactly as before bi-temporal fields existed. When enabled,
    /// temporally closed entries (`valid_until` in the past) are excluded;
    /// the `archived` flag is orthogonal and never affects this listing.
    /// This backs the memory-listing IPC, so the surface inherits the
    /// filter without a second implementation.
    pub async fn list(&self) -> Vec<MemoryEntry> {
        let entries = self.entries.lock().await.clone();
        super::temporal::filter_temporally_active(entries, self.decay_config().temporal_enabled)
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
        super::search::score_entries_with_temporal(
            &entries,
            query,
            category,
            incident_only,
            limit,
            self.decay_config().temporal_enabled,
        )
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
        // Inside the critical section: a delete is a whole-file rewrite of a
        // snapshot that is not the operator's data while degraded, and a project
        // switch can degrade the store while this call waits for the lock (#667).
        self.refuse_degraded_rewrite().await?;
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
            error!("ERROR: memory delete write failed: {}", e);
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
        // The most destructive rewrite in the store: refuse outright while
        // degraded rather than truncate the file a failed read could not see.
        // Checked under the lock, because a project switch can degrade the store
        // while this call waits for it.
        self.refuse_degraded_rewrite().await?;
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
        // Validity filtering is config-gated: disabled, `is_visible` is
        // exactly the pre-temporal `!archived` test (#1361).
        let now_iso = chrono::Utc::now().to_rfc3339();
        let candidates: Vec<&MemoryEntry> = entries
            .iter()
            .filter(|e| {
                super::temporal::is_visible(e, &now_iso, config.temporal_enabled)
                    && !e.content.trim().is_empty()
            })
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
    ///
    /// On a degraded store the recall is **dropped**: the boost is never applied
    /// to the in-memory entries and nothing is written (see [`Self::add`] for the
    /// policy).
    pub async fn record_recall(&self, ids: &[String], config: &DecayConfig) {
        // Persist lock held across mutation, snapshot AND write so the rewrite can
        // never clobber a concurrently appended entry or race with switch_project (#517).
        let _persist = self.persist.lock().await;
        // A recall persists a whole-file rewrite, and while degraded that snapshot
        // is not the operator's data. The recall is DROPPED — the boost never
        // reaches the entry, so the file stays byte-identical and no entry keeps a
        // ranking it would lose at the next load. Checked under the lock: a
        // project switch can degrade the store while this call waits for it (#667).
        if self.refuse_degraded_rewrite().await.is_err() {
            return;
        }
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
                // The generation counter only covers a project switch. Carry the
                // degraded marker into the task too: a switch that failed to read
                // the new project's file bumps the generation AND degrades the
                // store, but a future caller could degrade it without bumping, and
                // this write must then still refuse (#667 review).
                let degraded = Arc::clone(&self.degraded);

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
                    // Same reason, re-read at fire time: what was a clean store
                    // when this write was scheduled may be degraded now, and the
                    // snapshot is then untrustworthy. Today this is defence in
                    // depth and unreachable — `switch_project` is the only runtime
                    // path that sets the marker and it bumps `recall_generation`
                    // first, so the check above always fires — which is also why
                    // no test can fail on its removal.
                    if degraded.lock().unwrap_or_else(|e| e.into_inner()).is_some() {
                        return;
                    }
                    let latest = entries.lock().await.clone();
                    let fp = file_path.lock().await.clone();
                    if let Err(e) = Self::write_all_async(&fp, &latest).await {
                        error!("ERROR: memory recall trailing persist failed: {}", e);
                    }
                    *last_write_clock.lock().await = Some(std::time::Instant::now());
                }));
                return;
            }
        }
        *last_write = Some(now);
        drop(last_write);

        let fp = self.file_path.lock().await.clone();
        if let Err(e) = Self::write_all_async(&fp, &snapshot).await {
            error!("ERROR: memory recall persist failed: {}", e);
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
    /// ArchiveResult with IDs of archived memories and cleanup count. A failed
    /// archive OR active-file rewrite rolls back both halves and returns an
    /// empty result — no unpersisted decay/archival is left behind (#1189).
    pub async fn archive_low_importance(
        &self,
        archive: &MemoryArchive,
        config: &DecayConfig,
    ) -> ArchiveResult {
        let _persist = self.persist.lock().await;
        // Archiving rewrites the active file after moving the entries into the
        // archive; on a degraded store the "active" half is a failed read's
        // emptiness, so both halves are refused and the caller gets the empty
        // `ArchiveResult::default()`. Checked under the lock: a project switch can
        // degrade the store while this call waits for it (#667).
        if self.refuse_degraded_rewrite().await.is_err() {
            return ArchiveResult::default();
        }
        let (to_archive, pre_archive, entries_snapshot) = {
            let mut entries = self.entries.lock().await;

            // Exact pre-archive state. `apply_decay` mutates importance AND the
            // `archived` flag, so the rollback below restores this verbatim
            // instead of appending the removed entries back — appending would
            // silently reorder the active store and leave the decay half-applied
            // (#667 review).
            let pre_archive = entries.clone();

            // Apply decay and find memories to archive
            let to_archive_ids = apply_decay(&mut entries, config);

            if to_archive_ids.is_empty() {
                // Decay already rewrote every `importance` in place. With no
                // entry to archive nothing is persisted, so restore the exact
                // pre-decay snapshot instead of leaving decay in memory only
                // (#1189).
                *entries = pre_archive;
                return ArchiveResult::default();
            }

            // Collect memories to archive
            let to_archive: Vec<MemoryEntry> = entries
                .iter()
                .filter(|e| to_archive_ids.contains(&e.id))
                .cloned()
                .collect();

            // Remove from active memory
            entries.retain(|e| !to_archive_ids.contains(&e.id));
            (to_archive, pre_archive, entries.clone())
        };

        // Journal both pre-images BEFORE either half moves (#1245): the
        // archive write below may persist a retention eviction, and only a
        // full pre-image rollback can bring evicted entries back — deleting
        // the new IDs (the old undo) silently lost them.
        let (journal_path, archive_pre) = match self
            .begin_two_file_journal(archive, "archive_low_importance", &pre_archive)
            .await
        {
            Ok(v) => v,
            Err(e) => {
                error!(
                    "ERROR: cannot write two-file journal for archive_low_importance: {} \
                     — aborting before any file moves",
                    e
                );
                *self.entries.lock().await = pre_archive;
                return ArchiveResult::default();
            }
        };

        // Persist archive FIRST; only remove from active store if archive succeeds (#667).
        let result = match archive.try_archive_memories(to_archive).await {
            Ok(r) => r,
            Err(e) => {
                error!(
                    "ERROR: archive write failed during archive_low_importance: {}",
                    e
                );
                *self.entries.lock().await = pre_archive;
                // The archive write rolled itself back and the active file
                // never moved: the journal has nothing to undo.
                Self::clear_journal_after_failed_move(&journal_path).await;
                return ArchiveResult::default();
            }
        };

        // Write updated memory file
        let fp = self.file_path.lock().await.clone();
        if let Err(e) = Self::write_all_async(&fp, &entries_snapshot).await {
            error!(
                "ERROR: memory file rewrite during archive_low_importance failed: {}",
                e
            );
            // The archive was already persisted (evictions included): roll
            // BOTH halves back to the journal pre-images. If that rollback
            // also fails, the journal stays for the next load (#1245).
            self.rollback_two_file(archive, &journal_path, &pre_archive, &archive_pre)
                .await;
            *self.entries.lock().await = pre_archive;
            return ArchiveResult::default();
        }

        if !self
            .finish_two_file(archive, &journal_path, &pre_archive, &archive_pre)
            .await
        {
            *self.entries.lock().await = pre_archive;
            return ArchiveResult::default();
        }

        info!(
            "Archived {} low-importance memories",
            result.archived_ids.len()
        );

        result
    }

    /// Archive a specific memory by ID.
    ///
    /// Moves the memory to the archive regardless of its importance score.
    /// The archive is written first; if either write fails, both halves are
    /// rolled back and the error is returned — never a false success (#1189).
    ///
    /// # Arguments
    /// * `id_prefix` - ID prefix of the memory to archive
    /// * `archive` - The MemoryArchive instance to use
    ///
    /// # Returns
    /// * `Ok(Some(entry))` — the memory was moved into the archive.
    /// * `Ok(None)` — no active entry matches `id_prefix`: the id is genuinely
    ///   absent, and the caller keeps its "not found" reply.
    /// * `Err(MemoryError::InvalidId(_))` — the prefix is too short or matches
    ///   more than one entry, exactly as `delete` reports it.
    /// * `Err(MemoryError::Degraded { .. })` — the last read of the file failed,
    ///   so the whole-file rewrite was refused and nothing was moved. This is NOT
    ///   "not found": the memory may be sitting in the file the store could not
    ///   read, and a caller that reported it missing would send the operator
    ///   looking for an entry that still exists (#667 review).
    pub async fn archive_by_id(
        &self,
        id_prefix: &str,
        archive: &MemoryArchive,
    ) -> Result<Option<MemoryEntry>, MemoryError> {
        let id_prefix = id_prefix.trim();
        if id_prefix.len() < 8 {
            warn!("archive_by_id rejected: prefix '{id_prefix}' is under 8 characters");
            return Err(MemoryError::InvalidId(
                "Memory ID prefix must be at least 8 characters".to_string(),
            ));
        }
        let _persist = self.persist.lock().await;
        // Same whole-file rewrite as `archive_low_importance`; nothing is moved
        // into the archive while the store is degraded. Checked under the lock: a
        // project switch can degrade the store while this call waits for it (#667).
        self.refuse_degraded_rewrite().await?;
        let (pre_write, memory, entries_snapshot) = {
            let entries = self.entries.lock().await;
            let matching_indices: Vec<usize> = entries
                .iter()
                .enumerate()
                .filter(|(_, e)| e.id.starts_with(id_prefix))
                .map(|(i, _)| i)
                .collect();
            if matching_indices.len() != 1 {
                if matching_indices.len() > 1 {
                    warn!(
                        "archive_by_id rejected: ambiguous prefix '{id_prefix}' matches {} entries",
                        matching_indices.len()
                    );
                    return Err(MemoryError::InvalidId(format!(
                        "Ambiguous memory ID '{}' matches {} entries",
                        id_prefix,
                        matching_indices.len()
                    )));
                }
                return Ok(None);
            }
            // Do NOT remove from active memory yet: persist the archive first
            // so a failed archive write cannot leave a ghost or a lost entry
            // (#1189). Snapshots are exact so rollback preserves order.
            let pos = matching_indices[0];
            let pre_write = entries.clone();
            let mut snapshot = entries.clone();
            let memory = snapshot.remove(pos);
            (pre_write, memory, snapshot)
        };

        // Journal both pre-images before the archive write moves anything
        // (#1245): if the active rewrite below fails AND the compensating
        // archive rollback fails too, the retained journal — not a log
        // line — is what reconciles the entry being in both halves.
        let (journal_path, archive_pre) = self
            .begin_two_file_journal(archive, "archive_by_id", &pre_write)
            .await
            .map_err(|e| {
                error!(
                    "ERROR: cannot write two-file journal for archive_by_id: {} \
                     — aborting before any file moves",
                    e
                );
                e
            })?;

        // Archive first — the entry stays active until that write succeeds.
        let archived = match archive.archive_memory(memory.clone()).await {
            Ok(entry) => entry,
            Err(e) => {
                error!("ERROR: archive write during archive_by_id failed: {e}");
                Self::clear_journal_after_failed_move(&journal_path).await;
                return Err(MemoryError::Io(e));
            }
        };

        // Only now remove from active memory and rewrite its file.
        {
            let mut entries = self.entries.lock().await;
            entries.retain(|e| e.id != memory.id);
        }
        let fp = self.file_path.lock().await.clone();
        if let Err(e) = Self::write_all_async(&fp, &entries_snapshot).await {
            error!(
                "ERROR: memory file rewrite during archive_by_id failed: {}",
                e
            );
            let cause = format!("memory file rewrite during archive_by_id failed: {e}");
            let rolled_back = self
                .rollback_two_file(archive, &journal_path, &pre_write, &archive_pre)
                .await;
            *self.entries.lock().await = pre_write;
            return Err(if rolled_back {
                e
            } else {
                Self::journal_retained_error(&journal_path, &cause)
            });
        }

        if !self
            .finish_two_file(archive, &journal_path, &pre_write, &archive_pre)
            .await
        {
            let cause = "two-file journal could not be cleared after archive_by_id committed";
            *self.entries.lock().await = pre_write;
            return Err(Self::journal_retained_error(&journal_path, cause));
        }

        info!("Manually archived memory {}", id_prefix);
        Ok(Some(archived))
    }

    /// Restore a memory from the archive.
    ///
    /// Removes the memory from the archive and adds it back to active memory.
    /// Resets the importance to default (0.5) to prevent immediate re-archival.
    /// A failed append rolls back both the active push and the archive removal
    /// and returns the error — never a false success (#1189). On a clean store
    /// the move is journaled first (#1245): if the append fails and the
    /// compensating archive rewrite fails too, the retained journal restores
    /// the entry from the archive at the next load instead of losing it from
    /// both halves. On a degraded store the active snapshot is a failed
    /// read's emptiness, so journaling it would republish that emptiness on
    /// recovery (#667) — the legacy append + compensating undo runs instead.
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
    ) -> Result<Option<MemoryEntry>, MemoryError> {
        // Hold the persist lock across the whole move: the journal and the
        // archive removal must not interleave with another two-file move.
        let _persist = self.persist.lock().await;
        let journaled = self.degraded_reason().await.is_none();

        // Peek (no mutation) so serialization and the journal both happen
        // before the archive removal moves anything.
        let Some(mut peeked) = archive.get_archived(id_prefix).await else {
            return Ok(None);
        };
        peeked.importance = DEFAULT_IMPORTANCE;
        peeked.archived = false;
        let line = serde_json::to_string(&peeked)?;

        let pre_write = { self.entries.lock().await.clone() };
        let (journal_path, archive_pre) = if journaled {
            match self
                .begin_two_file_journal(archive, "restore_from_archive", &pre_write)
                .await
            {
                Ok((path, archive_pre)) => (Some(path), archive_pre),
                Err(e) => {
                    error!(
                        "ERROR: cannot write two-file journal for restore_from_archive: {} \
                         — aborting before any file moves",
                        e
                    );
                    return Err(e);
                }
            }
        } else {
            (None, Vec::new())
        };

        // Restore from archive; a failed archive rewrite has already rolled
        // itself back and is surfaced to the caller.
        let mut memory = match archive.restore_memory(id_prefix).await {
            Ok(Some(entry)) => entry,
            Ok(None) => {
                if let Some(jp) = &journal_path {
                    Self::clear_journal_after_failed_move(jp).await;
                }
                return Ok(None);
            }
            Err(e) => {
                if let Some(jp) = &journal_path {
                    Self::clear_journal_after_failed_move(jp).await;
                }
                return Err(MemoryError::Io(e));
            }
        };
        let archived_importance = memory.importance;

        // Reset importance to prevent immediate re-archival
        memory.importance = DEFAULT_IMPORTANCE;
        memory.archived = false;

        // Add back to active memory
        {
            let mut entries = self.entries.lock().await;
            entries.push(memory.clone());
        }

        let fp = self.file_path.lock().await.clone();
        let write_res: Result<(), MemoryError> = async {
            use tokio::io::AsyncWriteExt;
            let mut f = tokio::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&fp)
                .await?;
            f.write_all(format!("{}\n", line).as_bytes()).await?;
            f.flush().await?;
            ensure_private_perms_async(&fp).await;
            Ok(())
        }
        .await;

        match write_res {
            Ok(()) => {
                if let Some(jp) = &journal_path {
                    if !self
                        .finish_two_file(archive, jp, &pre_write, &archive_pre)
                        .await
                    {
                        *self.entries.lock().await = pre_write;
                        return Err(Self::journal_retained_error(
                            jp,
                            "two-file journal could not be cleared after restore committed",
                        ));
                    }
                }
                info!("Restored memory {} from archive", id_prefix);
                Ok(Some(memory))
            }
            Err(e) => {
                // Undo the active push and put the entry back in the archive
                // so a failed append cannot lose it from either half (#1189).
                // Journaled: restore the exact archive pre-image; a failed
                // rollback leaves the journal for the next load (#1245).
                // Degraded legacy path: compensating append, as before.
                *self.entries.lock().await = pre_write.clone();
                if let Some(jp) = &journal_path {
                    let cause = format!("memory restore write failed: {e}");
                    let rolled_back = self
                        .rollback_two_file(archive, jp, &pre_write, &archive_pre)
                        .await;
                    if !rolled_back {
                        return Err(Self::journal_retained_error(jp, &cause));
                    }
                } else {
                    let mut undo = memory.clone();
                    undo.importance = archived_importance;
                    if let Err(undo_err) = archive.archive_memory(undo).await {
                        error!(
                            "ERROR: could not undo archive removal for {}: {undo_err}",
                            memory.id
                        );
                    }
                }
                error!("ERROR: memory restore write failed: {e}");
                Err(e)
            }
        }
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
        info!("Running memory maintenance...");

        // Archive low-importance memories
        let result = self.archive_low_importance(archive, config).await;

        // Run archive cleanup; a failed rewrite reports zero deletions rather
        // than claiming entries were permanently removed (#1189).
        let cleanup_count = match archive.cleanup().await {
            Ok(count) => count,
            Err(e) => {
                error!("ERROR: memory archive cleanup failed: {e}");
                0
            }
        };

        info!(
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
/// ([`days_since_anchor`]) so ranking and archival can't drift apart. Because
/// `apply_decay` advances that anchor after writing the decayed importance,
/// a maintained entry is not decayed a second time here (#1189).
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
#[path = "store_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "store_recall_tests.rs"]
mod recall_tests;

#[cfg(test)]
#[path = "store_concurrency_tests.rs"]
mod concurrency_tests;

#[cfg(test)]
#[path = "store_degraded_tests.rs"]
mod degraded_tests;

#[cfg(test)]
#[path = "store_degraded_rewrite_tests.rs"]
mod degraded_rewrite_tests;

#[cfg(test)]
#[path = "store_atomicity_tests.rs"]
mod atomicity_tests;

#[cfg(test)]
#[path = "store_temporal_tests.rs"]
mod temporal_tests;
