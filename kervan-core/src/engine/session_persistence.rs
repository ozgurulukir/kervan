//! Session persistence to disk (JSON files) for crash recovery.
//!
//! Each session's conversation state is persisted to `~/.kervan/sessions/<id>.json`
//! using atomic write (tmp + rename). A registry index file tracks all sessions.
//!
//! ## Storage Layout
//! ```text
//! ~/.kervan/sessions/
//! ├── registry.json          # session index (id/cwd/created_at/last_active)
//! ├── <session-id-1>.json    # single session full state (messages + metadata)
//! ├── <session-id-2>.json
//! └── archive/               # archived sessions (>7 days inactive)
//! ```

pub use super::session_dirs::{
    default_home_workspace_dir, default_home_workspace_dir_in, default_kervan_home_dir,
    default_sessions_dir,
};
use std::collections::HashSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use tracing::{error, warn};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::models::message::Message;

/// Age (in days) after which a session row leaves the registry index — the
/// documented default for `session_retention_days` (#805).
pub const DEFAULT_ARCHIVE_AGE_DAYS: u64 = 7;
/// Age (in days) after which an archived generation is deleted — the documented
/// default for `session_archive_max_days` (#810).
pub const DEFAULT_ARCHIVE_MAX_DAYS: u64 = 30;
pub const CURRENT_SCHEMA_VERSION: u32 = 1;
static TEMP_FILE_COUNTER: AtomicU64 = AtomicU64::new(1);
static PERSISTENCE_LOCK: OnceLock<Mutex<()>> = OnceLock::new();

/// Session IDs are used as filename components and must never contain path
/// separators or parent-directory components.
pub fn is_valid_session_id(session_id: &str) -> bool {
    !session_id.is_empty()
        && session_id.len() <= 128
        && session_id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
}

/// Build a path for a session artifact without accepting raw path components.
pub fn session_artifact_path(
    sessions_dir: &Path,
    session_id: &str,
    suffix: &str,
) -> io::Result<PathBuf> {
    validate_session_id(session_id)?;
    reject_symlinked_path_prefix(sessions_dir)?;
    if suffix.is_empty()
        || suffix.contains('/')
        || suffix.contains('\\')
        || suffix.chars().any(|character| character.is_control())
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "session artifact suffix contains invalid path characters",
        ));
    }
    let path = sessions_dir.join(format!("{}.{}", session_id, suffix));
    reject_existing_symlink(&path)?;
    Ok(path)
}

/// Build a directory path for session-scoped artifacts after validation.
pub fn session_directory_path(sessions_dir: &Path, session_id: &str) -> io::Result<PathBuf> {
    validate_session_id(session_id)?;
    reject_symlinked_path_prefix(sessions_dir)?;
    let path = sessions_dir.join(session_id);
    reject_existing_symlink(&path)?;
    Ok(path)
}

fn reject_symlinked_path_prefix(path: &Path) -> io::Result<()> {
    // The empty path is the cross-module "no state root" sentinel (#669).
    // Refuse it here so no `join("registry.json")` can turn a caller's
    // `unwrap_or_default()` into a cwd-relative write.
    if path.as_os_str().is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "no state root (KERVAN_HOME / HOME): session storage is disabled",
        ));
    }
    let mut current = Some(path);
    while let Some(candidate) = current {
        if let Ok(metadata) = fs::symlink_metadata(candidate) {
            if metadata.file_type().is_symlink() {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "session storage path contains a symbolic link",
                ));
            }
        }
        let parent = candidate.parent();
        if parent == Some(candidate) {
            break;
        }
        current = parent;
    }
    Ok(())
}

fn reject_existing_symlink(path: &Path) -> io::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_symlink() => Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "session storage target is a symbolic link",
        )),
        Ok(_) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

pub(crate) fn persistence_lock() -> &'static Mutex<()> {
    PERSISTENCE_LOCK.get_or_init(|| Mutex::new(()))
}

fn default_schema_version() -> u32 {
    CURRENT_SCHEMA_VERSION
}

/// Type of session in the registry index.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum SessionType {
    #[default]
    User,
    TeamAgent,
    Home,
}

impl std::fmt::Display for SessionType {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::User => write!(f, "user"),
            Self::TeamAgent => write!(f, "team_agent"),
            Self::Home => write!(f, "home"),
        }
    }
}

fn default_session_type() -> SessionType {
    SessionType::User
}

/// One entry in the registry index.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RegistryEntry {
    pub session_id: String,
    pub cwd: String,
    pub created_at: String,
    pub last_active: String,
    #[serde(default = "default_session_type")]
    pub session_type: SessionType,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_id: Option<String>,
}

/// The full registry index (serialized as registry.json).
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct SessionRegistryIndex {
    pub sessions: Vec<RegistryEntry>,
}

impl SessionRegistryIndex {
    /// Return user-visible sessions (`SessionType::User` and `SessionType::Home`).
    /// Ephemeral `TeamAgent` sessions are filtered out from default listings.
    pub fn list_sessions(&self) -> Vec<&RegistryEntry> {
        self.sessions
            .iter()
            .filter(|e| matches!(e.session_type, SessionType::User | SessionType::Home))
            .collect()
    }

    /// Return all sessions regardless of type.
    pub fn list_all_sessions(&self) -> Vec<&RegistryEntry> {
        self.sessions.iter().collect()
    }

    /// Return sub-agent sessions belonging to a specific team.
    pub fn list_team_agent_sessions(&self, team_id: &str) -> Vec<&RegistryEntry> {
        self.sessions
            .iter()
            .filter(|e| {
                e.session_type == SessionType::TeamAgent
                    && (e.parent_id.as_deref() == Some(team_id)
                        || e.session_id.starts_with(&format!("team-{}-", team_id)))
            })
            .collect()
    }
}

/// The persisted state of a single session.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PersistedSession {
    /// Snapshot schema version. Missing legacy values are treated as version 1.
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    pub session_id: String,
    pub cwd: String,
    pub model: String,
    pub created_at: String,
    pub last_active: String,
    pub messages: Vec<Message>,
    /// Session memory summary text (if available).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub memory_summary: Option<String>,
    #[serde(default = "default_session_type")]
    pub session_type: SessionType,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_id: Option<String>,
}

/// Ensure a directory exists, creating it (and parents) if needed.
fn ensure_dir(dir: &Path) -> io::Result<()> {
    reject_symlinked_path_prefix(dir)?;
    fs::create_dir_all(dir)?;
    crate::platform::perms::secure_dir(dir)
}

/// Ensure the session storage directory exists without following symlinks.
pub fn ensure_session_storage_dir(dir: &Path) -> io::Result<()> {
    // `create_dir_all("")` succeeds, which is exactly how a coalesced `None`
    // used to look like a real directory (#669).
    if dir.as_os_str().is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "no state root (KERVAN_HOME / HOME): session storage is disabled",
        ));
    }
    ensure_dir(dir)
}

fn secure_file(path: &Path) -> io::Result<()> {
    reject_existing_symlink(path)?;
    crate::platform::perms::secure_file(path)
}

/// Atomically write content to a file.
///
/// Writes to a unique sibling temp file first, then renames to `<path>`.
/// This prevents corruption if the process is killed mid-write.
/// The rename is atomic on the same filesystem (POSIX guarantee).
pub fn atomic_write(path: &Path, content: &str) -> io::Result<()> {
    reject_symlinked_path_prefix(path)?;
    reject_existing_symlink(path)?;
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    if parent == Path::new(".") {
        fs::create_dir_all(parent)?;
    } else {
        ensure_dir(parent)?;
    }
    let suffix = TEMP_FILE_COUNTER.fetch_add(1, Ordering::Relaxed);
    let tmp = path.with_extension(format!("tmp.{}.{}", std::process::id(), suffix));
    let result = (|| {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)?;
        use std::io::Write;
        file.write_all(content.as_bytes())?;
        crate::platform::perms::secure_file(&tmp)?;
        file.sync_all()?;
        fs::rename(&tmp, path)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

/// Path for a session's JSON state file.
fn session_file_path(sessions_dir: &Path, session_id: &str) -> io::Result<PathBuf> {
    session_artifact_path(sessions_dir, session_id, "json")
}

/// Path for the registry index file.
fn registry_file_path(sessions_dir: &Path) -> io::Result<PathBuf> {
    reject_symlinked_path_prefix(sessions_dir)?;
    let path = sessions_dir.join("registry.json");
    reject_existing_symlink(&path)?;
    Ok(path)
}

/// Path for the archive subdirectory. Public so the retention pass can prune
/// archived generations without re-deriving the layout (#810).
pub fn archive_dir(sessions_dir: &Path) -> PathBuf {
    sessions_dir.join("archive")
}

/// True when an archived generation of `session_id` still holds a snapshot.
/// Generations use `<id>.<n>` stems (see `free_archive_stem`); symlinks are
/// ignored so an archive entry cannot steer a caller onto another path.
fn archived_session_exists(sessions_dir: &Path, session_id: &str) -> bool {
    let Ok(read_dir) = fs::read_dir(archive_dir(sessions_dir)) else {
        return false;
    };
    read_dir.flatten().any(|entry| {
        entry.file_type().is_ok_and(|kind| !kind.is_symlink())
            && archived_stem_matches(&entry.file_name(), session_id)
    })
}

fn archived_stem_matches(file_name: &std::ffi::OsStr, session_id: &str) -> bool {
    let Some(name) = file_name.to_str() else {
        return false;
    };
    let prefix = format!("{session_id}.");
    for suffix in [".json", ".jsonl"] {
        let Some(stem) = name.strip_suffix(suffix) else {
            continue;
        };
        if stem == session_id {
            return true;
        }
        if let Some(generation) = stem.strip_prefix(&prefix) {
            if !generation.is_empty() && generation.bytes().all(|byte| byte.is_ascii_digit()) {
                return true;
            }
        }
    }
    false
}

/// Count distinct archived session generations (base ids and `<id>.<n>`) for
/// future operator reporting. Read-only: never creates a directory or follows
/// a symlink.
pub fn archived_session_count(sessions_dir: &Path) -> usize {
    let Ok(read_dir) = fs::read_dir(archive_dir(sessions_dir)) else {
        return 0;
    };
    let mut ids = HashSet::new();
    for entry in read_dir.flatten() {
        if entry.file_type().is_ok_and(|kind| kind.is_symlink()) {
            continue;
        }
        let Some(name) = entry.file_name().to_str().map(str::to_string) else {
            continue;
        };
        // Longest suffix first so a `.baseline.json` counts as part of its
        // generation rather than as a separate `*.baseline` id (#810).
        for suffix in [".baseline.json", ".memory.md", ".jsonl", ".json"] {
            if let Some(stem) = name.strip_suffix(suffix) {
                ids.insert(stem.to_string());
                break;
            }
        }
    }
    ids.len()
}

// ── Registry Index Operations ──

/// Load the registry index from disk. Returns empty if missing.
pub fn load_registry(sessions_dir: &Path) -> SessionRegistryIndex {
    let _guard = persistence_lock().lock().unwrap_or_else(|e| e.into_inner());
    load_registry_unlocked(sessions_dir)
}

fn load_registry_unlocked(sessions_dir: &Path) -> SessionRegistryIndex {
    let path = match registry_file_path(sessions_dir) {
        Ok(path) => path,
        Err(error) => {
            warn!(
                "[session-persist] WARNING: rejected registry storage path: {}",
                error
            );
            return SessionRegistryIndex::default();
        }
    };
    match fs::read_to_string(&path) {
        Ok(content) => {
            if let Err(error) = secure_file(&path) {
                warn!(
                    "[session-persist] WARNING: failed to secure {}: {}",
                    path.display(),
                    error
                );
            }
            match serde_json::from_str::<SessionRegistryIndex>(&content) {
                Ok(index) => SessionRegistryIndex {
                    sessions: index
                        .sessions
                        .into_iter()
                        .filter(|entry| is_valid_session_id(&entry.session_id))
                        .collect(),
                },
                Err(e) => {
                    let suffix = TEMP_FILE_COUNTER.fetch_add(1, Ordering::Relaxed);
                    let backup = sessions_dir.join(format!("registry.json.corrupt.{}", suffix));
                    let preserved = match fs::rename(&path, &backup) {
                        Ok(()) => {
                            warn!(
                                concat!(
                                    "[session-persist] WARNING: registry.json corrupted: {}. ",
                                    "Moved it to {} and rebuilding from session snapshots."
                                ),
                                e,
                                backup.display()
                            );
                            true
                        }
                        Err(rename_error) => {
                            warn!(
                                concat!(
                                "[session-persist] WARNING: registry.json corrupted: {}. ",
                                "Could not preserve it ({}); rebuilding from session snapshots."
                            ),
                                e, rename_error
                            );
                            false
                        }
                    };
                    let rebuilt = rebuild_registry(sessions_dir);
                    if preserved {
                        if let Err(error) = save_registry_unlocked(sessions_dir, &rebuilt) {
                            warn!(
                                "[session-persist] WARNING: failed to save rebuilt registry: {}",
                                error
                            );
                        }
                    }
                    rebuilt
                }
            }
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => SessionRegistryIndex::default(),
        Err(error) => {
            warn!(
                "[session-persist] WARNING: failed to read {}: {}",
                path.display(),
                error
            );
            SessionRegistryIndex::default()
        }
    }
}

fn rebuild_registry(sessions_dir: &Path) -> SessionRegistryIndex {
    let mut sessions = fs::read_dir(sessions_dir)
        .ok()
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let path = entry.path();
            if path.extension().and_then(|ext| ext.to_str()) != Some("json")
                || path.file_name().and_then(|name| name.to_str()) == Some("registry.json")
            {
                return None;
            }
            let expected_id = path.file_stem()?.to_str()?.to_string();
            reject_existing_symlink(&path).ok()?;
            let content = fs::read_to_string(path).ok()?;
            let state = serde_json::from_str::<PersistedSession>(&content).ok()?;
            (state.session_id == expected_id
                && state.schema_version == CURRENT_SCHEMA_VERSION
                && is_valid_session_id(&state.session_id))
            .then_some(state)
        })
        .map(|state| RegistryEntry {
            session_id: state.session_id,
            cwd: state.cwd,
            created_at: state.created_at,
            last_active: state.last_active,
            session_type: state.session_type,
            parent_id: state.parent_id,
        })
        .collect::<Vec<_>>();
    sessions.sort_by(|left, right| left.session_id.cmp(&right.session_id));
    SessionRegistryIndex { sessions }
}

/// Save the registry index to disk (atomic write).
pub fn save_registry(sessions_dir: &Path, index: &SessionRegistryIndex) -> io::Result<()> {
    let _guard = persistence_lock().lock().unwrap_or_else(|e| e.into_inner());
    save_registry_unlocked(sessions_dir, index)
}

fn save_registry_unlocked(sessions_dir: &Path, index: &SessionRegistryIndex) -> io::Result<()> {
    ensure_dir(sessions_dir)?;
    let path = registry_file_path(sessions_dir)?;
    let json = serde_json::to_string_pretty(index)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    atomic_write(&path, &json)
}

/// Update or insert a registry entry, then persist the index.
pub fn upsert_registry_entry(
    sessions_dir: &Path,
    session_id: &str,
    cwd: &str,
    created_at: &str,
    last_active: &str,
) -> io::Result<()> {
    validate_session_id(session_id)?;
    let _guard = persistence_lock().lock().unwrap_or_else(|e| e.into_inner());
    upsert_registry_entry_unlocked(
        sessions_dir,
        session_id,
        cwd,
        created_at,
        last_active,
        None,
        None,
    )
}

/// Update or insert a registry entry with explicit session type and parent ID.
pub fn upsert_registry_entry_with_type(
    sessions_dir: &Path,
    session_id: &str,
    cwd: &str,
    created_at: &str,
    last_active: &str,
    session_type: SessionType,
    parent_id: Option<String>,
) -> io::Result<()> {
    validate_session_id(session_id)?;
    let _guard = persistence_lock().lock().unwrap_or_else(|e| e.into_inner());
    upsert_registry_entry_unlocked(
        sessions_dir,
        session_id,
        cwd,
        created_at,
        last_active,
        Some(session_type),
        parent_id,
    )
}

fn upsert_registry_entry_unlocked(
    sessions_dir: &Path,
    session_id: &str,
    cwd: &str,
    created_at: &str,
    last_active: &str,
    session_type: Option<SessionType>,
    parent_id: Option<String>,
) -> io::Result<()> {
    ensure_dir(sessions_dir)?;
    let mut index = load_registry_unlocked(sessions_dir);
    let now = last_active.to_string();

    if let Some(entry) = index
        .sessions
        .iter_mut()
        .find(|e| e.session_id == session_id)
    {
        entry.cwd = cwd.to_string();
        entry.last_active = now;
        if let Some(st) = session_type {
            entry.session_type = st;
        }
        if parent_id.is_some() {
            entry.parent_id = parent_id;
        }
    } else {
        index.sessions.push(RegistryEntry {
            session_id: session_id.to_string(),
            cwd: cwd.to_string(),
            created_at: created_at.to_string(),
            last_active: now,
            session_type: session_type.unwrap_or(SessionType::User),
            parent_id,
        });
    }

    save_registry_unlocked(sessions_dir, &index)
}

// ── Session State Persistence ──

/// Persist a session's full state to disk (atomic write).
///
/// Serializes messages + metadata to `<session_id>.json`.
/// Also updates the registry index's `last_active`.
pub fn persist_session_state(sessions_dir: &Path, state: &PersistedSession) -> io::Result<()> {
    validate_session_id(&state.session_id)?;
    let _guard = persistence_lock().lock().unwrap_or_else(|e| e.into_inner());
    ensure_dir(sessions_dir)?;

    // 1. Write the session state file
    let path = session_file_path(sessions_dir, &state.session_id)?;
    let json = serde_json::to_string_pretty(state)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    atomic_write(&path, &json)?;

    // 2. Update registry index
    if let Err(error) = upsert_registry_entry_unlocked(
        sessions_dir,
        &state.session_id,
        &state.cwd,
        &state.created_at,
        &state.last_active,
        Some(state.session_type),
        state.parent_id.clone(),
    ) {
        return Err(io::Error::new(
            error.kind(),
            format!(
                "snapshot for session {} persisted, but registry update failed: {}. To recover, retry persistence and inspect the sessions directory.",
                state.session_id, error
            ),
        ));
    }

    Ok(())
}

/// Why a session snapshot could not be loaded, when the reason is actionable.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SessionLoadError {
    /// The live snapshot is gone but an archived generation still holds it.
    /// Callers must surface this instead of silently creating an empty session.
    Archived { id: String },
    /// The blocking load task failed; nothing can be concluded about the row.
    Unavailable { detail: String },
}

impl std::fmt::Display for SessionLoadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Archived { id } => write!(
                f,
                "session {id} is archived, not missing: its snapshot is under the archive directory"
            ),
            Self::Unavailable { detail } => write!(f, "session load failed: {detail}"),
        }
    }
}

impl std::error::Error for SessionLoadError {}

/// Load a session's persisted state from disk.
///
/// Returns `None` if the file doesn't exist.
/// Logs a warning and returns `None` if the file is corrupted. An archived row
/// is never silently treated as a fresh session: the warning names the archive,
/// and [`load_session_state_checked`] gives callers a typed result to surface.
pub fn load_session_state(sessions_dir: &Path, session_id: &str) -> Option<PersistedSession> {
    let state = load_session_state_inner(sessions_dir, session_id);
    if state.is_none() && archived_session_exists(sessions_dir, session_id) {
        warn!(
            "[session-persist] WARNING: session {session_id} is archived, not missing: snapshot is under {}; use load_session_state_checked to surface this to the caller",
            archive_dir(sessions_dir).display()
        );
    }
    state
}

/// Typed counterpart to [`load_session_state`]: `Ok(None)` means genuinely no
/// snapshot, `Err(SessionLoadError::Archived { .. })` means the row was moved to
/// `archive/` and a caller that creates a fresh session would lose history.
pub fn load_session_state_checked(
    sessions_dir: &Path,
    session_id: &str,
) -> Result<Option<PersistedSession>, SessionLoadError> {
    if let Some(state) = load_session_state_inner(sessions_dir, session_id) {
        return Ok(Some(state));
    }
    if archived_session_exists(sessions_dir, session_id) {
        return Err(SessionLoadError::Archived {
            id: session_id.to_string(),
        });
    }
    Ok(None)
}

fn load_session_state_inner(sessions_dir: &Path, session_id: &str) -> Option<PersistedSession> {
    if !is_valid_session_id(session_id) {
        warn!("[session-persist] WARNING: rejected invalid session ID during load");
        return None;
    }
    let path = session_file_path(sessions_dir, session_id).ok()?;
    match fs::read_to_string(&path) {
        Ok(content) => {
            if let Err(error) = secure_file(&path) {
                warn!(
                    "[session-persist] WARNING: failed to secure {}: {}",
                    path.display(),
                    error
                );
            }
            match serde_json::from_str::<PersistedSession>(&content) {
                Ok(state) if state.session_id == session_id => Some(state),
                Ok(_) => {
                    warn!(
                        "[session-persist] WARNING: session {} snapshot ID does not match its filename",
                        session_id
                    );
                    None
                }
                Err(e) => {
                    warn!(
                        "[session-persist] WARNING: session {} state corrupted: {}. Skipping.",
                        session_id, e
                    );
                    None
                }
            }
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => {
            warn!(
                "[session-persist] WARNING: failed to read session {} at {}: {}",
                session_id,
                path.display(),
                error
            );
            None
        }
    }
}

/// Copy a trusted legacy session snapshot to a new normalized session key.
/// The legacy file is retained until a later cleanup so migration cannot lose data.
pub fn migrate_legacy_session(
    sessions_dir: &Path,
    legacy_id: &str,
    new_id: &str,
    expected_cwd: &str,
) -> io::Result<bool> {
    validate_session_id(legacy_id)?;
    validate_session_id(new_id)?;
    if legacy_id == new_id || load_session_state(sessions_dir, new_id).is_some() {
        return Ok(false);
    }
    let Some(mut state) = load_session_state(sessions_dir, legacy_id) else {
        return Ok(false);
    };
    if state.cwd != expected_cwd {
        return Ok(false);
    }
    let source_dir = session_directory_path(sessions_dir, legacy_id)?;
    if source_dir.is_dir() {
        validate_directory_tree(&source_dir)?;
    }
    let target_dir = session_directory_path(sessions_dir, new_id)?;
    for suffix in ["jsonl", "memory.md", "baseline.json"] {
        session_artifact_path(sessions_dir, legacy_id, suffix)?;
        session_artifact_path(sessions_dir, new_id, suffix)?;
    }
    state.session_id = new_id.to_string();
    persist_session_state(sessions_dir, &state)?;

    for suffix in ["jsonl", "memory.md", "baseline.json"] {
        let source = session_artifact_path(sessions_dir, legacy_id, suffix)?;
        let target = session_artifact_path(sessions_dir, new_id, suffix)?;
        if source.exists() && !target.exists() {
            fs::copy(source, &target)?;
            secure_file(&target)?;
        }
    }
    if source_dir.is_dir() && !target_dir.exists() {
        copy_directory(&source_dir, &target_dir)?;
    }
    let mut registry = load_registry(sessions_dir);
    if registry
        .sessions
        .iter()
        .any(|entry| entry.session_id == legacy_id)
    {
        registry
            .sessions
            .retain(|entry| entry.session_id != legacy_id);
        save_registry(sessions_dir, &registry)?;
    }
    Ok(true)
}

fn validate_directory_tree(path: &Path) -> io::Result<()> {
    for entry in fs::read_dir(path)? {
        let entry = entry?;
        let file_type = entry.file_type()?;
        if file_type.is_symlink() {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "legacy session artifact contains a symbolic link",
            ));
        }
        if file_type.is_dir() {
            validate_directory_tree(&entry.path())?;
        }
    }
    Ok(())
}

fn copy_directory(source: &Path, target: &Path) -> io::Result<()> {
    ensure_dir(target)?;
    for entry in fs::read_dir(source)? {
        let entry = entry?;
        let destination = target.join(entry.file_name());
        let file_type = entry.file_type()?;
        if file_type.is_symlink() {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "legacy session artifact contains a symbolic link",
            ));
        }
        if file_type.is_dir() {
            copy_directory(&entry.path(), &destination)?;
        } else if !destination.exists() {
            fs::copy(entry.path(), &destination)?;
            secure_file(&destination)?;
        }
    }
    Ok(())
}

// ── Archive Stale Sessions ──

fn parse_timestamp(value: &str) -> Option<DateTime<Utc>> {
    value.parse::<DateTime<Utc>>().ok().or_else(|| {
        chrono::NaiveDateTime::parse_from_str(value, "%Y-%m-%dT%H:%M:%S%.fZ")
            .ok()
            .map(|ndt| DateTime::<Utc>::from_naive_utc_and_offset(ndt, Utc))
    })
}

fn file_mtime(path: &Path) -> Option<DateTime<Utc>> {
    let modified = fs::metadata(path).ok()?.modified().ok()?;
    Some(DateTime::<Utc>::from(modified))
}

/// Resolve a registry entry's activity time: `last_active`, then `created_at`,
/// then the transcript's mtime. An unparseable timestamp must not exempt the
/// row from retention forever (#562).
fn resolve_last_active(entry: &RegistryEntry, sessions_dir: &Path) -> Option<DateTime<Utc>> {
    if let Some(dt) = parse_timestamp(&entry.last_active) {
        return Some(dt);
    }
    warn!(
        "[session-persist] WARNING: unparseable last_active '{}' for session {}; trying created_at",
        entry.last_active, entry.session_id
    );
    if let Some(dt) = parse_timestamp(&entry.created_at) {
        return Some(dt);
    }
    warn!(
        "[session-persist] WARNING: unparseable created_at '{}' for session {}; trying file mtime",
        entry.created_at, entry.session_id
    );
    // Every artifact of the footprint, not just the two the snapshot uses: a
    // row can legitimately have only `<id>.memory.md` or a tool-results
    // directory left, and dating it by nothing would both exempt it from
    // retention and let the next session with the same id inherit that state.
    for candidate in [
        session_artifact_path(sessions_dir, &entry.session_id, "jsonl").ok(),
        session_file_path(sessions_dir, &entry.session_id).ok(),
        session_artifact_path(sessions_dir, &entry.session_id, "memory.md").ok(),
        session_artifact_path(sessions_dir, &entry.session_id, "baseline.json").ok(),
        session_directory_path(sessions_dir, &entry.session_id).ok(),
    ]
    .into_iter()
    .flatten()
    {
        if let Some(modified) = file_mtime(&candidate) {
            return Some(modified);
        }
    }
    None
}

/// True when any part of a session's footprint exists on disk. The row must go
/// through the archive move in that case: dropping the row alone would leave
/// memory/baseline/tool-results files behind for the next session with the same
/// id to inherit (#805).
fn has_session_footprint(sessions_dir: &Path, session_id: &str) -> bool {
    [
        session_file_path(sessions_dir, session_id).ok(),
        session_artifact_path(sessions_dir, session_id, "jsonl").ok(),
        session_artifact_path(sessions_dir, session_id, "memory.md").ok(),
        session_artifact_path(sessions_dir, session_id, "baseline.json").ok(),
        session_directory_path(sessions_dir, session_id).ok(),
    ]
    .into_iter()
    .flatten()
    .any(|path| path.exists())
}

/// Archive stale `*.jsonl` transcripts that have no registry row ("orphans"),
/// using the file's mtime as the activity timestamp (#562). Returns the
/// archived ids and their moves so the caller can roll them back atomically.
/// `keep` (the caller's live set) wins over age here too: losing the index row
/// of an open session must not take its transcript with it (#805).
fn archive_orphan_transcripts(
    sessions_dir: &Path,
    archive: &Path,
    registry_ids: &HashSet<String>,
    keep: &HashSet<String>,
    max_age_days: i64,
    now: DateTime<Utc>,
) -> (Vec<String>, Vec<(PathBuf, PathBuf)>) {
    let mut archived = Vec::new();
    let mut moved_artifacts = Vec::new();
    let Ok(read_dir) = fs::read_dir(sessions_dir) else {
        return (archived, moved_artifacts);
    };
    // Collect first: archiving renames files out of the directory we walk.
    let paths: Vec<PathBuf> = read_dir.flatten().map(|entry| entry.path()).collect();
    for path in paths {
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let Some(session_id) = name.strip_suffix(".jsonl") else {
            continue;
        };
        if registry_ids.contains(session_id)
            || keep.contains(session_id)
            || !is_valid_session_id(session_id)
        {
            continue;
        }
        let Some(modified) = file_mtime(&path) else {
            continue;
        };
        if now.signed_duration_since(modified).num_days() <= max_age_days {
            continue;
        }
        match archive_session_artifacts(sessions_dir, archive, session_id) {
            Ok(mut moved) => {
                archived.push(session_id.to_string());
                moved_artifacts.append(&mut moved);
            }
            Err(error) => warn!(
                "[session-persist] WARNING: failed to archive orphan session {session_id}: {error}"
            ),
        }
    }
    (archived, moved_artifacts)
}

/// Open the cross-session index that sits beside the sessions directory.
/// Never creates a database: a missing index has nothing to prune, and
/// falling back to the default path would touch the real `~/.kervan` from
/// tests using an injected sessions dir.
fn open_cross_session_db(
    sessions_dir: &Path,
) -> Option<crate::engine::cross_session_db::CrossSessionDb> {
    let db_path = sessions_dir.parent()?.join("cross_session.db");
    if !db_path.exists() {
        return None;
    }
    match crate::engine::cross_session_db::CrossSessionDb::with_path(&db_path) {
        Ok(db) => Some(db),
        Err(e) => {
            warn!("[session-persist] WARNING: could not open cross-session index: {e}");
            None
        }
    }
}

/// Best-effort prune of archived sessions from the cross-session index (#562).
fn prune_cross_session_index(sessions_dir: &Path, session_ids: &[String]) {
    if session_ids.is_empty() {
        return;
    }
    let Some(db) = open_cross_session_db(sessions_dir) else {
        return;
    };
    for id in session_ids {
        if let Err(e) = db.delete_session(id) {
            warn!("[session-persist] WARNING: could not prune cross-session records for {id}: {e}");
        }
    }
}

/// Archive stale sessions, never touching a session named in `keep`.
///
/// `keep` is the caller's live set: sessions this process holds in memory —
/// idle, with attached clients, or mid-turn. An age check alone is not enough,
/// because a restored row can look stale while its session is open (a clock
/// that moved backwards, or a row whose `last_active` was never rewritten).
/// The file walk therefore honours `keep` for registry rows *and* for orphan
/// transcripts: a live session whose index row is already gone must not lose
/// its transcript either.
pub fn archive_stale_sessions_keeping(
    sessions_dir: &Path,
    max_age_days: u64,
    keep: &HashSet<String>,
) -> io::Result<Vec<String>> {
    if sessions_dir.as_os_str().is_empty() {
        // No state root: nothing to archive, and certainly no `./archive` (#669).
        return Ok(Vec::new());
    }
    let _guard = persistence_lock().lock().unwrap_or_else(|e| e.into_inner());
    archive_stale_sessions_unlocked(sessions_dir, max_age_days, keep)
}

fn archive_stale_sessions_unlocked(
    sessions_dir: &Path,
    max_age_days: u64,
    keep: &HashSet<String>,
) -> io::Result<Vec<String>> {
    let index = load_registry_unlocked(sessions_dir);
    let now = Utc::now();
    let archive = archive_dir(sessions_dir);
    // `u64 as i64` maps a huge window to a negative one, which would archive
    // every row. Callers clamp, but the archiver must not be a footgun for the
    // next caller either (#805).
    let max_age_days = i64::try_from(max_age_days).unwrap_or(i64::MAX);
    let mut archived = Vec::new();
    let mut moved_artifacts = Vec::new();

    for entry in &index.sessions {
        if !is_valid_session_id(&entry.session_id) {
            warn!("[session-persist] WARNING: skipped invalid session ID during archive");
            continue;
        }
        if keep.contains(&entry.session_id) {
            // Live in this process: age is not evidence of absence.
            continue;
        }
        // last_active → created_at → file mtime; a bad row must not be exempt (#562).
        let Some(last_active) = resolve_last_active(entry, sessions_dir) else {
            // Nothing parseable and no artifact to date: the row describes a
            // session with no state on disk. Drop it; leaving it in the index
            // would exempt it from retention forever.
            archived.push(entry.session_id.clone());
            continue;
        };

        let age = now.signed_duration_since(last_active);
        if age.num_days() > max_age_days {
            if let Err(error) = session_file_path(sessions_dir, &entry.session_id) {
                warn!(
                    "[session-persist] WARNING: rejected session {} during archive: {}",
                    entry.session_id, error
                );
                continue;
            }
            if has_session_footprint(sessions_dir, &entry.session_id) {
                match archive_session_artifacts(sessions_dir, &archive, &entry.session_id) {
                    Ok(mut moved) => {
                        moved_artifacts.append(&mut moved);
                        archived.push(entry.session_id.clone());
                    }
                    Err(error) => warn!(
                        "[session-persist] WARNING: failed to archive session {}: {}",
                        entry.session_id, error
                    ),
                }
            } else {
                archived.push(entry.session_id.clone());
            }
        }
    }

    // Transcripts with no registry row are otherwise never archived (#562).
    let registry_ids: HashSet<String> = index
        .sessions
        .iter()
        .map(|e| e.session_id.clone())
        .collect();
    let (orphans, mut orphan_moved) = archive_orphan_transcripts(
        sessions_dir,
        &archive,
        &registry_ids,
        keep,
        max_age_days,
        now,
    );
    archived.extend(orphans);
    moved_artifacts.append(&mut orphan_moved);

    // Remove archived sessions from the registry index
    if !archived.is_empty() {
        let mut new_index = index;
        new_index
            .sessions
            .retain(|e| !archived.contains(&e.session_id));
        if let Err(error) = save_registry_unlocked(sessions_dir, &new_index) {
            rollback_moved_artifacts(&mut moved_artifacts);
            return Err(error);
        }
    }

    prune_cross_session_index(sessions_dir, &archived);

    Ok(archived)
}

/// Session ids are stable (`<cwd-hash>-<client>`), so an id can be archived,
/// re-created by the next client connection, and archived again. Failing the
/// second pass on `AlreadyExists` would keep that row in the index forever and
/// warn on every pass (#805), so the second generation lands under
/// `<id>.1`, the third under `<id>.2`, and both are kept.
fn free_archive_stem(archive: &Path, session_id: &str) -> String {
    // `symlink_metadata`, not `exists`: a dangling symlink is invisible to
    // `Path::exists`, and then the mover's own symlink refusal would fail the
    // pass on the very stem this function just called free — the "stuck row,
    // warn every pass" symptom in a different doorway.
    let taken = |path: std::path::PathBuf| fs::symlink_metadata(path).is_ok();
    let free = |stem: &str| {
        !taken(archive.join(format!("{stem}.json")))
            && !taken(archive.join(format!("{stem}.jsonl")))
            && !taken(archive.join(format!("{stem}.memory.md")))
            && !taken(archive.join(format!("{stem}.baseline.json")))
            && !taken(archive.join(stem))
    };
    if free(session_id) {
        return session_id.to_string();
    }
    let mut generation = 1u32;
    loop {
        let stem = format!("{session_id}.{generation}");
        if free(&stem) {
            return stem;
        }
        generation += 1;
    }
}

fn archive_session_artifacts(
    sessions_dir: &Path,
    archive: &Path,
    session_id: &str,
) -> io::Result<Vec<(PathBuf, PathBuf)>> {
    ensure_dir(archive)?;
    let mut moved = Vec::new();
    let stem = free_archive_stem(archive, session_id);
    let mut artifacts = vec![(
        session_file_path(sessions_dir, session_id)?,
        archive.join(format!("{stem}.json")),
    )];
    artifacts.extend(
        ["jsonl", "memory.md", "baseline.json"]
            .into_iter()
            .map(|suffix| -> io::Result<(PathBuf, PathBuf)> {
                Ok((
                    session_artifact_path(sessions_dir, session_id, suffix)?,
                    archive.join(format!("{stem}.{suffix}")),
                ))
            })
            .collect::<io::Result<Vec<_>>>()?,
    );
    let tool_results = session_directory_path(sessions_dir, session_id)?;
    if tool_results.exists() {
        artifacts.push((tool_results, archive.join(&stem)));
    }

    for (source, destination) in artifacts {
        // Mid-loop failures must undo the moves already made: a half-archived
        // session is worse than an unarchived one.
        if let Err(error) = reject_existing_symlink(&destination) {
            rollback_moved_artifacts(&mut moved);
            return Err(error);
        }
        if !source.exists() {
            continue;
        }
        if destination.exists() {
            let error = io::Error::new(
                io::ErrorKind::AlreadyExists,
                format!(
                    "archive destination already exists: {}",
                    destination.display()
                ),
            );
            rollback_moved_artifacts(&mut moved);
            return Err(error);
        }
        if let Err(error) = fs::rename(&source, &destination) {
            rollback_moved_artifacts(&mut moved);
            return Err(error);
        }
        stamp_archive_mtime(&destination);
        moved.push((source, destination));
    }

    Ok(moved)
}

/// Record when the artifact entered the archive.
///
/// `rename` preserves the source mtime, so `prune_archive` (which judges age
/// by mtime) would delete a generation in the same pass that archived it when
/// `session_archive_max_days < session_retention_days` (#861). Files are
/// stamped; directories are skipped because setting a directory mtime is not
/// portable (the prune groups by the newest file anyway).
fn stamp_archive_mtime(path: &Path) {
    if !path.is_file() {
        return;
    }
    // Windows needs FILE_WRITE_ATTRIBUTES to call SetFileTime; a handle from
    // `File::open` is read-only and fails there, which silently kept the old
    // mtime and let the same prune pass delete the fresh archive (#861).
    let file = match fs::OpenOptions::new().write(true).open(path) {
        Ok(file) => file,
        Err(error) => {
            warn!(
                "[session-persist] cannot open archived artifact {} to stamp its mtime: {error}",
                path.display()
            );
            return;
        }
    };
    let now = std::time::SystemTime::now();
    let times = std::fs::FileTimes::new()
        .set_accessed(now)
        .set_modified(now);
    if let Err(error) = file.set_times(times) {
        warn!(
            "[session-persist] cannot stamp archived artifact {} mtime: {error}; it may be pruned early",
            path.display()
        );
    }
}

fn rollback_moved_artifacts(moved: &mut Vec<(PathBuf, PathBuf)>) {
    while let Some((source, destination)) = moved.pop() {
        if let Err(error) = fs::rename(&destination, &source) {
            error!(
                "[session-persist] ERROR: failed to roll back archive move {} -> {}: {}",
                destination.display(),
                source.display(),
                error
            );
        }
    }
}

// ── Remove a session from disk ──

/// Delete a session's state file and remove it from the registry index.
pub fn delete_session(sessions_dir: &Path, session_id: &str) -> io::Result<()> {
    validate_session_id(session_id)?;
    let _guard = persistence_lock().lock().unwrap_or_else(|e| e.into_inner());
    let path = session_file_path(sessions_dir, session_id)?;
    let mut deletion_error = None;
    if let Err(e) = fs::remove_file(&path) {
        if e.kind() != std::io::ErrorKind::NotFound {
            warn!(
                "[session-persist] WARNING: could not delete {}: {}",
                path.display(),
                e
            );
            deletion_error = Some(e);
        }
    }

    for suffix in ["jsonl", "memory.md", "baseline.json"] {
        let related = session_artifact_path(sessions_dir, session_id, suffix)?;
        if let Err(e) = fs::remove_file(&related) {
            if e.kind() != std::io::ErrorKind::NotFound {
                warn!(
                    "[session-persist] WARNING: could not delete {}: {}",
                    related.display(),
                    e
                );
                if deletion_error.is_none() {
                    deletion_error = Some(e);
                }
            }
        }
    }
    let tool_results = session_directory_path(sessions_dir, session_id)?;
    if tool_results.exists() {
        let result = if tool_results.is_dir() {
            fs::remove_dir_all(&tool_results)
        } else {
            fs::remove_file(&tool_results)
        };
        if let Err(e) = result {
            warn!(
                "[session-persist] WARNING: could not delete {}: {}",
                tool_results.display(),
                e
            );
            if deletion_error.is_none() {
                deletion_error = Some(e);
            }
        }
    }
    if let Some(error) = deletion_error {
        return Err(error);
    }

    let mut index = load_registry_unlocked(sessions_dir);
    index.sessions.retain(|e| e.session_id != session_id);
    let res = save_registry_unlocked(sessions_dir, &index);

    // Also clean up CrossSessionDb records (#513).
    prune_cross_session_index(sessions_dir, &[session_id.to_string()]);

    res
}

/// Truncate a session's JSONL transcript to empty, keeping every other
/// artifact. Part of the `clearSession` RPC: the conversation restarts
/// fresh while long-term memory files stay intact. Safe to call between
/// turns — the transcript writer is opened per turn in append mode and
/// will re-create a missing file.
pub fn reset_transcript(sessions_dir: &Path, session_id: &str) -> io::Result<()> {
    validate_session_id(session_id)?;
    let _guard = persistence_lock().lock().unwrap_or_else(|e| e.into_inner());
    let path = session_artifact_path(sessions_dir, session_id, "jsonl")?;
    fs::write(&path, "")
}

// ── Asynchronous persistence APIs for Tokio runtimes ──

/// Asynchronously persist a session's full state by offloading filesystem I/O
/// to Tokio's blocking thread pool.
pub async fn persist_session_state_async(
    sessions_dir: PathBuf,
    state: PersistedSession,
) -> io::Result<()> {
    tokio::task::spawn_blocking(move || persist_session_state(&sessions_dir, &state))
        .await
        .map_err(|e| io::Error::other(format!("persist task panicked: {}", e)))?
}

/// Asynchronously load a session's persisted state by offloading filesystem I/O.
pub async fn load_session_state_async(
    sessions_dir: PathBuf,
    session_id: String,
) -> Option<PersistedSession> {
    tokio::task::spawn_blocking(move || load_session_state(&sessions_dir, &session_id))
        .await
        .ok()
        .flatten()
}

/// Async counterpart to [`load_session_state_checked`]: an archived row is a
/// typed error rather than a missing session.
pub async fn load_session_state_checked_async(
    sessions_dir: PathBuf,
    session_id: String,
) -> Result<Option<PersistedSession>, SessionLoadError> {
    tokio::task::spawn_blocking(move || load_session_state_checked(&sessions_dir, &session_id))
        .await
        .unwrap_or_else(|error| {
            Err(SessionLoadError::Unavailable {
                detail: error.to_string(),
            })
        })
}

/// Asynchronously load the registry index from disk.
pub async fn load_registry_async(sessions_dir: PathBuf) -> SessionRegistryIndex {
    tokio::task::spawn_blocking(move || load_registry(&sessions_dir))
        .await
        .unwrap_or_default()
}

/// Asynchronously save the registry index to disk.
pub async fn save_registry_async(
    sessions_dir: PathBuf,
    index: SessionRegistryIndex,
) -> io::Result<()> {
    tokio::task::spawn_blocking(move || save_registry(&sessions_dir, &index))
        .await
        .map_err(|e| io::Error::other(format!("save registry task panicked: {}", e)))?
}

/// Asynchronously archive stale sessions inactive for more than `max_age_days`,
/// keeping every session named in `keep` (#805).
pub async fn archive_stale_sessions_async(
    sessions_dir: PathBuf,
    max_age_days: u64,
    keep: HashSet<String>,
) -> io::Result<Vec<String>> {
    tokio::task::spawn_blocking(move || {
        archive_stale_sessions_keeping(&sessions_dir, max_age_days, &keep)
    })
    .await
    .map_err(|e| io::Error::other(format!("archive task panicked: {}", e)))?
}

/// Asynchronously delete a session's state file and artifacts.
pub async fn delete_session_async(sessions_dir: PathBuf, session_id: String) -> io::Result<()> {
    tokio::task::spawn_blocking(move || delete_session(&sessions_dir, &session_id))
        .await
        .map_err(|e| io::Error::other(format!("delete session task panicked: {}", e)))?
}

/// Asynchronously reset a session's transcript.
pub async fn reset_transcript_async(sessions_dir: PathBuf, session_id: String) -> io::Result<()> {
    tokio::task::spawn_blocking(move || reset_transcript(&sessions_dir, &session_id))
        .await
        .map_err(|e| io::Error::other(format!("reset transcript task panicked: {}", e)))?
}

fn validate_session_id(session_id: &str) -> io::Result<()> {
    if is_valid_session_id(session_id) {
        Ok(())
    } else {
        Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "session ID must contain only ASCII letters, digits, '-' or '_' and be at most 128 bytes",
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::CanonTestDir;

    fn make_test_dir() -> CanonTestDir {
        CanonTestDir::new()
    }

    #[test]
    fn test_atomic_write_basic() {
        let dir = make_test_dir();
        let path = dir.path().join("test.json");
        atomic_write(&path, r#"{"hello": "world"}"#).expect("write failed");
        let content = fs::read_to_string(&path).expect("read failed");
        assert!(content.contains("hello"));
    }

    #[test]
    fn test_atomic_write_no_tmp_left() {
        let dir = make_test_dir();
        let path = dir.path().join("test.json");
        atomic_write(&path, r#"{"v": 1}"#).expect("write failed");
        let leftovers = fs::read_dir(dir.path())
            .unwrap()
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.file_name())
            .filter(|name| name.to_string_lossy().contains(".tmp."))
            .collect::<Vec<_>>();
        assert!(
            leftovers.is_empty(),
            "temp file should be gone after rename"
        );
    }

    #[test]
    fn test_session_artifact_path_rejects_invalid_ids_and_suffixes() {
        let dir = make_test_dir();
        assert!(session_artifact_path(dir.path(), "safe_session", "json").is_ok());
        assert!(session_artifact_path(dir.path(), "../outside", "json").is_err());
        assert!(session_artifact_path(dir.path(), "safe_session", "../escape").is_err());
        assert!(session_directory_path(dir.path(), "safe_session").is_ok());
    }

    #[cfg(unix)]
    #[test]
    fn test_session_artifact_path_rejects_symlinked_storage() {
        let dir = make_test_dir();
        let target = dir.path().join("target");
        let link = dir.path().join("link");
        fs::create_dir(&target).unwrap();
        std::os::unix::fs::symlink(&target, &link).unwrap();
        assert!(session_artifact_path(&link, "safe_session", "json").is_err());
    }

    #[cfg(unix)]
    #[test]
    fn test_session_artifact_path_rejects_symlinked_targets() {
        let dir = make_test_dir();
        let target_file = dir.path().join("target.json");
        let linked_file = dir.path().join("safe_session.json");
        let target_dir = dir.path().join("target-dir");
        let linked_dir = dir.path().join("safe_session");
        fs::write(&target_file, "outside").unwrap();
        fs::create_dir(&target_dir).unwrap();
        std::os::unix::fs::symlink(&target_file, &linked_file).unwrap();
        std::os::unix::fs::symlink(&target_dir, &linked_dir).unwrap();

        assert!(session_artifact_path(dir.path(), "safe_session", "json").is_err());
        assert!(session_directory_path(dir.path(), "safe_session").is_err());
    }

    #[test]
    fn test_session_id_rejects_path_components() {
        assert!(is_valid_session_id("project-1_client"));
        assert!(!is_valid_session_id("../outside"));
        assert!(!is_valid_session_id("session/child"));
        assert!(!is_valid_session_id(""));
    }

    #[test]
    fn test_rollback_returns_every_partial_move() {
        // Mid-loop failures (a rename that fails, a symlinked destination the
        // free-stem check could not see) must put the moved artifacts back: a
        // half-archived session is worse than an unarchived one. The pre-existing
        // destination case is no longer reachable — `free_archive_stem` picks a
        // fresh generation for it — so the helper is pinned directly.
        let dir = make_test_dir();
        let live = dir.path().join("live");
        let archive = dir.path().join("archive");
        ensure_dir(&live).unwrap();
        ensure_dir(&archive).unwrap();
        fs::write(live.join("a.json"), "a").unwrap();
        fs::write(live.join("b.jsonl"), "b").unwrap();
        fs::rename(live.join("a.json"), archive.join("a.json")).unwrap();
        fs::rename(live.join("b.jsonl"), archive.join("b.jsonl")).unwrap();
        let mut moved = vec![
            (live.join("a.json"), archive.join("a.json")),
            (live.join("b.jsonl"), archive.join("b.jsonl")),
        ];

        rollback_moved_artifacts(&mut moved);

        assert!(moved.is_empty(), "every move is consumed by the rollback");
        assert!(live.join("a.json").exists());
        assert!(live.join("b.jsonl").exists());
        assert!(!archive.join("a.json").exists());
        assert!(!archive.join("b.jsonl").exists());
    }

    #[test]
    fn test_legacy_snapshot_defaults_schema_version() {
        let dir = make_test_dir();
        let sessions_dir = dir.path().join("sessions");
        ensure_dir(&sessions_dir).unwrap();
        let legacy = serde_json::json!({
            "session_id": "legacy-1",
            "cwd": "/tmp",
            "model": "m",
            "created_at": "2025-01-01T00:00:00Z",
            "last_active": "2025-01-01T00:00:00Z",
            "messages": [],
            "memory_summary": null
        });
        fs::write(
            sessions_dir.join("legacy-1.json"),
            serde_json::to_string(&legacy).unwrap(),
        )
        .unwrap();

        let loaded = load_session_state(&sessions_dir, "legacy-1").unwrap();
        assert_eq!(loaded.schema_version, CURRENT_SCHEMA_VERSION);
    }

    #[test]
    fn test_migrate_legacy_session_copies_artifacts_and_retains_source() {
        let dir = make_test_dir();
        let sessions_dir = dir.path().join("sessions");
        let state = PersistedSession {
            schema_version: CURRENT_SCHEMA_VERSION,
            session_id: "legacy-session".to_string(),
            cwd: "/tmp/project".to_string(),
            model: "m".to_string(),
            created_at: "2025-01-01T00:00:00Z".to_string(),
            last_active: "2025-01-01T00:00:00Z".to_string(),
            messages: Vec::new(),
            memory_summary: None,
            session_type: SessionType::User,
            parent_id: None,
        };
        persist_session_state(&sessions_dir, &state).unwrap();
        for suffix in ["jsonl", "memory.md", "baseline.json"] {
            fs::write(
                sessions_dir.join(format!("legacy-session.{}", suffix)),
                suffix,
            )
            .unwrap();
        }
        ensure_dir(&sessions_dir.join("legacy-session")).unwrap();
        fs::write(
            sessions_dir.join("legacy-session").join("result.txt"),
            "tool result",
        )
        .unwrap();

        assert!(migrate_legacy_session(
            &sessions_dir,
            "legacy-session",
            "new-session",
            "/tmp/project"
        )
        .unwrap());
        assert_eq!(
            load_session_state(&sessions_dir, "new-session")
                .unwrap()
                .cwd,
            "/tmp/project"
        );
        assert_eq!(
            fs::read_to_string(sessions_dir.join("new-session.jsonl")).unwrap(),
            "jsonl"
        );
        assert_eq!(
            fs::read_to_string(sessions_dir.join("new-session").join("result.txt")).unwrap(),
            "tool result"
        );
        assert!(sessions_dir.join("legacy-session.json").exists());
        let registry = load_registry(&sessions_dir);
        assert!(registry
            .sessions
            .iter()
            .all(|entry| entry.session_id != "legacy-session"));
        assert!(registry
            .sessions
            .iter()
            .any(|entry| entry.session_id == "new-session"));
    }

    #[cfg(unix)]
    #[test]
    fn test_migrate_legacy_session_rejects_nested_symlink_before_writing_target() {
        let dir = make_test_dir();
        let sessions_dir = dir.path().join("sessions");
        let state = PersistedSession {
            schema_version: CURRENT_SCHEMA_VERSION,
            session_id: "legacy-session".to_string(),
            cwd: "/tmp/project".to_string(),
            model: "m".to_string(),
            created_at: "2025-01-01T00:00:00Z".to_string(),
            last_active: "2025-01-01T00:00:00Z".to_string(),
            messages: Vec::new(),
            memory_summary: None,
            session_type: SessionType::User,
            parent_id: None,
        };
        persist_session_state(&sessions_dir, &state).unwrap();
        ensure_dir(&sessions_dir.join("legacy-session")).unwrap();
        let outside = dir.path().join("outside");
        fs::write(&outside, "outside").unwrap();
        std::os::unix::fs::symlink(
            &outside,
            sessions_dir.join("legacy-session").join("linked.txt"),
        )
        .unwrap();

        assert!(migrate_legacy_session(
            &sessions_dir,
            "legacy-session",
            "new-session",
            "/tmp/project"
        )
        .is_err());
        assert!(!sessions_dir.join("new-session.json").exists());
    }

    #[test]
    fn test_concurrent_persist_preserves_registry() {
        let dir = make_test_dir();
        let sessions_dir = std::sync::Arc::new(dir.path().join("sessions"));
        let mut workers = Vec::new();
        for index in 0..20 {
            let sessions_dir = std::sync::Arc::clone(&sessions_dir);
            workers.push(std::thread::spawn(move || {
                let state = PersistedSession {
                    schema_version: CURRENT_SCHEMA_VERSION,
                    session_id: format!("concurrent-{}", index),
                    cwd: "/tmp".to_string(),
                    model: "m".to_string(),
                    created_at: "2025-01-01T00:00:00Z".to_string(),
                    last_active: "2025-01-01T00:00:00Z".to_string(),
                    messages: Vec::new(),
                    memory_summary: None,
                    session_type: SessionType::User,
                    parent_id: None,
                };
                persist_session_state(&sessions_dir, &state).unwrap();
            }));
        }
        for worker in workers {
            worker.join().unwrap();
        }

        let index = load_registry(&sessions_dir);
        assert_eq!(index.sessions.len(), 20);
    }

    #[test]
    fn test_corrupt_registry_is_preserved_and_rebuilt() {
        let dir = make_test_dir();
        let sessions_dir = dir.path().join("sessions");
        let state = PersistedSession {
            schema_version: CURRENT_SCHEMA_VERSION,
            session_id: "recoverable-1".to_string(),
            cwd: "/tmp/project".to_string(),
            model: "m".to_string(),
            created_at: "2025-01-01T00:00:00Z".to_string(),
            last_active: "2025-01-01T00:00:00Z".to_string(),
            messages: Vec::new(),
            memory_summary: None,
            session_type: SessionType::User,
            parent_id: None,
        };
        persist_session_state(&sessions_dir, &state).unwrap();
        fs::write(sessions_dir.join("registry.json"), "not-json").unwrap();

        let rebuilt = load_registry(&sessions_dir);

        assert_eq!(rebuilt.sessions.len(), 1);
        assert_eq!(rebuilt.sessions[0].session_id, "recoverable-1");
        assert!(fs::read_dir(&sessions_dir)
            .unwrap()
            .filter_map(Result::ok)
            .any(|entry| entry
                .file_name()
                .to_string_lossy()
                .starts_with("registry.json.corrupt.")));
    }

    #[cfg(unix)]
    #[test]
    fn test_atomic_write_uses_private_permissions() {
        use std::os::unix::fs::PermissionsExt;

        let dir = make_test_dir();
        let sessions_dir = dir.path().join("sessions");
        ensure_dir(&sessions_dir).unwrap();
        let path = sessions_dir.join("private.json");
        atomic_write(&path, "private").unwrap();
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(
            fs::metadata(&sessions_dir).unwrap().permissions().mode() & 0o777,
            0o700
        );
    }

    #[test]
    fn test_persist_and_load_session() {
        let dir = make_test_dir();
        let sessions_dir = dir.path().join("sessions");

        let state = PersistedSession {
            schema_version: CURRENT_SCHEMA_VERSION,
            session_id: "test-123".to_string(),
            cwd: "/tmp/project".to_string(),
            model: "claude-sonnet-4-20250514".to_string(),
            created_at: "2025-01-01T00:00:00Z".to_string(),
            last_active: "2025-01-02T00:00:00Z".to_string(),
            messages: Vec::new(),
            memory_summary: Some("Test summary".to_string()),
            session_type: SessionType::User,
            parent_id: None,
        };

        persist_session_state(&sessions_dir, &state).expect("persist failed");

        // Verify file exists
        let file = sessions_dir.join("test-123.json");
        assert!(file.exists());

        // Verify registry exists
        let reg = sessions_dir.join("registry.json");
        assert!(reg.exists());

        // Load back
        let loaded = load_session_state(&sessions_dir, "test-123").expect("load failed");
        assert_eq!(loaded.session_id, "test-123");
        assert_eq!(loaded.model, "claude-sonnet-4-20250514");
        assert_eq!(loaded.memory_summary.as_deref(), Some("Test summary"));
    }

    #[test]
    fn test_load_missing_session() {
        let dir = make_test_dir();
        let sessions_dir = dir.path().join("sessions");
        ensure_dir(&sessions_dir).unwrap();
        let loaded = load_session_state(&sessions_dir, "nonexistent");
        assert!(loaded.is_none());
    }

    #[test]
    fn test_registry_upsert_and_update() {
        let dir = make_test_dir();
        let sessions_dir = dir.path().join("sessions");

        // First insert
        upsert_registry_entry(
            &sessions_dir,
            "s1",
            "/a",
            "2025-01-01T00:00:00Z",
            "2025-01-01T00:00:00Z",
        )
        .unwrap();
        let idx = load_registry(&sessions_dir);
        assert_eq!(idx.sessions.len(), 1);

        // Second insert
        upsert_registry_entry(
            &sessions_dir,
            "s2",
            "/b",
            "2025-01-02T00:00:00Z",
            "2025-01-02T00:00:00Z",
        )
        .unwrap();
        let idx = load_registry(&sessions_dir);
        assert_eq!(idx.sessions.len(), 2);

        // Update existing (should not add new)
        upsert_registry_entry(
            &sessions_dir,
            "s1",
            "/a",
            "2025-01-01T00:00:00Z",
            "2025-01-03T00:00:00Z",
        )
        .unwrap();
        let idx = load_registry(&sessions_dir);
        assert_eq!(idx.sessions.len(), 2);
        let s1 = idx.sessions.iter().find(|e| e.session_id == "s1").unwrap();
        assert_eq!(s1.last_active, "2025-01-03T00:00:00Z");
    }

    #[test]
    fn test_delete_session() {
        let dir = make_test_dir();
        let sessions_dir = dir.path().join("sessions");

        let state = PersistedSession {
            schema_version: CURRENT_SCHEMA_VERSION,
            session_id: "del-1".to_string(),
            cwd: "/tmp".to_string(),
            model: "m".to_string(),
            created_at: "2025-01-01T00:00:00Z".to_string(),
            last_active: "2025-01-01T00:00:00Z".to_string(),
            messages: Vec::new(),
            memory_summary: None,
            session_type: SessionType::User,
            parent_id: None,
        };
        persist_session_state(&sessions_dir, &state).unwrap();

        // Verify exists
        assert!(load_session_state(&sessions_dir, "del-1").is_some());

        // Delete
        delete_session(&sessions_dir, "del-1").unwrap();
        assert!(load_session_state(&sessions_dir, "del-1").is_none());

        // Registry should be empty
        let idx = load_registry(&sessions_dir);
        assert!(idx.sessions.is_empty());
    }

    #[test]
    fn test_reset_transcript_truncates_and_keeps_artifacts() {
        let dir = make_test_dir();
        let sessions_dir = dir.path().join("sessions");

        let state = PersistedSession {
            schema_version: CURRENT_SCHEMA_VERSION,
            session_id: "clear-1".to_string(),
            cwd: "/tmp".to_string(),
            model: "m".to_string(),
            created_at: "2025-01-01T00:00:00Z".to_string(),
            last_active: "2025-01-01T00:00:00Z".to_string(),
            messages: Vec::new(),
            memory_summary: None,
            session_type: SessionType::User,
            parent_id: None,
        };
        persist_session_state(&sessions_dir, &state).unwrap();
        let transcript = session_artifact_path(&sessions_dir, "clear-1", "jsonl").unwrap();
        fs::write(&transcript, "{\"entry\":1}\n{\"entry\":2}\n").unwrap();
        let memory = session_artifact_path(&sessions_dir, "clear-1", "memory.md").unwrap();
        fs::write(&memory, "long-term summary").unwrap();

        reset_transcript(&sessions_dir, "clear-1").unwrap();

        assert_eq!(fs::read_to_string(&transcript).unwrap(), "");
        // Long-term memory artifact must survive a conversation clear.
        assert_eq!(fs::read_to_string(&memory).unwrap(), "long-term summary");
        assert!(load_session_state(&sessions_dir, "clear-1").is_some());

        // Calling it without an existing transcript creates an empty one.
        reset_transcript(&sessions_dir, "clear-2").unwrap();
        assert!(session_artifact_path(&sessions_dir, "clear-2", "jsonl")
            .unwrap()
            .exists());

        // Invalid ids are rejected, not written.
        assert!(reset_transcript(&sessions_dir, "../escape").is_err());
    }

    #[test]
    fn test_archive_stale() {
        let dir = make_test_dir();
        let sessions_dir = dir.path().join("sessions");

        // Create an old session (30 days ago)
        let old_state = PersistedSession {
            schema_version: CURRENT_SCHEMA_VERSION,
            session_id: "old-1".to_string(),
            cwd: "/tmp".to_string(),
            model: "m".to_string(),
            created_at: "2025-01-01T00:00:00Z".to_string(),
            last_active: "2025-01-01T00:00:00Z".to_string(),
            messages: Vec::new(),
            memory_summary: None,
            session_type: SessionType::User,
            parent_id: None,
        };
        persist_session_state(&sessions_dir, &old_state).unwrap();
        for suffix in ["jsonl", "memory.md", "baseline.json"] {
            fs::write(
                sessions_dir.join(format!("old-1.{}", suffix)),
                "related session data",
            )
            .unwrap();
        }

        // Create a recent session (now)
        let now_iso = Utc::now().to_rfc3339();
        let recent_state = PersistedSession {
            schema_version: CURRENT_SCHEMA_VERSION,
            session_id: "recent-1".to_string(),
            cwd: "/tmp".to_string(),
            model: "m".to_string(),
            created_at: now_iso.clone(),
            last_active: now_iso,
            messages: Vec::new(),
            memory_summary: None,
            session_type: SessionType::User,
            parent_id: None,
        };
        persist_session_state(&sessions_dir, &recent_state).unwrap();

        // Archive with 7-day threshold
        let archived = archive_stale_sessions_keeping(&sessions_dir, 7, &HashSet::new()).unwrap();
        assert_eq!(archived, vec!["old-1".to_string()]);

        // old-1 should be moved to archive/
        let archive_path = sessions_dir.join("archive").join("old-1.json");
        assert!(archive_path.exists());
        assert!(sessions_dir.join("archive").join("old-1.jsonl").exists());

        // old-1 should no longer be in main dir
        assert!(load_session_state(&sessions_dir, "old-1").is_none());

        // recent-1 should still be in main dir
        assert!(load_session_state(&sessions_dir, "recent-1").is_some());

        // Registry should only have recent-1
        let idx = load_registry(&sessions_dir);
        assert_eq!(idx.sessions.len(), 1);
        assert_eq!(idx.sessions[0].session_id, "recent-1");
    }

    #[test]
    fn test_overwrite_persist() {
        let dir = make_test_dir();
        let sessions_dir = dir.path().join("sessions");

        // Write v1
        let mut state = PersistedSession {
            schema_version: CURRENT_SCHEMA_VERSION,
            session_id: "s".to_string(),
            cwd: "/tmp".to_string(),
            model: "m1".to_string(),
            created_at: "2025-01-01T00:00:00Z".to_string(),
            last_active: "2025-01-01T00:00:00Z".to_string(),
            messages: Vec::new(),
            memory_summary: None,
            session_type: SessionType::User,
            parent_id: None,
        };
        persist_session_state(&sessions_dir, &state).unwrap();

        // Write v2 (overwrite)
        state.model = "m2".to_string();
        state.last_active = "2025-01-02T00:00:00Z".to_string();
        persist_session_state(&sessions_dir, &state).unwrap();

        // Should have only 1 file, 1 registry entry
        let loaded = load_session_state(&sessions_dir, "s").unwrap();
        assert_eq!(loaded.model, "m2");

        let idx = load_registry(&sessions_dir);
        assert_eq!(idx.sessions.len(), 1);
    }

    #[tokio::test]
    async fn test_async_session_persistence_roundtrip() {
        let dir = make_test_dir();
        let sessions_dir = dir.path().join("sessions");

        let state = PersistedSession {
            schema_version: CURRENT_SCHEMA_VERSION,
            session_id: "async-test-1".to_string(),
            cwd: "/tmp".to_string(),
            model: "model-async".to_string(),
            created_at: "2026-09-11T00:00:00Z".to_string(),
            last_active: "2026-09-11T01:00:00Z".to_string(),
            messages: Vec::new(),
            memory_summary: Some("Summary".to_string()),
            session_type: SessionType::User,
            parent_id: None,
        };

        // Async persist
        persist_session_state_async(sessions_dir.clone(), state.clone())
            .await
            .unwrap();

        // Async load registry
        let reg = load_registry_async(sessions_dir.clone()).await;
        assert_eq!(reg.sessions.len(), 1);
        assert_eq!(reg.sessions[0].session_id, "async-test-1");

        // Async load session
        let loaded = load_session_state_async(sessions_dir.clone(), "async-test-1".to_string())
            .await
            .expect("should load async session");
        assert_eq!(loaded.model, "model-async");
        assert_eq!(loaded.memory_summary.as_deref(), Some("Summary"));

        // Async reset transcript
        reset_transcript_async(sessions_dir.clone(), "async-test-1".to_string())
            .await
            .unwrap();

        // Async delete session
        delete_session_async(sessions_dir.clone(), "async-test-1".to_string())
            .await
            .unwrap();
        let loaded_after =
            load_session_state_async(sessions_dir.clone(), "async-test-1".to_string()).await;
        assert!(loaded_after.is_none());
    }

    #[test]
    fn test_registry_namespacing_filters_team_agents() {
        let dir = make_test_dir();
        let sessions_dir = dir.path().join("sessions");

        // 1. Upsert a regular user session
        upsert_registry_entry_with_type(
            &sessions_dir,
            "user-session-1",
            "/projects/alpha",
            "2026-09-12T00:00:00Z",
            "2026-09-12T01:00:00Z",
            SessionType::User,
            None,
        )
        .unwrap();

        // 2. Upsert a home session
        upsert_registry_entry_with_type(
            &sessions_dir,
            "home-main",
            "/home/user",
            "2026-09-12T00:00:00Z",
            "2026-09-12T01:30:00Z",
            SessionType::Home,
            None,
        )
        .unwrap();

        // 3. Upsert team agent sessions
        upsert_registry_entry_with_type(
            &sessions_dir,
            "team-t1-worker-0",
            "/projects/alpha",
            "2026-09-12T00:10:00Z",
            "2026-09-12T00:20:00Z",
            SessionType::TeamAgent,
            Some("t1".to_string()),
        )
        .unwrap();

        upsert_registry_entry_with_type(
            &sessions_dir,
            "team-t1-worker-1",
            "/projects/alpha",
            "2026-09-12T00:10:00Z",
            "2026-09-12T00:20:00Z",
            SessionType::TeamAgent,
            Some("t1".to_string()),
        )
        .unwrap();

        let index = load_registry(&sessions_dir);

        // list_all_sessions returns all 4
        assert_eq!(index.list_all_sessions().len(), 4);

        // list_sessions filters out TeamAgent sessions, only returning User and Home
        let user_visible = index.list_sessions();
        assert_eq!(user_visible.len(), 2);
        let ids: Vec<&str> = user_visible.iter().map(|e| e.session_id.as_str()).collect();
        assert!(ids.contains(&"user-session-1"));
        assert!(ids.contains(&"home-main"));
        assert!(!ids.contains(&"team-t1-worker-0"));
        assert!(!ids.contains(&"team-t1-worker-1"));

        // list_team_agent_sessions returns only sub-agents for team t1
        let team_agents = index.list_team_agent_sessions("t1");
        assert_eq!(team_agents.len(), 2);
        let team_ids: Vec<&str> = team_agents.iter().map(|e| e.session_id.as_str()).collect();
        assert!(team_ids.contains(&"team-t1-worker-0"));
        assert!(team_ids.contains(&"team-t1-worker-1"));

        // list_team_agent_sessions for another team returns empty
        assert!(index.list_team_agent_sessions("t2").is_empty());
    }

    #[test]
    fn test_archive_stale_with_transcript_only_and_ghost_entries() {
        let dir = make_test_dir();
        let sessions_dir = dir.path().join("sessions");

        // 1. Old session with only a .jsonl transcript (no .json snapshot)
        upsert_registry_entry_with_type(
            &sessions_dir,
            "stale-transcript-only",
            "/tmp",
            "2025-01-01T00:00:00Z",
            "2025-01-01T00:00:00Z",
            SessionType::TeamAgent,
            None,
        )
        .unwrap();
        fs::write(
            sessions_dir.join("stale-transcript-only.jsonl"),
            "{\"event\":\"chunk\"}\n",
        )
        .unwrap();

        // 2. Old ghost session in registry with no files on disk
        upsert_registry_entry_with_type(
            &sessions_dir,
            "stale-ghost",
            "/tmp",
            "2025-01-01T00:00:00Z",
            "2025-01-01T00:00:00Z",
            SessionType::User,
            None,
        )
        .unwrap();

        // 3. Recent session that shouldn't be archived
        let now_iso = Utc::now().to_rfc3339();
        upsert_registry_entry_with_type(
            &sessions_dir,
            "active-session",
            "/tmp",
            &now_iso,
            &now_iso,
            SessionType::User,
            None,
        )
        .unwrap();
        fs::write(sessions_dir.join("active-session.json"), "{}").unwrap();

        // Archive stale sessions with 7-day threshold
        let archived = archive_stale_sessions_keeping(&sessions_dir, 7, &HashSet::new()).unwrap();
        assert_eq!(archived.len(), 2);
        assert!(archived.contains(&"stale-transcript-only".to_string()));
        assert!(archived.contains(&"stale-ghost".to_string()));

        // Check transcript was archived
        let archive = sessions_dir.join("archive");
        assert!(archive.join("stale-transcript-only.jsonl").exists());

        // Registry only contains the active session
        let index = load_registry(&sessions_dir);
        assert_eq!(index.list_all_sessions().len(), 1);
        assert_eq!(index.sessions[0].session_id, "active-session");
    }

    #[test]
    fn test_default_home_workspace_dir_creation() {
        let temp = tempfile::tempdir().unwrap();
        let kervan_dir = temp.path().join(".kervan");
        let workspace = default_home_workspace_dir_in(&kervan_dir);

        assert_eq!(workspace, kervan_dir.join("workspace"));
        assert!(workspace.exists());
        assert!(workspace.is_dir());

        let gitignore = workspace.join(".gitignore");
        assert!(gitignore.exists());
        let content = std::fs::read_to_string(&gitignore).unwrap();
        assert!(content.contains("*"));
        assert!(content.contains("!.gitignore"));

        // Idempotency check: repeated calls do not error or overwrite custom changes
        let workspace_again = default_home_workspace_dir_in(&kervan_dir);
        assert_eq!(workspace_again, workspace);
    }

    fn set_file_mtime(path: &Path, modified: std::time::SystemTime) {
        let file = std::fs::File::options().write(true).open(path).unwrap();
        file.set_times(std::fs::FileTimes::new().set_modified(modified))
            .unwrap();
    }

    fn old_time() -> std::time::SystemTime {
        std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_600_000_000)
    }

    #[test]
    fn test_archive_sweeps_orphan_transcripts_by_mtime() {
        let dir = make_test_dir();
        let sessions_dir = dir.path().join("sessions");
        fs::create_dir_all(&sessions_dir).unwrap();

        // A stale transcript with no registry row at all (#562).
        let orphan = sessions_dir.join("orphan-session.jsonl");
        fs::write(&orphan, "{\"event\":\"chunk\"}\n").unwrap();
        set_file_mtime(&orphan, old_time());

        // A recent orphan must be left alone.
        let fresh = sessions_dir.join("fresh-orphan.jsonl");
        fs::write(&fresh, "line\n").unwrap();

        let archived = archive_stale_sessions_keeping(&sessions_dir, 7, &HashSet::new()).unwrap();
        assert_eq!(archived, vec!["orphan-session".to_string()]);
        assert!(sessions_dir
            .join("archive")
            .join("orphan-session.jsonl")
            .exists());
        assert!(fresh.exists(), "a recent orphan must not be archived");
    }

    #[test]
    fn test_archive_unparseable_last_active_falls_back_to_created_at() {
        let dir = make_test_dir();
        let sessions_dir = dir.path().join("sessions");
        fs::create_dir_all(&sessions_dir).unwrap();

        upsert_registry_entry_with_type(
            &sessions_dir,
            "bad-last-active",
            "/tmp",
            "2025-01-01T00:00:00Z", // created_at: stale
            "not-a-timestamp",      // last_active: unparseable
            SessionType::User,
            None,
        )
        .unwrap();
        fs::write(sessions_dir.join("bad-last-active.jsonl"), "line\n").unwrap();

        let archived = archive_stale_sessions_keeping(&sessions_dir, 7, &HashSet::new()).unwrap();
        assert_eq!(archived, vec!["bad-last-active".to_string()]);
        assert!(sessions_dir
            .join("archive")
            .join("bad-last-active.jsonl")
            .exists());
    }

    #[test]
    fn test_archive_unparseable_timestamps_fall_back_to_file_mtime() {
        let dir = make_test_dir();
        let sessions_dir = dir.path().join("sessions");
        fs::create_dir_all(&sessions_dir).unwrap();

        upsert_registry_entry_with_type(
            &sessions_dir,
            "bad-both",
            "/tmp",
            "garbage-created",
            "garbage-active",
            SessionType::User,
            None,
        )
        .unwrap();
        let path = sessions_dir.join("bad-both.jsonl");
        fs::write(&path, "line\n").unwrap();
        set_file_mtime(&path, old_time());

        let archived = archive_stale_sessions_keeping(&sessions_dir, 7, &HashSet::new()).unwrap();
        assert_eq!(archived, vec!["bad-both".to_string()]);
        assert!(sessions_dir.join("archive").join("bad-both.jsonl").exists());
    }

    #[test]
    fn test_archive_prunes_cross_session_index() {
        use crate::engine::cross_session_db::{CrossSessionDb, SessionIndex};

        let dir = make_test_dir();
        let sessions_dir = dir.path().join("sessions");
        fs::create_dir_all(&sessions_dir).unwrap();
        let db_path = dir.path().join("cross_session.db");
        let db = CrossSessionDb::with_path(&db_path).unwrap();
        db.index_session(SessionIndex {
            id: "pruned-session".to_string(),
            cwd: "/tmp".to_string(),
            model: "test".to_string(),
            started_at: "2025-01-01T00:00:00Z".to_string(),
            ended_at: "2025-01-01T00:05:00Z".to_string(),
            turn_count: 1,
            cost_usd: 0.01,
        })
        .unwrap();
        db.index_message("pruned-session", "user", "prune me", "2025-01-01T00:01:00Z")
            .unwrap();
        drop(db);

        upsert_registry_entry_with_type(
            &sessions_dir,
            "pruned-session",
            "/tmp",
            "2025-01-01T00:00:00Z",
            "2025-01-01T00:00:00Z",
            SessionType::User,
            None,
        )
        .unwrap();
        fs::write(sessions_dir.join("pruned-session.jsonl"), "line\n").unwrap();

        let archived = archive_stale_sessions_keeping(&sessions_dir, 7, &HashSet::new()).unwrap();
        assert_eq!(archived, vec!["pruned-session".to_string()]);

        let reopened = CrossSessionDb::with_path(&db_path).unwrap();
        assert!(
            reopened.get_recent_sessions(10).is_empty(),
            "archived session must be pruned from the cross-session index"
        );
        assert!(reopened.get_session_messages("pruned-session").is_empty());
    }
    /// Regression (#669): the empty path is the "no state root" sentinel. A
    /// caller that coalesced `None` into `PathBuf::default()` must fail in these
    /// helpers, or `join("registry.json")` silently becomes a cwd-relative file.
    /// Deleting the guard in `reject_symlinked_path_prefix` must break this.
    #[test]
    fn every_path_helper_refuses_the_empty_sessions_dir() {
        let empty = Path::new("");
        assert!(session_artifact_path(empty, "sess", "json").is_err());
        assert!(session_directory_path(empty, "sess").is_err());
        assert!(ensure_session_storage_dir(empty).is_err());
        assert!(upsert_registry_entry(empty, "sess", "/tmp", "t0", "t1").is_err());
        assert!(archive_stale_sessions_keeping(empty, 0, &HashSet::new())
            .unwrap_or_default()
            .is_empty());
    }

    #[test]
    fn archived_session_load_is_a_typed_error_not_an_empty_session() {
        let dir = make_test_dir();
        let sessions_dir = dir.path().join("sessions");
        let state = PersistedSession {
            schema_version: CURRENT_SCHEMA_VERSION,
            session_id: "archived-1".to_string(),
            cwd: "/tmp".to_string(),
            model: "m".to_string(),
            created_at: "2025-01-01T00:00:00Z".to_string(),
            last_active: "2025-01-01T00:00:00Z".to_string(),
            messages: Vec::new(),
            memory_summary: None,
            session_type: SessionType::User,
            parent_id: None,
        };
        persist_session_state(&sessions_dir, &state).unwrap();
        assert_eq!(
            archive_stale_sessions_keeping(&sessions_dir, 7, &HashSet::new()).unwrap(),
            vec!["archived-1".to_string()]
        );

        // The legacy API still returns None, but the typed API names the archive.
        assert!(load_session_state(&sessions_dir, "archived-1").is_none());
        assert!(matches!(
            load_session_state_checked(&sessions_dir, "archived-1"),
            Err(SessionLoadError::Archived { ref id }) if id == "archived-1"
        ));
        assert!(matches!(
            load_session_state_checked(&sessions_dir, "never-existed"),
            Ok(None)
        ));
        assert_eq!(archived_session_count(&sessions_dir), 1);

        // A re-created id archives into a numbered generation; both count.
        persist_session_state(&sessions_dir, &state).unwrap();
        archive_stale_sessions_keeping(&sessions_dir, 7, &HashSet::new()).unwrap();
        assert_eq!(archived_session_count(&sessions_dir), 2);
        assert!(matches!(
            load_session_state_checked(&sessions_dir, "archived-1"),
            Err(SessionLoadError::Archived { ref id }) if id == "archived-1"
        ));
    }
}
