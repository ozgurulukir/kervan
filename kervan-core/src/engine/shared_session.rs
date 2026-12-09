use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use tokio::sync::{broadcast, Mutex, RwLock, RwLockReadGuard, RwLockWriteGuard};

use chrono::Utc;

use super::query_engine::{EngineEvent, QueryEngine};
use super::session_persistence::{self, PersistedSession, SessionLoadError};

/// Unique identifier for a client connection within a shared session.
pub type ClientId = u64;

/// A shared session wrapping a QueryEngine for multi-client access.
///
/// Provides concurrency control via an ActiveSubmitter lock and
/// event broadcasting to all connected clients.
pub struct SharedSession {
    /// The shared QueryEngine, protected by RwLock for multi-read / single-write.
    engine: Arc<RwLock<QueryEngine>>,
    /// The currently active message submitter (at most one at a time).
    active_submitter: Mutex<Option<ClientId>>,
    /// The client whose turn drain will hand-deliver the next terminal
    /// event. Armed right before the drain broadcasts the event and
    /// consumed by the receiving broadcast task, so the terminal event is
    /// written to the submitting connection exactly once (the drain writes
    /// it directly). Without this, the broadcast task races
    /// `release_submitter`: once the release wins, its submitter check no
    /// longer skips the event and the submitting client receives the
    /// Result/Error twice — chat gateways show the assistant answer twice.
    terminal_handoff: Mutex<Option<ClientId>>,
    /// Broadcast sender for engine events. The payload pairs the event with
    /// the id of the client whose run produced it (`None` for background
    /// runs — cron/wake/team — or legacy unowned producers), so per-client
    /// forwarders can stamp ownership onto outgoing `stream/event`
    /// notifications without mutating the frozen `EngineEvent` wire format.
    event_tx: broadcast::Sender<(EngineEvent, Option<ClientId>)>,
    /// Set of currently connected client IDs.
    connected_clients: Mutex<HashSet<ClientId>>,
    /// Monotonic counter for generating unique client IDs.
    next_client_id: AtomicU64,
    /// Session creation timestamp (ISO 8601 / RFC 3339)
    created_at: String,
    /// Session last active timestamp (ISO 8601 / RFC 3339)
    last_active: Mutex<String>,
    /// Live turn-progress timestamps, stall episode state, and usage counters (#803, #804).
    pub(crate) progress: std::sync::Mutex<super::turn_progress::TurnProgressTracker>,
}

impl SharedSession {
    /// Create a new SharedSession wrapping the given QueryEngine.
    pub fn new(engine: QueryEngine, broadcast_capacity: usize) -> Self {
        let now = Utc::now().to_rfc3339();
        Self::with_created_at(engine, broadcast_capacity, now)
    }

    /// Create a SharedSession with an explicit creation timestamp.
    pub fn with_created_at(
        engine: QueryEngine,
        broadcast_capacity: usize,
        created_at: String,
    ) -> Self {
        let now = Utc::now().to_rfc3339();
        let (event_tx, _) = broadcast::channel(broadcast_capacity);
        Self {
            engine: Arc::new(RwLock::new(engine)),
            active_submitter: Mutex::new(None),
            terminal_handoff: Mutex::new(None),
            event_tx,
            connected_clients: Mutex::new(HashSet::new()),
            next_client_id: AtomicU64::new(1),
            created_at,
            last_active: Mutex::new(now),
            progress: std::sync::Mutex::new(super::turn_progress::TurnProgressTracker::default()),
        }
    }

    /// Return creation timestamp.
    pub fn created_at(&self) -> &str {
        &self.created_at
    }

    /// Return last active timestamp.
    pub async fn last_active(&self) -> String {
        self.last_active.lock().await.clone()
    }

    /// Touch last active timestamp.
    pub async fn touch_active(&self) {
        let mut la = self.last_active.lock().await;
        *la = Utc::now().to_rfc3339();
    }

    /// Register a new client. Returns the assigned ClientId and a broadcast receiver.
    pub async fn add_client(
        &self,
    ) -> (
        ClientId,
        broadcast::Receiver<(EngineEvent, Option<ClientId>)>,
    ) {
        let id = self.next_client_id.fetch_add(1, Ordering::Relaxed);
        self.connected_clients.lock().await.insert(id);
        let rx = self.event_tx.subscribe();
        (id, rx)
    }

    /// Remove a client from the session.
    ///
    /// If the removed client held the ActiveSubmitter lock, it is automatically released.
    /// Returns `true` if this was the last connected client (session should be cleaned up).
    pub async fn remove_client(&self, client_id: ClientId) -> bool {
        self.detach_client(client_id).await.unwrap_or(true)
    }

    /// Detach a client and report whether it was the last connected client.
    /// Returns `None` when the client was not attached.
    pub(crate) async fn detach_client(&self, client_id: ClientId) -> Option<bool> {
        if !self.connected_clients.lock().await.remove(&client_id) {
            return None;
        }

        // Auto-release ActiveSubmitter if held by this client
        let mut submitter = self.active_submitter.lock().await;
        if *submitter == Some(client_id) {
            *submitter = None;
        }

        // Drop any terminal hand-off armed for this client
        let mut handoff = self.terminal_handoff.lock().await;
        if *handoff == Some(client_id) {
            *handoff = None;
        }

        Some(self.connected_clients.lock().await.is_empty())
    }

    /// Try to acquire the ActiveSubmitter lock for the given client.
    ///
    /// Returns `true` if the lock was acquired, `false` if another client already holds it.
    pub async fn try_acquire_submitter(&self, client_id: ClientId) -> bool {
        let mut submitter = self.active_submitter.lock().await;
        if submitter.is_none() {
            *submitter = Some(client_id);
            true
        } else {
            false
        }
    }

    /// Release the ActiveSubmitter lock if held by the given client.
    pub async fn release_submitter(&self, client_id: ClientId) {
        let mut submitter = self.active_submitter.lock().await;
        if *submitter == Some(client_id) {
            *submitter = None;
        }
    }

    /// Arm the terminal hand-off for `client_id`.
    ///
    /// The turn drain calls this immediately before broadcasting a terminal
    /// event (`Result`/`Error`). Because the flag is always set before the
    /// event enters the broadcast channel, every receiver observes it armed
    /// — the delivery decision is deterministic, not a timing race.
    pub async fn arm_terminal_handoff(&self, client_id: ClientId) {
        *self.terminal_handoff.lock().await = Some(client_id);
    }

    /// Consume the terminal hand-off if it belongs to `client_id`.
    ///
    /// Returns `true` when the caller must not write the terminal event —
    /// the submitting client's turn drain already delivered it directly.
    /// A `false` for a foreign client leaves the armed flag untouched.
    pub async fn take_terminal_handoff(&self, client_id: ClientId) -> bool {
        let mut slot = self.terminal_handoff.lock().await;
        if *slot == Some(client_id) {
            *slot = None;
            true
        } else {
            false
        }
    }

    /// Acquire a read lock on the shared QueryEngine.
    pub async fn engine_read(&self) -> RwLockReadGuard<'_, QueryEngine> {
        self.engine.read().await
    }

    /// Try acquiring a read lock without waiting behind a wedged writer (#806).
    pub fn try_engine_read(&self) -> Option<RwLockReadGuard<'_, QueryEngine>> {
        self.engine.try_read().ok()
    }

    /// Acquire a write lock on the shared QueryEngine.
    pub async fn engine_write(&self) -> RwLockWriteGuard<'_, QueryEngine> {
        self.engine.write().await
    }

    /// Broadcast an event together with the id of the client whose run
    /// produced it. Forwarding tasks turn `owner` into a `client_id` field on
    /// the outgoing `stream/event` notification; `None` stays untagged —
    /// reserved for genuinely unowned producers (background runs). Client
    /// gateways treat untagged stream events as not-theirs, so any producer
    /// of a connected client's turn MUST pass its `ClientId`.
    pub fn broadcast_as(&self, event: EngineEvent, owner: Option<ClientId>) {
        let _ = self.event_tx.send((event, owner));
    }

    /// Get the number of currently connected clients.
    pub async fn client_count(&self) -> usize {
        self.connected_clients.lock().await.len()
    }

    /// Check whether the given client is the current ActiveSubmitter.
    pub async fn is_active_submitter(&self, client_id: ClientId) -> bool {
        *self.active_submitter.lock().await == Some(client_id)
    }

    /// Check whether there is any active submitter.
    pub async fn has_active_submitter(&self) -> bool {
        self.active_submitter.lock().await.is_some()
    }
}

/// A persisted model is trusted only when it is a trimmed, non-empty,
/// single-line identifier. Empty or control-character-laden values are
/// ignored so a corrupt snapshot cannot displace a valid engine default.
fn valid_persisted_model(model: &str) -> Option<String> {
    let model = model.trim();
    if model.is_empty() || model.chars().any(char::is_control) {
        return None;
    }
    Some(model.to_string())
}

/// Restore a persisted snapshot into a freshly built engine.
///
/// Model precedence, highest first:
/// 1. An explicit `model` supplied in `initialize`: `config_factory` already
///    built the engine with it, so a persisted value must not replace it.
/// 2. A valid `persisted.model` for this session id: the per-session choice
///    made via `switchModel` outranks the client/config/env default.
/// 3. The engine's built-in default when the persisted model is absent or
///    invalid.
async fn restore_persisted_state(
    engine: &mut QueryEngine,
    session_id: &str,
    persisted: PersistedSession,
    explicit_model_override: Option<&str>,
) -> bool {
    if persisted.schema_version != session_persistence::CURRENT_SCHEMA_VERSION
        || persisted.session_id != session_id
        || chrono::DateTime::parse_from_rfc3339(&persisted.created_at).is_err()
        || chrono::DateTime::parse_from_rfc3339(&persisted.last_active).is_err()
    {
        crate::log_lifecycle!(
            warn,
            session_id = %session_id,
            "[session-registry] WARNING: rejected invalid snapshot for session {}",
            session_id
        );
        return false;
    }

    if persisted.cwd != engine.get_cwd().to_string_lossy() {
        crate::log_lifecycle!(
            warn,
            session_id = %session_id,
            "[session-registry] WARNING: rejected snapshot for session {}: cwd mismatch",
            session_id
        );
        return false;
    }

    // The explicit initialize model already lives on the engine (the factory
    // resolved it), so it wins by leaving the engine untouched. Otherwise the
    // operator's persisted per-session choice outranks the config default.
    let has_explicit_override = explicit_model_override.is_some_and(|m| !m.trim().is_empty());
    if !has_explicit_override {
        if let Some(model) = valid_persisted_model(&persisted.model) {
            engine.update_model(model);
        }
    }

    let has_messages = !persisted.messages.is_empty();
    let summary = persisted.memory_summary.filter(|s| !s.trim().is_empty());
    let has_summary = summary.is_some();
    if has_messages {
        engine.set_messages(persisted.messages);
    }
    // Seed the engine's session memory from the snapshot only when the
    // session's own .memory.md was empty at load time.  The snapshot's
    // summary is a copy of that file, so re-seeding onto a non-empty memory
    // would write stale content back over fresher summaries on every restore.
    if let Some(summary) = summary {
        let memory_empty = engine
            .get_session_memory()
            .as_ref()
            .is_none_or(|sm| sm.get().trim().is_empty());
        if memory_empty {
            engine.seed_session_memory(&summary).await;
        }
    }
    has_messages || has_summary
}

/// Error returned by [`SessionRegistry::clear_conversation`].
///
/// Distinguishes the retryable "a turn is in flight" case — callers map it
/// to a JSON-RPC `JSONRPC_SESSION_MUTATION_BUSY` (-32002) session-busy
/// error — from permanent failures.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ClearConversationError {
    /// A message turn is being processed; retry once it finishes.
    SessionBusy,
    /// The session is not attached to the registry.
    NotFound(String),
    /// Transcript truncation or post-clear snapshot persistence failed.
    Persistence(String),
}

impl std::fmt::Display for ClearConversationError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::SessionBusy => {
                write!(
                    f,
                    "session busy: cannot clear while a message is being processed"
                )
            }
            Self::NotFound(session_id) => {
                write!(f, "session {} not found in registry", session_id)
            }
            Self::Persistence(message) => f.write_str(message),
        }
    }
}

/// Global registry of shared sessions, keyed by session ID.
pub struct SessionRegistry {
    sessions: Mutex<HashMap<String, Arc<SharedSession>>>,
    lifecycle: Arc<Mutex<()>>,
    /// Directory for session persistence files (~/.kervan/sessions/).
    persistence_dir: PathBuf,
    /// Running totals from the retention pass, reported by `sessionsList` and
    /// `health` so the maintenance is observable instead of silent (#805).
    prune_stats: Mutex<PruneStats>,
    pub(crate) stall_threshold_secs: std::sync::atomic::AtomicU64,
    pub(crate) stall_ring: std::sync::Mutex<super::turn_progress::StallIncidentRing>,
}

/// Outcome counter for the retention pass. Process-scoped, not persisted:
/// after a restart the registry index is already pruned, so a lifetime total
/// from an earlier daemon would describe work this process did not do.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PruneStats {
    /// Session ids archived since this daemon started: registry rows removed
    /// from the index **plus** stale orphan transcripts moved out of the
    /// sessions directory.
    pub pruned_total: u64,
    /// Ids archived by the most recent pass (same definition).
    pub last_batch: usize,
    /// RFC 3339 timestamp of the most recent pass; `None` = never ran.
    pub last_prune_at: Option<String>,
}

impl SessionRegistry {
    /// Create an empty registry with the default persistence directory (#669).
    pub fn new() -> Self {
        Self::with_persistence_dir(session_persistence::default_sessions_dir().unwrap_or_default())
    }

    /// Create an empty registry with a custom persistence directory.
    /// Ensures the directory exists.
    pub fn with_persistence_dir(persistence_dir: PathBuf) -> Self {
        if let Err(e) = session_persistence::ensure_session_storage_dir(&persistence_dir) {
            crate::log_lifecycle!(
                warn,
                "[session-registry] WARNING: failed to create persistence dir {:?}: {}",
                persistence_dir,
                e
            );
        }
        Self {
            sessions: Mutex::new(HashMap::new()),
            lifecycle: Arc::new(Mutex::new(())),
            persistence_dir,
            prune_stats: Mutex::new(PruneStats::default()),
            stall_threshold_secs: std::sync::atomic::AtomicU64::new(
                super::turn_progress::DEFAULT_TURN_STALL_THRESHOLD_SECS,
            ),
            stall_ring: std::sync::Mutex::new(super::turn_progress::StallIncidentRing::default()),
        }
    }

    /// Get the persistence directory.
    pub fn persistence_dir(&self) -> &PathBuf {
        &self.persistence_dir
    }

    /// Look up or create a shared session.
    ///
    /// `config_factory` is called only when a new session needs to be created.
    /// A persisted snapshot is restored before a new session is returned.
    /// Returns `(session, is_new)` where `is_new` is `true` if a new session was created.
    pub async fn get_or_create(
        &self,
        session_id: &str,
        config_factory: impl FnOnce() -> QueryEngine,
    ) -> (Arc<SharedSession>, bool) {
        let (session, is_new, _, _) = self
            .get_or_create_with_restore(session_id, config_factory, None)
            .await;
        (session, is_new)
    }

    /// Look up or create a shared session and restore its snapshot before exposing it.
    ///
    /// `explicit_model_override` is the model the client supplied in `initialize`.
    /// When present it outranks the persisted model: the engine was built with it.
    ///
    /// The lifecycle lock remains held through restore, preventing another client
    /// from observing a newly created session with only partially restored state.
    pub async fn get_or_create_with_restore(
        &self,
        session_id: &str,
        config_factory: impl FnOnce() -> QueryEngine,
        explicit_model_override: Option<&str>,
    ) -> (Arc<SharedSession>, bool, bool, bool) {
        let _lifecycle_guard = self.lifecycle.lock().await;
        let mut sessions = self.sessions.lock().await;
        self.get_or_create_unlocked(
            &mut sessions,
            session_id,
            config_factory,
            explicit_model_override,
        )
        .await
    }

    async fn get_or_create_unlocked(
        &self,
        sessions: &mut HashMap<String, Arc<SharedSession>>,
        session_id: &str,
        config_factory: impl FnOnce() -> QueryEngine,
        explicit_model_override: Option<&str>,
    ) -> (Arc<SharedSession>, bool, bool, bool) {
        if let Some(existing) = sessions.get(session_id) {
            (Arc::clone(existing), false, false, false)
        } else {
            let mut engine = config_factory();
            let registry = session_persistence::load_registry(&self.persistence_dir);
            let created_at = registry
                .sessions
                .iter()
                .find(|e| e.session_id == session_id)
                .map(|e| e.created_at.clone());
            // An archived id is not a missing id: report it instead of silently
            // handing the caller a fresh, empty session (#810, #860).
            let mut archived = false;
            let resumed = match session_persistence::load_session_state_checked(
                &self.persistence_dir,
                session_id,
            ) {
                Ok(Some(persisted)) => {
                    restore_persisted_state(
                        &mut engine,
                        session_id,
                        persisted,
                        explicit_model_override,
                    )
                    .await
                }
                Ok(None) => false,
                Err(SessionLoadError::Archived { .. }) => {
                    archived = true;
                    crate::log_lifecycle!(
                        warn,
                        session_id = %session_id,
                        "Session id is archived, not missing; starting an empty session because the archived snapshot is not resumable"
                    );
                    false
                }
                Err(SessionLoadError::Unavailable { detail }) => {
                    crate::log_lifecycle!(
                        warn,
                        session_id = %session_id,
                        error = %detail,
                        "Could not read persisted session state; starting an empty session"
                    );
                    false
                }
            };
            let session = match created_at {
                Some(created) => Arc::new(SharedSession::with_created_at(engine, 256, created)),
                None => Arc::new(SharedSession::new(engine, 256)),
            };
            sessions.insert(session_id.to_string(), Arc::clone(&session));
            (session, true, resumed, archived)
        }
    }

    /// Atomically persist the current session, detach one client, and attach it
    /// to another session. The registry lifecycle lock covers the whole move.
    pub async fn switch_client(
        &self,
        current_id: &str,
        current_session: &Arc<SharedSession>,
        client_id: ClientId,
        target_id: &str,
        target_cwd: &Path,
        config_factory: impl FnOnce() -> QueryEngine,
    ) -> Result<
        (
            Arc<SharedSession>,
            ClientId,
            tokio::sync::broadcast::Receiver<(EngineEvent, Option<ClientId>)>,
        ),
        String,
    > {
        if current_id == target_id {
            return Err("target session is already active".to_string());
        }

        let _lifecycle_guard = self.lifecycle.lock().await;
        if current_session.has_active_submitter().await {
            return Err(
                "session busy: cannot switch cwd while a message is being processed".to_string(),
            );
        }

        {
            let sessions = self.sessions.lock().await;
            if !sessions
                .get(current_id)
                .is_some_and(|session| Arc::ptr_eq(session, current_session))
            {
                return Err("current session is no longer attached".to_string());
            }
        }

        let mut sessions = self.sessions.lock().await;
        let (target_session, target_is_new, _, _) = self
            .get_or_create_unlocked(&mut sessions, target_id, config_factory, None)
            .await;
        drop(sessions);
        if target_session.engine_read().await.get_cwd() != target_cwd {
            if target_is_new {
                self.sessions.lock().await.remove(target_id);
            }
            return Err("target session identity does not match its working directory".to_string());
        }

        if let Err(error) = self.persist_session(current_id).await {
            if target_is_new {
                self.sessions.lock().await.remove(target_id);
            }
            return Err(error);
        }

        let Some(no_clients) = current_session.detach_client(client_id).await else {
            if target_is_new {
                self.sessions.lock().await.remove(target_id);
            }
            return Err("current client is no longer attached".to_string());
        };

        let mut sessions = self.sessions.lock().await;
        if no_clients && current_id != "home" {
            sessions.remove(current_id);
        }
        let (new_client_id, broadcast_rx) = target_session.add_client().await;
        Ok((target_session, new_client_id, broadcast_rx))
    }

    /// Remove a session from the registry. The permanent "home" session is never evicted.
    pub async fn remove(&self, session_id: &str) {
        if session_id != "home" {
            let _lifecycle_guard = self.lifecycle.lock().await;
            self.sessions.lock().await.remove(session_id);
        }
    }

    /// Remove a session while the caller holds the last-client cleanup guard.
    /// The permanent "home" session is never evicted.
    pub async fn remove_after_last_client_cleanup(&self, session_id: &str) {
        if session_id != "home" {
            self.sessions.lock().await.remove(session_id);
        }
    }

    /// Serialize last-client cleanup with new session acquisition.
    pub async fn acquire_last_client_cleanup(
        &self,
        session_id: &str,
        session: &Arc<SharedSession>,
    ) -> Option<tokio::sync::OwnedMutexGuard<()>> {
        let guard = Arc::clone(&self.lifecycle).lock_owned().await;
        if session.client_count().await != 0 {
            return None;
        }
        let sessions = self.sessions.lock().await;
        if sessions
            .get(session_id)
            .is_some_and(|current| Arc::ptr_eq(current, session))
        {
            Some(guard)
        } else {
            None
        }
    }

    /// Check whether a session exists in the registry, or fetch its handle.
    pub async fn contains(&self, session_id: &str) -> bool {
        self.sessions.lock().await.contains_key(session_id)
    }
    pub async fn get(&self, session_id: &str) -> Option<Arc<SharedSession>> {
        self.sessions.lock().await.get(session_id).cloned()
    }

    /// Snapshot live sessions under a short lock before reading session state (#776).
    pub async fn live_sessions(&self) -> Vec<(String, Arc<SharedSession>)> {
        let sessions = self.sessions.lock().await;
        sessions
            .iter()
            .map(|(id, session)| (id.clone(), Arc::clone(session)))
            .collect()
    }

    /// Session ids held in memory — retention preserves these from archival (#805).
    pub async fn live_session_ids(&self) -> HashSet<String> {
        self.sessions.lock().await.keys().cloned().collect()
    }

    /// Hold the registry lifecycle lock for one maintenance pass.
    ///
    /// `get_or_create_with_restore` takes this same lock before it loads a
    /// snapshot, so a restore cannot interleave with a pass that has already
    /// snapshotted the live set — a row archived mid-restore would come back
    /// as an empty session, its history sitting in `archive/` where nothing
    /// reads it (#805). `pub(crate)`: only maintenance code has a reason to
    /// hold the lifecycle lock for a whole pass.
    pub(crate) async fn lifecycle_guard(&self) -> tokio::sync::MutexGuard<'_, ()> {
        self.lifecycle.lock().await
    }

    /// Current retention counters (#805).
    pub async fn prune_stats(&self) -> PruneStats {
        self.prune_stats.lock().await.clone()
    }

    /// Record one retention pass: how many rows it removed, and when.
    pub async fn record_prune(&self, batch: usize, at: String) {
        let mut stats = self.prune_stats.lock().await;
        stats.pruned_total += batch as u64;
        stats.last_batch = batch;
        stats.last_prune_at = Some(at);
    }

    // ── Persistence Methods ──

    /// Persist a session's conversation state to disk (called after each turn).
    ///
    /// Serializes messages + metadata to `<session_id>.json` using atomic write.
    /// Also updates the registry index's `last_active` timestamp.
    ///
    /// Errors are logged but do not crash the daemon. Returns `Ok(())` on success.
    pub async fn persist_session(&self, session_id: &str) -> Result<(), String> {
        let sessions = self.sessions.lock().await;
        let session = match sessions.get(session_id) {
            Some(s) => Arc::clone(s),
            None => return Err(format!("session {} not found in registry", session_id)),
        };
        drop(sessions); // release lock before acquiring engine read lock

        let engine = session.engine_read().await;
        let messages = engine.get_messages().to_vec();
        let cwd = engine.get_cwd().to_string_lossy().to_string();
        let model = engine.get_model().to_string();
        let memory_summary = engine.get_session_memory().as_ref().map(|sm| sm.get());

        let now = Utc::now().to_rfc3339();
        // Use created_at from existing registry entry, or now for new sessions
        let registry = session_persistence::load_registry_async(self.persistence_dir.clone()).await;
        let existing = registry
            .sessions
            .iter()
            .find(|e| e.session_id == session_id);
        let created_at = existing
            .map(|e| e.created_at.clone())
            .unwrap_or_else(|| now.clone());
        let session_type = existing
            .map(|e| e.session_type)
            .unwrap_or(session_persistence::SessionType::User);
        let parent_id = existing.and_then(|e| e.parent_id.clone());

        let state = PersistedSession {
            schema_version: session_persistence::CURRENT_SCHEMA_VERSION,
            session_id: session_id.to_string(),
            cwd,
            model,
            created_at,
            last_active: now,
            messages,
            memory_summary,
            session_type,
            parent_id,
        };

        // Keep the read lock through the disk write so a concurrent turn cannot
        // publish a newer in-memory state before this snapshot is persisted.
        session_persistence::persist_session_state_async(self.persistence_dir.clone(), state).await.map_err(|e| {
            let msg = format!(
                "Cannot persist session {} because {}. To fix, retry persistence and inspect the sessions directory permissions and available space.",
                session_id, e
            );
            crate::log_lifecycle!(warn, session_id = %session_id, "[session-registry] WARNING: {}", msg);
            msg
        })
    }

    /// Get user/home session IDs from the registry index (on disk), ordered by
    /// last activity ascending so a bounded tail keeps the newest sessions.
    /// Ephemeral TeamAgent sessions are filtered out from default listings.
    /// The registry read runs on the blocking pool: it is file I/O and must
    /// not park an async worker.
    pub async fn list_persisted_sessions(&self) -> Vec<(String, String)> {
        let persistence_dir = self.persistence_dir.clone();
        tokio::task::spawn_blocking(move || {
            let index = session_persistence::load_registry(&persistence_dir);
            let mut entries = index.list_sessions();
            entries.sort_by(|left, right| {
                left.last_active
                    .cmp(&right.last_active)
                    .then_with(|| left.created_at.cmp(&right.created_at))
            });
            entries
                .into_iter()
                .map(|e| (e.session_id.clone(), e.cwd.clone()))
                .collect()
        })
        .await
        .unwrap_or_else(|error| {
            crate::log_lifecycle!(
                warn,
                "[session-registry] WARNING: persisted session list failed: {error}"
            );
            Vec::new()
        })
    }

    /// Delete a session's persisted state from disk.
    pub fn delete_persisted_session(&self, session_id: &str) {
        if let Err(e) = session_persistence::delete_session(&self.persistence_dir, session_id) {
            crate::log_lifecycle!(
                warn,
                session_id = %session_id,
                "[session-registry] WARNING: failed to delete persisted session {}: {}",
                session_id,
                e
            );
        }
    }

    /// Reset a session's persisted conversation: empty the in-memory
    /// messages, truncate the JSONL transcript, and write a fresh snapshot.
    /// Long-term memory files (`{id}.memory.md`, the shared memory store)
    /// are intentionally kept — clearing is about the conversation, not the
    /// project's knowledge. Returns the number of messages removed.
    pub async fn clear_conversation(
        &self,
        session_id: &str,
    ) -> Result<usize, ClearConversationError> {
        let sessions = self.sessions.lock().await;
        let session = match sessions.get(session_id) {
            Some(s) => Arc::clone(s),
            None => return Err(ClearConversationError::NotFound(session_id.to_string())),
        };
        drop(sessions); // release registry lock before acquiring engine write lock

        let removed = {
            let mut engine = session.engine_write().await;
            // #424: check-and-clear under the same engine write lock. A
            // turn's submitter slot is acquired *before* the turn re-acquires
            // this lock to run `sync_messages`, so observing no submitter
            // here guarantees no in-flight turn can copy pre-clear history
            // back after the reset (check-then-act race with a second
            // client's `submit_message`). The submitter mutex is never held
            // across an await point, so this brief lock cannot deadlock.
            if session.has_active_submitter().await {
                return Err(ClearConversationError::SessionBusy);
            }
            let removed = engine.get_messages().len();
            engine.set_messages(Vec::new());
            removed
        };

        session_persistence::reset_transcript_async(
            self.persistence_dir.clone(),
            session_id.to_string(),
        )
        .await
        .map_err(|e| {
            ClearConversationError::Persistence(format!(
                "could not reset transcript for {}: {}",
                session_id, e
            ))
        })?;
        self.persist_session(session_id)
            .await
            .map_err(ClearConversationError::Persistence)?;

        Ok(removed)
    }

    /// Persist all currently in-memory sessions to disk.
    /// Useful for graceful shutdown (SIGTERM/SIGINT handlers).
    pub async fn persist_all(&self) {
        let session_ids: Vec<String> = {
            let sessions = self.sessions.lock().await;
            sessions.keys().cloned().collect()
        };

        let results = futures::future::join_all(
            session_ids
                .iter()
                .map(|sid| async move { (sid, self.persist_session(sid).await) }),
        )
        .await;

        for (sid, res) in results {
            if let Err(e) = res {
                crate::log_lifecycle!(
                    warn,
                    session_id = %sid,
                    "[session-registry] WARNING: persist_all failed for {}: {}",
                    sid,
                    e
                );
            }
        }
        crate::log_lifecycle!(
            info,
            "[session-registry] Persisted {} sessions to disk",
            session_ids.len()
        );
    }
}

impl Default for SessionRegistry {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::super::query_engine::MicroCompactConfig;
    use super::*;
    use crate::api::client::ApiClientConfig;
    use crate::api::unified::UnifiedClient;
    use crate::engine::query_engine::ThinkingConfig;
    use crate::test_support::CanonTestDir;
    use std::path::PathBuf;

    pub(crate) fn make_engine(cwd: PathBuf, session_id: &str) -> QueryEngine {
        QueryEngine::new(make_engine_config(cwd, session_id, None))
    }

    fn make_engine_config(
        cwd: PathBuf,
        session_id: &str,
        session_memory: Option<Arc<crate::engine::session_memory::SessionMemory>>,
    ) -> crate::engine::query_engine::QueryEngineConfig {
        crate::engine::query_engine::QueryEngineConfig {
            cwd,
            tool_registry: None,
            tools: vec![],
            excluded_tools: vec![],
            api_client: Arc::new(UnifiedClient::new_anthropic(ApiClientConfig {
                api_key: "test-key".to_string(),
                base_url: None,
                max_retries: None,
                api_path: None,
            })),
            model: "test-model".to_string(),
            thinking_config: ThinkingConfig::Disabled,
            max_turns: None,
            max_budget_usd: None,
            verbose: false,
            custom_system_prompt: None,
            append_system_prompt: None,
            session_id: Some(session_id.to_string()),
            fallback_models: vec![],
            max_retries_per_model: 1,
            context_window: 200_000,
            auto_compact_threshold_ratio: 0.7,
            parent_turn_id: None,
            max_tokens: 16_384,
            micro_compact: MicroCompactConfig::default(),
            max_tokens_budget: None,
            agent_label: None,
            team_id: None,
            task_id: None,
            session_memory,
            file_cache: None,
            tool_result_store: None,
            permission: None,
            telemetry: None,
            evolution: None,
            memory_store: None,
            tool_health: None,
            sessions_dir: None,
            api_timeout_secs: 0,
        }
    }

    /// Engine whose session memory is bound to a throwaway sessions dir;
    /// returns the memory handle for pre-seeding and assertions.
    fn make_engine_with_memory(
        cwd: PathBuf,
        session_id: &str,
        sessions_dir: &CanonTestDir,
    ) -> (
        QueryEngine,
        Arc<crate::engine::session_memory::SessionMemory>,
    ) {
        let sm = Arc::new(crate::engine::session_memory::SessionMemory::load_in(
            sessions_dir.path(),
            session_id,
        ));
        let engine = QueryEngine::new(make_engine_config(cwd, session_id, Some(Arc::clone(&sm))));
        (engine, sm)
    }

    fn make_persisted(
        session_id: &str,
        cwd: &std::path::Path,
        memory_summary: Option<String>,
    ) -> PersistedSession {
        PersistedSession {
            schema_version: session_persistence::CURRENT_SCHEMA_VERSION,
            session_id: session_id.to_string(),
            cwd: cwd.to_string_lossy().to_string(),
            model: "test-model".to_string(),
            created_at: chrono::Utc::now().to_rfc3339(),
            last_active: chrono::Utc::now().to_rfc3339(),
            messages: Vec::new(),
            memory_summary,
            session_type: session_persistence::SessionType::User,
            parent_id: None,
        }
    }

    #[tokio::test]
    async fn restore_seeds_snapshot_summary_when_memory_file_is_empty() {
        let dir = CanonTestDir::new();
        let cwd = dir.path().join("proj");
        let (mut engine, sm) = make_engine_with_memory(cwd.clone(), "sess-a", &dir);

        let summary = "## Stale snapshot summary\n- rebase in progress".to_string();
        let restored = restore_persisted_state(
            &mut engine,
            "sess-a",
            make_persisted("sess-a", &cwd, Some(summary.clone())),
            None,
        )
        .await;

        assert!(restored);
        assert_eq!(sm.get(), summary);
        // Seeding persisted the recovered summary so the next boot finds it.
        assert_eq!(std::fs::read_to_string(sm.file_path()).unwrap(), summary);
    }

    #[tokio::test]
    async fn restore_never_overwrites_fresher_memory_with_stale_snapshot() {
        let dir = CanonTestDir::new();
        let cwd = dir.path().join("proj");
        let (mut engine, sm) = make_engine_with_memory(cwd.clone(), "sess-b", &dir);

        let fresh = "## Fresh summary\n- reflects the latest turns".to_string();
        sm.update(fresh.clone()).await;

        let restored = restore_persisted_state(
            &mut engine,
            "sess-b",
            make_persisted(
                "sess-b",
                &cwd,
                Some("## Stale snapshot\n- from an old boot".to_string()),
            ),
            None,
        )
        .await;

        assert!(restored);
        assert_eq!(sm.get(), fresh);
        assert_eq!(std::fs::read_to_string(sm.file_path()).unwrap(), fresh);
    }

    fn make_registry() -> (CanonTestDir, SessionRegistry, PathBuf, PathBuf) {
        let dir = CanonTestDir::new();
        let registry = SessionRegistry::with_persistence_dir(dir.path().join("sessions"));
        let current_cwd = dir.path().join("current");
        let target_cwd = dir.path().join("target");
        std::fs::create_dir_all(&current_cwd).unwrap();
        std::fs::create_dir_all(&target_cwd).unwrap();
        (dir, registry, current_cwd, target_cwd)
    }

    #[tokio::test]
    async fn switch_client_rejects_busy_session_without_detaching_client() {
        let (_dir, registry, current_cwd, target_cwd) = make_registry();
        let current = registry
            .get_or_create("current", || make_engine(current_cwd.clone(), "current"))
            .await
            .0;
        let (client_id, _rx) = current.add_client().await;
        assert!(current.try_acquire_submitter(client_id).await);

        let result = registry
            .switch_client(
                "current",
                &current,
                client_id,
                "target",
                &target_cwd,
                || make_engine(target_cwd.clone(), "target"),
            )
            .await;

        assert!(result.is_err());
        assert_eq!(current.client_count().await, 1);
        assert!(registry.contains("current").await);
        assert!(!registry.contains("target").await);
    }

    #[tokio::test]
    async fn switch_client_rejects_target_identity_mismatch_without_detaching_client() {
        let (_dir, registry, current_cwd, target_cwd) = make_registry();
        let current = registry
            .get_or_create("current", || make_engine(current_cwd.clone(), "current"))
            .await
            .0;
        let (client_id, _rx) = current.add_client().await;
        let (_other_client_id, _other_rx) = current.add_client().await;

        let result = registry
            .switch_client(
                "current",
                &current,
                client_id,
                "target",
                &target_cwd,
                || make_engine(current_cwd.clone(), "target"),
            )
            .await;

        assert!(result.is_err());
        assert_eq!(current.client_count().await, 2);
        assert!(registry.contains("current").await);
        assert!(!registry.contains("target").await);
    }

    #[tokio::test]
    async fn switch_client_persists_old_session_and_attaches_target_client() {
        let (_dir, registry, current_cwd, target_cwd) = make_registry();
        let current = registry
            .get_or_create("current", || make_engine(current_cwd.clone(), "current"))
            .await
            .0;
        let (client_id, _rx) = current.add_client().await;
        let (_other_client_id, _other_rx) = current.add_client().await;

        let (target, new_client_id, _rx) = registry
            .switch_client(
                "current",
                &current,
                client_id,
                "target",
                &target_cwd,
                || make_engine(target_cwd.clone(), "target"),
            )
            .await
            .unwrap();

        assert_eq!(current.client_count().await, 1);
        assert_eq!(target.client_count().await, 1);
        assert_eq!(new_client_id, 1);
        assert!(registry.contains("current").await);
        assert!(registry.contains("target").await);
        assert_eq!(
            session_persistence::load_session_state(&registry.persistence_dir, "current")
                .unwrap()
                .cwd,
            current_cwd.to_string_lossy()
        );
    }

    #[tokio::test]
    async fn concurrent_switches_allow_only_one_client_transition() {
        let (_dir, registry, current_cwd, target_cwd) = make_registry();
        let current = registry
            .get_or_create("current", || make_engine(current_cwd.clone(), "current"))
            .await
            .0;
        let (client_id, _rx) = current.add_client().await;

        let first = registry.switch_client(
            "current",
            &current,
            client_id,
            "target",
            &target_cwd,
            || make_engine(target_cwd.clone(), "target"),
        );
        let second = registry.switch_client(
            "current",
            &current,
            client_id,
            "target",
            &target_cwd,
            || make_engine(target_cwd.clone(), "target"),
        );
        let (first_result, second_result) = tokio::join!(first, second);

        assert_eq!(first_result.is_ok() as u8 + second_result.is_ok() as u8, 1);
        assert!(!registry.contains("current").await);
        assert!(registry.contains("target").await);
        let target = registry
            .get_or_create("target", || make_engine(target_cwd, "target"))
            .await
            .0;
        assert_eq!(target.client_count().await, 1);
    }

    #[tokio::test]
    async fn test_home_session_survives_project_switch() {
        let (_dir, registry, home_cwd, target_cwd) = make_registry();
        let home = registry
            .get_or_create("home", || make_engine(home_cwd.clone(), "home"))
            .await
            .0;
        let (client_id, _rx) = home.add_client().await;
        assert_eq!(home.client_count().await, 1);

        let (target, new_client_id, _rx) = registry
            .switch_client("home", &home, client_id, "target", &target_cwd, || {
                make_engine(target_cwd.clone(), "target")
            })
            .await
            .unwrap();

        assert_eq!(home.client_count().await, 0);
        assert_eq!(target.client_count().await, 1);
        assert_eq!(new_client_id, 1);
        // Home session must remain in memory even when it has 0 clients attached!
        assert!(registry.contains("home").await);
        assert!(registry.contains("target").await);

        // Even an explicit remove or last_client_cleanup call will not evict "home"
        registry.remove("home").await;
        assert!(registry.contains("home").await);
        registry.remove_after_last_client_cleanup("home").await;
        assert!(registry.contains("home").await);
    }

    #[tokio::test]
    async fn persist_all_persists_multiple_sessions_in_parallel() {
        let (_dir, registry, current_cwd, target_cwd) = make_registry();
        let _s1 = registry
            .get_or_create("s1", || make_engine(current_cwd.clone(), "s1"))
            .await;
        let _s2 = registry
            .get_or_create("s2", || make_engine(target_cwd.clone(), "s2"))
            .await;

        registry.persist_all().await;

        assert!(session_persistence::load_session_state(&registry.persistence_dir, "s1").is_some());
        assert!(session_persistence::load_session_state(&registry.persistence_dir, "s2").is_some());
    }

    #[tokio::test]
    async fn clear_conversation_empties_messages_and_resets_disk() {
        let (_dir, registry, cwd, _) = make_registry();
        let (session, _) = registry
            .get_or_create("clear-me", || make_engine(cwd, "clear-me"))
            .await;
        session
            .engine_write()
            .await
            .set_messages(vec![crate::models::message::Message {
                uuid: uuid::Uuid::new_v4().to_string(),
                timestamp: chrono::Utc::now().to_rfc3339(),
                content: crate::models::message::MessageContent::User {
                    message: crate::models::message::ApiUserMessage {
                        role: "user".to_string(),
                        content: serde_json::Value::String("hello".to_string()),
                    },
                    is_meta: false,
                    tool_use_result: None,
                },
            }]);

        let removed = registry.clear_conversation("clear-me").await.unwrap();
        assert_eq!(removed, 1);
        assert!(session.engine_read().await.get_messages().is_empty());

        // Snapshot now holds zero messages; transcript was truncated.
        let persisted =
            session_persistence::load_session_state(&registry.persistence_dir, "clear-me")
                .expect("snapshot persisted");
        assert!(persisted.messages.is_empty());
        let transcript = session_persistence::session_artifact_path(
            registry.persistence_dir(),
            "clear-me",
            "jsonl",
        )
        .unwrap();
        assert_eq!(std::fs::read_to_string(transcript).unwrap_or_default(), "");

        // Unknown sessions are reported, not silently cleared.
        assert!(registry.clear_conversation("no-such").await.is_err());
    }

    #[tokio::test]
    async fn clear_conversation_rejects_busy_session_without_clearing() {
        let (_dir, registry, cwd, _) = make_registry();
        let (session, _) = registry
            .get_or_create("busy-clear", || make_engine(cwd, "busy-clear"))
            .await;
        session
            .engine_write()
            .await
            .set_messages(vec![crate::models::message::Message {
                uuid: uuid::Uuid::new_v4().to_string(),
                timestamp: chrono::Utc::now().to_rfc3339(),
                content: crate::models::message::MessageContent::User {
                    message: crate::models::message::ApiUserMessage {
                        role: "user".to_string(),
                        content: serde_json::Value::String("hello".to_string()),
                    },
                    is_meta: false,
                    tool_use_result: None,
                },
            }]);
        let (client_id, _rx) = session.add_client().await;
        assert!(session.try_acquire_submitter(client_id).await);

        // A submitter acquired between the caller's fast-path check and the
        // clear must abort the reset (check-and-act under the engine write
        // lock), not race it.
        let result = registry.clear_conversation("busy-clear").await;
        assert_eq!(result, Err(ClearConversationError::SessionBusy));

        // Nothing was cleared: memory is intact and no snapshot was written.
        assert_eq!(session.engine_read().await.get_messages().len(), 1);
        let transcript = session_persistence::session_artifact_path(
            registry.persistence_dir(),
            "busy-clear",
            "jsonl",
        )
        .unwrap();
        assert!(!transcript.exists());
        assert!(
            session_persistence::load_session_state(&registry.persistence_dir, "busy-clear")
                .is_none()
        );

        // After the turn releases the submitter, the clear succeeds.
        session.release_submitter(client_id).await;
        let removed = registry.clear_conversation("busy-clear").await.unwrap();
        assert_eq!(removed, 1);
        assert!(session.engine_read().await.get_messages().is_empty());
    }

    #[tokio::test]
    async fn terminal_handoff_is_consumed_once_by_owner() {
        let (_dir, registry, cwd, _) = make_registry();
        let (session, _) = registry
            .get_or_create("handoff", || make_engine(cwd, "handoff"))
            .await;
        let (submitter, _) = session.add_client().await;
        let (observer, _) = session.add_client().await;

        session.arm_terminal_handoff(submitter).await;

        // The submitting client's broadcast task consumes the hand-off.
        assert!(session.take_terminal_handoff(submitter).await);
        // Consumed exactly once — a second terminal event in the same turn
        // (e.g. Result followed by Error) is written normally.
        assert!(!session.take_terminal_handoff(submitter).await);

        // Re-arm for the next turn; a foreign client's take must not touch
        // the flag nor steal it.
        session.arm_terminal_handoff(submitter).await;
        assert!(!session.take_terminal_handoff(observer).await);
        assert!(session.take_terminal_handoff(submitter).await);
    }

    #[tokio::test]
    async fn terminal_handoff_survives_foreign_take_and_clears_on_detach() {
        let (_dir, registry, cwd, _) = make_registry();
        let (session, _) = registry
            .get_or_create("handoff2", || make_engine(cwd, "handoff2"))
            .await;
        let (submitter, _) = session.add_client().await;
        let (observer, _) = session.add_client().await;

        session.arm_terminal_handoff(submitter).await;
        // Observer sees the terminal event first: not its hand-off, flag
        // stays armed for the submitter's own task.
        assert!(!session.take_terminal_handoff(observer).await);
        assert!(session.take_terminal_handoff(submitter).await);

        // A client that disconnects between arm and take clears the flag so
        // a later re-used client id cannot have its terminal event skipped.
        session.arm_terminal_handoff(submitter).await;
        session.remove_client(submitter).await;
        assert!(!session.take_terminal_handoff(submitter).await);
        assert!(!session.take_terminal_handoff(observer).await);
    }

    // --- ownership-stamped broadcast (audit F4) ---

    #[tokio::test]
    async fn broadcast_as_delivers_event_with_owner() {
        let dir = CanonTestDir::new();
        let session = SharedSession::new(make_engine(dir.path().to_path_buf(), "own-a"), 16);
        let (_, mut rx) = session.add_client().await;
        let (owner, _) = session.add_client().await;

        session.broadcast_as(
            EngineEvent::AssistantChunk {
                content: "hi".to_string(),
                tool_use_id: None,
            },
            Some(owner),
        );

        let (event, got) = rx.recv().await.expect("event delivered");
        let is_ours =
            matches!(event, EngineEvent::AssistantChunk { ref content, .. } if content == "hi");
        assert!(is_ours, "unexpected event payload");
        assert_eq!(got, Some(owner));
    }

    #[tokio::test]
    async fn broadcast_as_none_delivers_event_untagged() {
        let dir = CanonTestDir::new();
        let session = SharedSession::new(make_engine(dir.path().to_path_buf(), "own-b"), 16);
        let (_, mut rx) = session.add_client().await;

        session.broadcast_as(
            EngineEvent::Progress {
                tool_use_id: "tu_1".to_string(),
                data: serde_json::json!({"percent": 50}),
            },
            None,
        );

        let (event, owner) = rx.recv().await.expect("event delivered");
        assert!(matches!(event, EngineEvent::Progress { .. }));
        assert_eq!(owner, None, "background broadcast must stay untagged");
    }

    /// #805 acceptance: an eight-day-old row that belongs to a session this
    /// process holds in memory is *not* stale — it is live, and the retention
    /// pass must leave it (and its files) alone while removing the dead one.
    #[tokio::test]
    async fn retention_pass_keeps_the_live_session_and_prunes_the_dead_one() {
        let (dir, registry, current_cwd, _target) = make_registry();
        let sessions_dir = registry.persistence_dir().clone();
        let (session, is_new) = registry
            .get_or_create("live-1", || make_engine(current_cwd.clone(), "live-1"))
            .await;
        assert!(is_new, "fixture: a brand-new in-memory session");
        let mut stale = make_persisted("live-1", &current_cwd, None);
        stale.created_at = (chrono::Utc::now() - chrono::Duration::days(8)).to_rfc3339();
        stale.last_active = stale.created_at.clone();
        session_persistence::persist_session_state(&sessions_dir, &stale).unwrap();
        let mut dead = make_persisted("dead-1", &current_cwd, None);
        dead.created_at = stale.created_at.clone();
        dead.last_active = stale.last_active.clone();
        session_persistence::persist_session_state(&sessions_dir, &dead).unwrap();
        assert_eq!(
            registry.live_session_ids().await,
            ["live-1".to_string()].into()
        );
        assert_eq!(session.client_count().await, 0, "idle is still live");

        let policy = crate::engine::session_maintenance::PrunePolicy::default();
        let pruned = crate::engine::session_maintenance::prune_once(&registry, &policy).await;

        assert_eq!(pruned, vec!["dead-1".to_string()]);
        let index = session_persistence::load_registry(&sessions_dir);
        let ids: Vec<String> = index
            .sessions
            .iter()
            .map(|e| e.session_id.clone())
            .collect();
        assert_eq!(ids, vec!["live-1".to_string()]);
        assert!(sessions_dir.join("live-1.json").exists());
        assert_eq!(registry.prune_stats().await.pruned_total, 1);
        let _ = dir;
    }

    #[tokio::test]
    async fn an_archived_session_is_reported_instead_of_loaded_as_empty() {
        let dir = tempfile::tempdir().expect("tempdir");
        let sessions_dir = dir.path().join("sessions");
        let registry = SessionRegistry::with_persistence_dir(sessions_dir.clone());
        let archive = sessions_dir.join("archive");
        std::fs::create_dir_all(&archive).expect("archive dir");
        std::fs::write(archive.join("old-1.json"), "{}").expect("archived snapshot");
        let cwd = dir.path().join("proj");
        std::fs::create_dir_all(&cwd).unwrap();

        let (_session, is_new, resumed, archived) = registry
            .get_or_create_with_restore("old-1", || make_engine(cwd.clone(), "old-1"), None)
            .await;
        assert!(is_new, "an archived id is re-created as a live session");
        assert!(!resumed, "the archived snapshot is not resumable");
        assert!(
            archived,
            "the initialize result must be able to distinguish archived from brand-new"
        );

        let (_session, is_new, resumed, archived) = registry
            .get_or_create_with_restore("never-seen", || make_engine(cwd, "never-seen"), None)
            .await;
        assert!(is_new);
        assert!(!resumed);
        assert!(!archived, "a genuinely missing session is not archived");
    }

    fn make_engine_with_model(cwd: PathBuf, session_id: &str, model: &str) -> QueryEngine {
        let mut config = make_engine_config(cwd, session_id, None);
        config.model = model.to_string();
        QueryEngine::new(config)
    }

    /// #944 follow-up: a model chosen with `switchModel` must survive a daemon
    /// restart. Persist through the registry, then recreate both registry and
    /// engine from the same temp dir to emulate the next boot.
    #[tokio::test]
    async fn restore_applies_persisted_model_after_simulated_restart() {
        let dir = CanonTestDir::new();
        let cwd = dir.path().join("proj");
        std::fs::create_dir_all(&cwd).unwrap();
        let sessions_dir = dir.path().join("sessions");
        let chosen = "hy4-flash";

        let first = SessionRegistry::with_persistence_dir(sessions_dir.clone());
        let (session, _) = first
            .get_or_create("restart-s", || make_engine(cwd.clone(), "restart-s"))
            .await;
        assert_eq!(
            session.engine_read().await.get_model(),
            "test-model",
            "fixture"
        );
        session
            .engine_write()
            .await
            .update_model(chosen.to_string());
        first.persist_session("restart-s").await.expect("persist");
        drop(session);
        drop(first);

        let second = SessionRegistry::with_persistence_dir(sessions_dir);
        let (restored, is_new, _, _) = second
            .get_or_create_with_restore("restart-s", || make_engine(cwd, "restart-s"), None)
            .await;
        assert!(is_new, "simulated restart has no in-memory sessions");
        assert_eq!(restored.engine_read().await.get_model(), chosen);
    }

    /// An explicit `initialize` model is already on the engine built by the
    /// config factory; it must outrank the persisted per-session choice.
    #[tokio::test]
    async fn restore_keeps_explicit_model_over_persisted_choice() {
        let dir = CanonTestDir::new();
        let cwd = dir.path().join("proj");
        std::fs::create_dir_all(&cwd).unwrap();
        let sessions_dir = dir.path().join("sessions");
        let mut state = make_persisted("override-s", &cwd, None);
        state.model = "persisted-choice".to_string();
        session_persistence::persist_session_state(&sessions_dir, &state).unwrap();

        let registry = SessionRegistry::with_persistence_dir(sessions_dir);
        let (session, _, _, _) = registry
            .get_or_create_with_restore(
                "override-s",
                || make_engine_with_model(cwd, "override-s", "explicit-model"),
                Some("explicit-model"),
            )
            .await;
        assert_eq!(session.engine_read().await.get_model(), "explicit-model");
    }

    /// Empty, whitespace-only, and multi-line persisted values must never
    /// displace a valid engine default.
    #[tokio::test]
    async fn restore_ignores_invalid_persisted_model() {
        let dir = CanonTestDir::new();
        let cwd = dir.path().join("proj");
        std::fs::create_dir_all(&cwd).unwrap();
        let sessions_dir = dir.path().join("sessions");
        for (id, model) in [("empty-s", ""), ("blank-s", " \n"), ("multi-s", "a\nb")] {
            let mut state = make_persisted(id, &cwd, None);
            state.model = model.to_string();
            session_persistence::persist_session_state(&sessions_dir, &state).unwrap();
            let registry = SessionRegistry::with_persistence_dir(sessions_dir.clone());
            let (session, _, _, _) = registry
                .get_or_create_with_restore(id, || make_engine(cwd.clone(), id), None)
                .await;
            assert_eq!(
                session.engine_read().await.get_model(),
                "test-model",
                "persisted model {model:?} must not win"
            );
        }
    }
}
