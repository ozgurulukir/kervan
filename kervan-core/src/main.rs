#![allow(clippy::ptr_arg)]

#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

use kervan_core::ipc::protocol::{JSONRPC_INVALID_PARAMS, JSONRPC_INVALID_REQUEST};
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

pub(crate) use ipc::protocol::IPC_PROTOCOL_VERSION;
/// Poll interval while waiting for a turn's submit-drain task to finish.
const SUBMIT_DRAIN_POLL_MS: u64 = 100;
/// Poll interval for the service supervisor watching the daemon subprocess.
#[cfg(windows)]
const SERVICE_CHILD_POLL_MS: u64 = 500;
use std::path::PathBuf;
use tokio::sync::Mutex as TokioMutex;

use kervan_core::{api, brand, config, engine, ipc, models, permissions, state, tools};

mod mesh_cli;
mod recovery;
mod shared_client;
mod skills_cli;
mod startup;
mod trust_cli;
mod trust_gate;

#[cfg(target_os = "windows")]
mod windows_service;

use api::unified::UnifiedClient;
use config::KervanConfig;
use engine::query_engine::{QueryEngine, QueryEngineConfig, ThinkingConfig};
use engine::shared_session::{ClientId, SessionRegistry, SharedSession};
use engine::task_manager::TaskManager;
use ipc::server::{IpcConnection, IpcWriter};
use permissions::gate::PermissionGate;
use permissions::PermissionBridge;
use state::manager::StateManager;

/// Shared state cloned into each spawned client task.
#[derive(Clone)]
struct SharedState {
    tool_registry: tools::registry::ToolRegistryHandle,
    api_client: Arc<UnifiedClient>,
    permission_gate: PermissionGate,
    permission_manager: Arc<tokio::sync::RwLock<permissions::manager::PermissionManager>>,
    /// Out-of-cwd directories Glob/Grep may search (config seed + live grants).
    granted_dirs: permissions::GrantedSearchDirs,
    /// Out-of-cwd directories FileWrite/FileEdit may write (config seed +
    /// live grants). Distinct list: read grants never widen the write boundary.
    granted_write_dirs: permissions::GrantedWriteDirs,
    /// Daemon-wide tool-health tracker (failure accumulation + Disabled blocking).
    tool_health: std::sync::Arc<engine::tool_health::ToolHealthTracker>,
    task_manager: Arc<TaskManager>,
    state_manager: Arc<StateManager>,
    kervan_config: Arc<std::sync::RwLock<KervanConfig>>,
    cli_thinking_config: ThinkingConfig,
    _cli_resume_session_id: Option<String>,
    should_exit: Arc<AtomicBool>,
    /// Ensures `graceful_stop` runs exactly once even when the SIGTERM handler
    /// and the main accept-loop exit race each other. Behind an `Arc` because
    /// `SharedState` is cloned into each task and the clones must share it.
    shutdown_done: Arc<tokio::sync::OnceCell<()>>,
    session_registry: Arc<SessionRegistry>,
    /// Process start time backing `health.uptime_s`; set once when SharedState
    /// is built, so a late first health call still reports real uptime.
    started_at: std::time::Instant,
    crash_report: engine::crash_report::CrashReport, // #807: sampled once at startup
    /// Append-system-prompt catalog fragment (skill list + user profile +
    /// team guidance). Behind a lock so a `config reload` / `trust add` /
    /// `trust revoke` can re-seed it in place (#329) — the next engine built
    /// from this state sees the fresh catalog.
    skill_prompt: Arc<std::sync::RwLock<Option<String>>>,
    /// #329: shared workspace trust-gate cell. The live registry's `SkillTool`
    /// holds a clone of this very `Arc`, so writing it here re-seeds skill
    /// visibility for the already-built tool without a restart.
    skill_trust_cell: tools::builtins::SkillTrustCell,
    /// #334: shared activated-skill-directory cell. The live registry's
    /// `SkillTool` inserts a directory on successful activation; every
    /// permission bridge (headless kit, per-connection engines, team kits that
    /// clone the headless kit) reads this very `Arc`, so the read-only
    /// bundled-script allowance follows activations without a restart.
    skill_script_dirs: tools::builtins::SkillScriptDirs,
    /// Workspace cwd the reseed path re-runs gated skill discovery against.
    workspace_cwd: String,
    /// Per-project memory stores. Each cwd resolves to its own store, so one
    /// client's workspace switch never re-scopes another session's memory.
    memory_stores: Arc<engine::memory::MemoryStoreRegistry>,
    /// In-flight client connection tasks, awaited by graceful shutdown before
    /// `process::exit` skips destructors.
    client_tasks: ClientTaskTracker,
    /// Daemon-wide rate bound on unauthenticated pre-handshake `config.reload`.
    pre_handshake_reload_limiter: PreHandshakeReloadLimiter,
    user_profile: Arc<engine::user_profile::UserProfileManager>,
    /// Local telemetry recorder (None if the telemetry DB cannot be opened).
    telemetry: Option<Arc<engine::telemetry::collector::TelemetryCollector>>,
    /// Daemon-wide spend tracker backing the `model.budget` RPC (#639):
    /// every terminal query result records its realized cost here, so the
    /// budget view reports real spend instead of a permanent zero.
    model_budget: Arc<std::sync::Mutex<engine::model_router::budget::BudgetManager>>,
    memory_archive: Arc<engine::memory::MemoryArchive>,
    memory_cleanup: Arc<engine::memory::MemoryCleanupScheduler>,
    evolution_engine: Arc<engine::evolution::EvolutionEngine>,
    cron_manager: Arc<engine::cron::CronManager>,
    /// Event-driven wake subscriptions (~/.kervan/wake.json).
    wake_manager: Arc<engine::wake::WakeManager>,
    project_registry: Arc<engine::projects::ProjectRegistry>,
    /// Shared, short-TTL answers to `projectsList`'s cwd stat batch (#791). One
    /// instance for all IPC clients, so a burst of tab restores joins one batch
    /// and reuses its answer instead of re-statting the registry per tab.
    cwd_exists: kervan_core::utils::fs::CwdExistsCache,
    /// Shared file cache (LRU) for reducing redundant file reads.
    file_cache: Arc<tokio::sync::Mutex<engine::file_cache::FileCache>>,
    /// Tool result store for persisting large outputs to disk.
    tool_result_store: Option<Arc<engine::tool_result_store::ToolResultStore>>,
    /// Shared resources threaded into every headless engine (cron, tasks,
    /// teams, sub-agents) — full interactive parity minus permissions.
    headless_kit: engine::kit::HeadlessEngineKit,
    /// Team executor for managing sub-agent teams.
    team_executor: Arc<engine::team::TeamManager>,
    /// MCP server connections (stdio/http/sse); buckets publish into the
    /// engine's live ToolRegistry.
    mcp_manager: Arc<kervan_core::mcp::ConnectionManager>,
    /// Internal fleet event bus for cross-workspace real-time pub/sub.
    fleet_event_bus: Arc<kervan_core::engine::catalog::FleetEventBus>,
    /// Distributed Fleet Mesh transport server.
    pub(crate) mesh_server: Option<Arc<kervan_core::mesh::MeshTransportServer>>,
    /// Distributed Fleet Mesh LAN discovery manager (Plan 23B).
    pub(crate) mesh_discovery: Option<Arc<kervan_core::mesh::MeshDiscoveryManager>>,
    /// Distributed Fleet Mesh Event Bus Bridge (Plan 23C).
    pub(crate) mesh_bridge: Option<Arc<kervan_core::mesh::MeshEventBridge>>,
    /// Multi-stream mesh router: inbound 0x05 worker dispatch + 0x07 aborts,
    /// and the production outbound RemoteToolDispatcher for cross-host teams.
    pub(crate) mesh_router: Option<Arc<kervan_core::mesh::MeshStreamRouter>>,
}

impl SharedState {
    pub fn config(&self) -> KervanConfig {
        self.kervan_config.read().unwrap().clone()
    }
}

/// Tracks spawned client connection tasks so graceful shutdown can wait for
/// in-flight work before `process::exit` skips task destructors.
#[derive(Clone, Default)]
pub(crate) struct ClientTaskTracker {
    handles: Arc<std::sync::Mutex<Vec<tokio::task::JoinHandle<()>>>>,
}

impl ClientTaskTracker {
    pub(crate) fn track(&self, handle: tokio::task::JoinHandle<()>) {
        let mut handles = self.handles.lock().unwrap_or_else(|e| e.into_inner());
        handles.retain(|h| !h.is_finished());
        handles.push(handle);
    }

    /// Wait for all in-flight client tasks. Tasks spawned while waiting are
    /// picked up on the next pass; `graceful_stop` bounds the total wait.
    pub(crate) async fn wait_all(&self) {
        loop {
            let pending: Vec<tokio::task::JoinHandle<()>> = {
                let mut handles = self.handles.lock().unwrap_or_else(|e| e.into_inner());
                handles.retain(|h| !h.is_finished());
                // Drain the handles so each is awaited exactly once; tasks
                // tracked during the await land in the vector for the next pass.
                std::mem::take(&mut *handles)
            };
            if pending.is_empty() {
                return;
            }
            for handle in pending {
                let _ = handle.await;
            }
        }
    }
}

#[derive(Debug)]
struct ReloadLimitState {
    window_start: std::time::Instant,
    count: usize,
}

/// Daemon-wide fixed-window rate limiter for unauthenticated pre-handshake
/// recovery RPCs (`config.reload`). Without it one process could reconnect in
/// a loop and churn config/trust reloads with no aggregate bound.
#[derive(Clone)]
pub(crate) struct PreHandshakeReloadLimiter {
    state: Arc<std::sync::Mutex<ReloadLimitState>>,
}

impl Default for PreHandshakeReloadLimiter {
    fn default() -> Self {
        Self::new()
    }
}

impl PreHandshakeReloadLimiter {
    pub(crate) fn new() -> Self {
        Self {
            state: Arc::new(std::sync::Mutex::new(ReloadLimitState {
                window_start: std::time::Instant::now(),
                count: 0,
            })),
        }
    }

    /// Admit a reload unless the daemon-wide budget for the current window is
    /// exhausted. `now` and the bounds are parameters so the windowing logic
    /// is unit-testable without sleeping.
    pub(crate) fn try_allow(
        &self,
        now: std::time::Instant,
        max: usize,
        window: std::time::Duration,
    ) -> bool {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if now.saturating_duration_since(state.window_start) >= window {
            state.window_start = now;
            state.count = 0;
        }
        if state.count >= max {
            return false;
        }
        state.count += 1;
        true
    }
}

/// Compute a stable hash of the working directory path: 16 hex chars for a
/// short, stable ID. Delegates to the engine's canonical implementation so
/// session-id construction and resume's surface matching never diverge.
fn cwd_hash(cwd: &str) -> String {
    kervan_core::engine::transcript::cwd_identity_hash(cwd)
}

fn legacy_cwd_hash(cwd: &str) -> String {
    cwd_hash(cwd)[..8].to_string()
}

fn make_socket_path(cwd: &str) -> PathBuf {
    let hash = cwd_hash(cwd);
    kervan_core::platform::paths::socket_path(&format!("kervan-cwd-{}.sock", hash))
}

/// Preferred fixed socket path for the machine-level single daemon (P3-1c).
///
/// Linux: $XDG_RUNTIME_DIR/kervan.sock (typically /run/user/<UID>/kervan.sock)
/// macOS: /tmp/kervan-sockets/kervan.sock
/// Windows: %TEMP%/kervan-sockets/kervan.sock (served as the named pipe
/// `\\.\pipe\kervan-kervan.sock` — see `platform::ipc`)
///
/// Falls back to None if no suitable directory exists (then use cwd-hash path).
pub(crate) fn fixed_socket_path() -> Option<PathBuf> {
    kervan_core::platform::paths::fixed_socket_path(brand::SOCKET_NAME)
}

/// Try fixed socket first, fall back to cwd-hash for backward compat (P3-1c).
fn resolve_daemon_socket(cwd: &str) -> PathBuf {
    if let Some(p) = fixed_socket_path() {
        p
    } else {
        make_socket_path(cwd)
    }
}

/// Write a metadata JSON file next to the socket for discovery
fn write_meta(socket_path: &std::path::Path, cwd: &str, session_id: &str) {
    let meta_path = socket_path.with_extension("json");
    let meta = serde_json::json!({
        "pid": std::process::id(),
        "cwd": cwd,
        "session_id": session_id,
        "socket": socket_path.to_string_lossy(),
        "started_at": chrono::Utc::now().to_rfc3339(),
    });
    if let Err(e) = std::fs::write(
        &meta_path,
        serde_json::to_string_pretty(&meta).unwrap_or_default(),
    ) {
        kervan_core::log_lifecycle!(
            warn,
            "[daemon] WARNING: could not write daemon meta {}: {}",
            meta_path.display(),
            e
        );
    }
}

fn cleanup_meta(socket_path: &std::path::Path) {
    if let Err(e) = std::fs::remove_file(socket_path.with_extension("json")) {
        if e.kind() != std::io::ErrorKind::NotFound {
            kervan_core::log_lifecycle!(
                warn,
                "[daemon] WARNING: could not remove daemon meta: {}",
                e
            );
        }
    }
}

/// Render a Loop Header line when a new turn starts.
/// Outputs a formatted line like: `── Loop 1 ──`
/// If an agent_label is provided, includes it: `── Loop 1 (agent: sub) ──`
fn render_loop_header(turn_id: u32, agent_label: Option<&str>) {
    let label_part = match agent_label {
        Some(label) => format!(" ({})", label),
        None => String::new(),
    };
    kervan_core::log_lifecycle!(info, "── Loop {}{} ──", turn_id, label_part);
}

/// Update the Loop Header with statistics when a turn ends.
/// Outputs a formatted line like: `── Loop 1 ── tools: 3, 2.1s ──`
fn update_loop_header(turn_id: u32, tool_count: u32, duration_ms: u64) {
    let duration_secs = duration_ms as f64 / 1000.0;
    kervan_core::log_lifecycle!(
        info,
        "── Loop {} ── tools: {}, {:.1}s ──",
        turn_id,
        tool_count,
        duration_secs
    );
}

/// Handle a client in shared mode. The client shares a QueryEngine with other clients
/// via the SharedSession. Uses ActiveSubmitter lock for concurrency control and
/// broadcast channel for event distribution.
fn build_shared_engine(
    shared: &SharedState,
    cwd: PathBuf,
    session_id: String,
    model: String,
    trust_scope: engine::trust::TrustScopeStatus,
) -> QueryEngine {
    let is_home = session_id == "home";
    let (tools, excluded_tools, granted_write_dirs) = if is_home {
        let excluded = vec!["FileEditTool".to_string(), "NotebookEditTool".to_string()];
        let excluded_refs: Vec<&str> = excluded.iter().map(|s| s.as_str()).collect();
        let tools = shared.tool_registry.snapshot_without(&excluded_refs);

        let mut home_write = vec![cwd.clone()];
        // Grant the state root itself (`$KERVAN_HOME`, else `~/.kervan`). With
        // no state root there is nothing extra to grant, so nothing is invented
        // (#669).
        if let Some(kervan_dir) = crate::brand::home_opt() {
            if !home_write.contains(&kervan_dir) {
                home_write.push(kervan_dir);
            }
        }
        (
            tools,
            excluded,
            Arc::new(std::sync::RwLock::new(home_write)),
        )
    } else {
        (
            shared.tool_registry.snapshot(),
            Vec::new(),
            Arc::clone(&shared.granted_write_dirs),
        )
    };

    let cfg = shared.config();
    // #571: bind this engine to the store for its own cwd before `cwd` moves
    // into the config. Other sessions' stores are never touched. The registry
    // folds cwds without a project `.kervan/` onto the single global store.
    let session_memory_store = shared.memory_stores.store_for(&cwd);
    QueryEngine::new(QueryEngineConfig {
        cwd,
        tools,
        excluded_tools,
        tool_registry: Some(Arc::clone(&shared.tool_registry)),
        api_client: Arc::clone(&shared.api_client),
        model,
        thinking_config: shared.cli_thinking_config.clone(),
        tool_health: Some(std::sync::Arc::clone(&shared.tool_health)),
        max_turns: cfg.max_turns,
        max_budget_usd: cfg.max_budget_usd,
        verbose: false,
        custom_system_prompt: None,
        append_system_prompt: {
            let skill_prompt = shared
                .skill_prompt
                .read()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            startup::resolve_append_prompt(skill_prompt.as_deref(), &session_id)
        },
        session_id: Some(session_id.clone()),
        fallback_models: cfg.fallback_models.clone(),
        max_retries_per_model: cfg.max_retries_per_model,
        context_window: cfg.context_window,
        auto_compact_threshold_ratio: cfg.auto_compact_threshold_ratio,
        max_tokens: cfg.max_tokens,
        micro_compact: engine::query_engine::MicroCompactConfig::from(&cfg),
        max_tokens_budget: None,
        telemetry: shared.telemetry.clone(),
        evolution: Some(Arc::clone(&shared.evolution_engine)),
        memory_store: Some(session_memory_store),
        parent_turn_id: None,
        agent_label: None,
        team_id: None,
        task_id: None,
        session_memory: Some(Arc::new(
            crate::engine::session_memory::SessionMemory::load(&session_id),
        )),
        file_cache: Some(Arc::clone(&shared.file_cache)),
        tool_result_store: shared.tool_result_store.clone(),
        permission: Some(PermissionBridge {
            manager: Arc::clone(&shared.permission_manager),
            gate: shared.permission_gate.clone(),
            session_id: session_id.clone(),
            granted_dirs: Arc::clone(&shared.granted_dirs),
            granted_write_dirs,
            interactive: true,
            trust_scope,
            allow_skill_scripts: cfg.trust_gate.allow_skill_scripts,
            skill_script_dirs: Some(Arc::clone(&shared.skill_script_dirs)),
        }),
        sessions_dir: None,
        api_timeout_secs: cfg.network.api_timeout_secs,
    })
}

use shared_client::spawn_shared_broadcast;

// Carries exactly the loop state that must move with a client switch.
#[allow(clippy::too_many_arguments)]
async fn switch_shared_client(
    shared: &SharedState,
    writer: &Arc<TokioMutex<IpcWriter>>,
    session: &mut Arc<SharedSession>,
    client_id: &mut ClientId,
    broadcast_handle: &mut tokio::task::JoinHandle<()>,
    session_id: &mut String,
    work_cwd: &mut PathBuf,
    target_cwd: PathBuf,
) -> Result<usize, String> {
    if session.has_active_submitter().await {
        return Err("session busy: cannot switch cwd while a message is being processed".into());
    }
    // Bind the switch to the canonical workspace when the gate resolved one,
    // so the executed cwd is the object the operator approved, not the raw
    // client-supplied value (issue #417: TOCTOU between gate and execution).
    let mut target_cwd = target_cwd;
    // Workspace trust gate on the switch target (Phase 1): shadow mode
    // records and proceeds; enforced mode refuses untrusted cwds
    // fail-closed. The daemon-owned home workspace is exempt.
    let is_target_home = target_cwd == startup::home_directory();
    let target_trust_scope = if is_target_home {
        engine::trust::TrustScopeStatus::Unchecked
    } else {
        let tg = shared.kervan_config.read().unwrap().trust_gate.clone();
        let verdict = trust_gate::gate_client_workspace(&tg, &target_cwd);
        if let Some(ref message) = verdict.blocked {
            // Structured fields ride the message tail so plain-text callers
            // (CLI switch) still see remediation while TS callers can match
            // the stable sentinel.
            let data = verdict
                .error_data()
                .unwrap_or_else(|| serde_json::json!({}));
            return Err(format!(
                "{message}\n[trust-deny] {data}",
                data = serde_json::to_string(&data).unwrap_or_default()
            ));
        }
        if let Some(ref canonical) = verdict.canonical_path {
            target_cwd = PathBuf::from(canonical);
        }
        verdict.scope
    };
    let target_id = if is_target_home {
        "home".to_string()
    } else {
        let session_tag = session_id
            .split_once('-')
            .map(|(_, tag)| tag.to_string())
            .unwrap_or_else(|| "main".to_string());
        format!(
            "{}-{}",
            cwd_hash(&target_cwd.to_string_lossy()),
            session_tag
        )
    };
    let target_model = session.engine_read().await.get_model().to_string();
    let old_session = session.clone();
    let old_session_id = session_id.clone();
    let shared_clone = shared.clone();
    let target_id_for_engine = target_id.clone();
    let target_cwd_for_engine = target_cwd.clone();
    let result = shared
        .session_registry
        .switch_client(
            &old_session_id,
            &old_session,
            *client_id,
            &target_id,
            &target_cwd,
            || {
                build_shared_engine(
                    &shared_clone,
                    target_cwd_for_engine,
                    target_id_for_engine,
                    target_model,
                    target_trust_scope,
                )
            },
        )
        .await?;

    broadcast_handle.abort();
    let (new_session, new_client_id, new_broadcast_rx) = result;
    *session = new_session;
    *client_id = new_client_id;
    *session_id = target_id;
    *work_cwd = target_cwd.clone();
    *broadcast_handle = spawn_shared_broadcast(
        writer.clone(),
        session.clone(),
        *client_id,
        new_broadcast_rx,
    );
    // Tell this connection its new client identity BEFORE the switch RPC
    // response (audit F5). Both notifications traverse the same mutex-guarded
    // writer on one ordered socket, so the client can never observe the
    // response — and submit a turn attributed to the old id — before this
    // update. Single edit point: covers every scm_projects_switch call site
    // (projects.rs) without touching them.
    if let Err(e) = writer
        .lock()
        .await
        .send_notification(
            "client_id_changed",
            serde_json::json!({ "client_id": *client_id }),
        )
        .await
    {
        kervan_core::log_lifecycle!(warn, "client_id_changed notification failed: {e}");
    }
    // #571: do NOT re-scope a daemon-wide store here — the engine was built
    // with the store for `target_cwd`; every other session keeps its own.
    if !is_target_home {
        shared
            .project_registry
            .ensure_registered(&target_cwd.to_string_lossy(), None)
            .await;
    }
    Ok(session.engine_read().await.get_messages().len())
}

/// Releases the session submitter when the spawned turn drain ends (even on panic).
struct SubmitterGuard {
    session: Arc<SharedSession>,
    client_id: ClientId,
    armed: bool,
}

impl Drop for SubmitterGuard {
    fn drop(&mut self) {
        if self.armed {
            self.session.end_turn_progress_sync();
            let session = self.session.clone();
            let client_id = self.client_id;
            tokio::spawn(async move {
                session.release_submitter(client_id).await;
            });
        }
    }
}

/// Handle a single client connection. Each client gets its own QueryEngine
/// with independent conversation history.
async fn handle_client(mut conn: IpcConnection, shared: SharedState) {
    // Wait for initialize request (handshake + protocol/resume validation).
    //
    // Bounded (#457 finding 4c, second review). Only recovery RPCs are served
    // before the handshake: `config.reload` (the trust-gate remedy) and
    // `health` (daemon-wide counts). Every other method ends this loop and is
    // rejected by `lc_validate_initialize`. Each reload costs a config re-read
    // plus a trust-registry re-parse, so that is what the caps are on; `health`
    // is a cheap read and must not consume the reload budget (#777).
    const MAX_PRE_HANDSHAKE_RECOVERY_RPCS: usize = 8;
    // The per-connection cap is not enough: one process can reconnect in a loop
    // and churn config/trust reloads across many connections. Bound the aggregate
    // across the whole daemon with a fixed window (#573 finding 3).
    const MAX_DAEMON_PRE_HANDSHAKE_RELOADS: usize = 32;
    const RELOAD_RATE_WINDOW: std::time::Duration = std::time::Duration::from_secs(60);
    // Without a read timeout a peer that connects and never sends anything parks
    // here forever while holding one of the 64 client permits, so 64 silent
    // sockets would lock every legitimate client out.
    const PRE_HANDSHAKE_IDLE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(120);
    // The idle timeout alone is too loose once reloads are counted: 8 reloads at
    // 120 s each would hold a permit for 16 minutes. A single wall-clock bound on
    // the whole pre-handshake phase keeps the permit hold time honest.
    const PRE_HANDSHAKE_TOTAL_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(180);
    let pre_handshake_started = std::time::Instant::now();
    let (init_request, init_method) = {
        let mut recovery_served: usize = 0;
        loop {
            let remaining = PRE_HANDSHAKE_TOTAL_TIMEOUT
                .checked_sub(pre_handshake_started.elapsed())
                .unwrap_or(std::time::Duration::ZERO);
            if remaining.is_zero() {
                kervan_core::log_lifecycle!(
                    warn,
                    "Refusing client: pre-handshake phase exceeded {}s",
                    PRE_HANDSHAKE_TOTAL_TIMEOUT.as_secs()
                );
                let _ = conn
                    .send_error(
                        None,
                        JSONRPC_INVALID_REQUEST,
                        format!(
                            "Pre-handshake phase exceeded {}s",
                            PRE_HANDSHAKE_TOTAL_TIMEOUT.as_secs()
                        ),
                    )
                    .await;
                return;
            }
            let read = tokio::time::timeout(
                PRE_HANDSHAKE_IDLE_TIMEOUT.min(remaining),
                ipc::lifecycle::lc_read_next_init_request(&mut conn),
            )
            .await;
            let (req, method) = match read {
                Ok(Some(pair)) => pair,
                Ok(None) => return,
                Err(_) => {
                    // Tell the client rather than dropping the socket silently:
                    // the recovery-cap path below does the same.
                    kervan_core::log_lifecycle!(
                        warn,
                        "Refusing client: no request within {}s of connecting",
                        PRE_HANDSHAKE_IDLE_TIMEOUT.as_secs()
                    );
                    let _ = conn
                        .send_error(
                            None,
                            JSONRPC_INVALID_REQUEST,
                            format!(
                                "No request within {}s of connecting",
                                PRE_HANDSHAKE_IDLE_TIMEOUT.as_secs()
                            ),
                        )
                        .await;
                    return;
                }
            };
            if let Some(rpc) = recovery::RecoveryRpc::from_method(&method) {
                recovery_served += 1;
                if recovery_served > MAX_PRE_HANDSHAKE_RECOVERY_RPCS {
                    kervan_core::log_lifecycle!(
                        warn,
                        "Refusing client: exceeded {} pre-handshake recovery requests",
                        MAX_PRE_HANDSHAKE_RECOVERY_RPCS
                    );
                    let _ = conn
                        .send_error(
                            Some(req.id),
                            JSONRPC_INVALID_REQUEST,
                            format!(
                                "Exceeded {} pre-handshake recovery requests",
                                MAX_PRE_HANDSHAKE_RECOVERY_RPCS
                            ),
                        )
                        .await;
                    return;
                }
                // `health` is a cheap read-only sample; only reloads consume
                // the daemon-wide reload budget (#777).
                if rpc == recovery::RecoveryRpc::ConfigReload
                    && !shared.pre_handshake_reload_limiter.try_allow(
                        std::time::Instant::now(),
                        MAX_DAEMON_PRE_HANDSHAKE_RELOADS,
                        RELOAD_RATE_WINDOW,
                    )
                {
                    kervan_core::log_lifecycle!(
                        warn,
                        "Refusing client: daemon-wide pre-handshake reload budget exhausted"
                    );
                    let _ = conn
                        .send_error(
                            Some(req.id),
                            JSONRPC_INVALID_REQUEST,
                            format!(
                                "Daemon-wide limit of {} pre-handshake reloads per {}s exceeded",
                                MAX_DAEMON_PRE_HANDSHAKE_RELOADS,
                                RELOAD_RATE_WINDOW.as_secs()
                            ),
                        )
                        .await;
                    return;
                }
                recovery::serve(&mut conn, &shared, rpc, req.id.clone()).await;
                continue;
            }
            break (req, method);
        }
    };
    let cfg_snapshot = shared.kervan_config.read().unwrap().clone();
    let (init_id, init_cwd, init_model, init_shared_session_id, init_settings) =
        match ipc::lifecycle::lc_validate_initialize(
            &mut conn,
            init_request,
            init_method,
            &cfg_snapshot,
        )
        .await
        {
            Some(t) => t,
            None => return,
        };

    // Model resolution precedence order (#502):
    // 1. Client-supplied initialize `model` parameter
    // 2. Environment variable `ANTHROPIC_MODEL`
    // 3. Configured default `model` from ~/.kervan/config.json
    let model = ipc::lifecycle::resolve_model_precedence(
        init_model,
        std::env::var("ANTHROPIC_MODEL").ok(),
        &cfg_snapshot.model,
    );
    let mut work_cwd = init_cwd;

    // ── Workspace trust gate (Phase 1) ──
    // Shadow mode (trust_gate.enabled=false, the default) records a
    // workspace.untrusted audit event and proceeds unchanged; enforced mode
    // refuses untrusted client workspaces fail-closed (a daemon has no TTY
    // to prompt on). The `home` session is exempt: the session id is
    // client-selected, but the cwd it maps to is substituted by the daemon
    // with its own private workspace, so no client path reaches the gate
    // unevaluated through it.
    let session_trust_scope = if init_shared_session_id.as_deref() == Some("home") {
        engine::trust::TrustScopeStatus::Unchecked
    } else {
        let trust_gate = shared.kervan_config.read().unwrap().trust_gate.clone();
        let verdict = trust_gate::gate_client_workspace(&trust_gate, &work_cwd);
        if let Some(ref message) = verdict.blocked {
            // Structured deny: the `data` envelope lets gateway surfaces
            // (the web trust card, chat-gateway fail-closed messages)
            // recognize `workspace_untrusted` and render remediation
            // without string-matching the message.
            let data = verdict
                .error_data()
                .unwrap_or_else(|| serde_json::json!({}));
            let _ = conn
                .send_error_with_data(Some(init_id), -32000, message.to_string(), data)
                .await;
            return;
        }
        // Bind the session to the canonical workspace when the gate resolved
        // one, so the executed cwd is the object the operator approved
        // rather than the raw client-supplied value (issue #417).
        if let Some(ref canonical) = verdict.canonical_path {
            work_cwd = PathBuf::from(canonical);
        }
        verdict.scope
    };

    // ── Shared mode: session key is derived from cwd, not client-provided ID ──
    // This allows one daemon to manage multiple project sessions.
    if let Some(ref shared_session_id) = init_shared_session_id {
        if !engine::session_persistence::is_valid_session_id(shared_session_id) {
            let _ = conn
                .send_error(
                    Some(init_id),
                    JSONRPC_INVALID_PARAMS,
                    "Invalid shared_session_id: use only letters, digits, '-' or '_' (max 128 bytes)"
                        .into(),
                )
                .await;
            return;
        }
        let (session_id_clone, work_cwd) = if shared_session_id == "home" {
            ("home".to_string(), startup::home_directory())
        } else {
            // Session key = cwd_hash + client_type, so different clients (web/telegram/cli)
            // on the same cwd get independent sessions and don't block each other.
            let cwd_key = cwd_hash(&work_cwd.to_string_lossy());
            (format!("{}-{}", cwd_key, shared_session_id), work_cwd)
        };
        if !engine::session_persistence::is_valid_session_id(&session_id_clone) {
            let _ = conn
                .send_error(
                    Some(init_id),
                    JSONRPC_INVALID_PARAMS,
                    "Invalid shared_session_id: use only letters, digits, '-' or '_' (max 128 bytes)"
                        .into(),
                )
                .await;
            return;
        }
        if session_id_clone != "home" {
            let legacy_session_id = format!(
                "{}-{}",
                legacy_cwd_hash(&work_cwd.to_string_lossy()),
                shared_session_id
            );
            if let Err(error) = engine::session_persistence::migrate_legacy_session(
                &shared.session_registry.persistence_dir().clone(),
                &legacy_session_id,
                &session_id_clone,
                &work_cwd.to_string_lossy(),
            ) {
                kervan_core::log_lifecycle!(
                    warn,
                    "[session-registry] WARNING: legacy migration skipped: {}",
                    error
                );
            }
        }
        kervan_core::log_lifecycle!(
            info,
            session_id = %session_id_clone,
            cwd = %work_cwd.display(),
            "Client connecting to session '{}' (cwd: {})",
            session_id_clone,
            work_cwd.display()
        );
        let shared_clone = shared.clone();
        let model_clone = model.clone();
        let work_cwd_clone = work_cwd.clone();

        let (session, is_new, resumed, archived) = shared
            .session_registry
            .get_or_create_with_restore(&session_id_clone, || {
                build_shared_engine(
                    &shared_clone,
                    work_cwd_clone,
                    session_id_clone.clone(),
                    model_clone,
                    session_trust_scope,
                )
            })
            .await;

        // Auto-register this project in the registry (skip home HQ)
        if session_id_clone != "home" {
            shared
                .project_registry
                .ensure_registered(&work_cwd.to_string_lossy(), None)
                .await;
        }

        // Apply initialize settings (#502)
        if let Some(thinking) = init_settings.get("thinking") {
            if let Some(mode) = thinking.get("mode").and_then(|v| v.as_str()) {
                let mut engine = session.engine_write().await;
                match mode {
                    "enabled" => {
                        let budget = thinking
                            .get("budget_tokens")
                            .and_then(|v| v.as_u64())
                            .unwrap_or(10240) as u32;
                        engine.update_thinking_config(
                            crate::engine::query_engine::ThinkingConfig::Enabled {
                                budget_tokens: budget,
                            },
                        );
                    }
                    "adaptive" => {
                        engine.update_thinking_config(
                            crate::engine::query_engine::ThinkingConfig::Adaptive,
                        );
                    }
                    _ => {
                        engine.update_thinking_config(
                            crate::engine::query_engine::ThinkingConfig::Disabled,
                        );
                    }
                }
            }
        }

        // ── Resume session history: snapshot-first, legacy transcript fallback ──
        // An archived id must not adopt another same-surface transcript, so
        // the fallback is skipped and the caller is told why (#860).
        let resumed = if archived {
            false
        } else {
            ipc::lifecycle::lc_restore_session_history(
                &session,
                is_new,
                resumed,
                &work_cwd,
                &session_id_clone,
            )
            .await
        };

        let (client_id, broadcast_rx) = session.add_client().await;
        let msg_count = session.engine_read().await.get_messages().len();

        // Send init response with shared: true
        let _ = conn
            .send_response(
                init_id,
                serde_json::json!({
                    "capabilities": { "tools": true, "streaming": true, "permissions": true },
                    "session_id": &session_id_clone,
                    // Additive: lets the client attribute stream/event
                    // notifications to runs (its own vs foreign vs background).
                    "client_id": client_id,
                    "shared": true,
                    "reconnected": msg_count > 0,
                    "resumed": resumed,
                    "archived": archived,
                    "message_count": msg_count,
                    "model": session.engine_read().await.get_model(),
                }),
            )
            .await;

        // Enter shared-mode RPC loop
        let (session, client_id, session_id_clone, work_cwd) = shared_client::handle_shared_client(
            conn,
            shared,
            session.clone(),
            client_id,
            broadcast_rx,
            work_cwd,
            session_id_clone.clone(),
        )
        .await;
        let hook_cwd = work_cwd.to_string_lossy().to_string();

        // The submit drain runs in a spawned task and owns the submitter
        // until the turn's sync+persist completes. remove_client would
        // auto-release it mid-turn, letting a second turn start while the
        // first drain is still writing — wait for the drain instead. It
        // notices a dead socket on its next event, so this is short-lived.
        while session.is_active_submitter(client_id).await {
            tokio::time::sleep(std::time::Duration::from_millis(SUBMIT_DRAIN_POLL_MS)).await;
        }

        // Client disconnect handling (Task 6.1)
        ipc::lifecycle::lc_session_close(
            ipc::lifecycle::SessionCloseDeps {
                session_registry: &shared_clone.session_registry,
                evolution_engine: &shared_clone.evolution_engine,
                user_profile: &shared_clone.user_profile,
                telemetry: shared_clone.telemetry.as_ref(),
                cross_session_db_path: None,
            },
            &session,
            client_id,
            &session_id_clone,
            &hook_cwd,
        )
        .await;

        kervan_core::log_lifecycle!(
            info,
            session_id = %session_id_clone,
            client_id = client_id,
            "Shared client {} session ended",
            client_id
        );
        return;
    }

    // All clients use shared mode.
    kervan_core::log_lifecycle!(warn, "Client disconnected: no shared_session_id provided");
    let _ = conn
        .send_error(
            Some(init_id),
            JSONRPC_INVALID_REQUEST,
            "shared_session_id is required".into(),
        )
        .await;
}

/// Run the daemon under a Windows service context.
///
/// Called synchronously from `windows_service_main()`. Uses a subprocess
/// architecture for maximum safety:
/// 1. This process (service host) manages the SCM connection
/// 2. The actual daemon runs as a child process with `--daemon`
/// 3. When SCM says stop, we kill the child (its signal handler persists sessions)
///
/// This avoids the complexity of re-entering main()'s async logic.
#[cfg(target_os = "windows")]
pub fn run_daemon_main_with_shutdown_check() {
    let exe = match std::env::current_exe() {
        Ok(p) => p,
        Err(e) => {
            kervan_core::log_lifecycle!(warn, "[service] Cannot find current exe: {}", e);
            return;
        }
    };

    let cwd = std::env::current_dir().unwrap_or_default();

    kervan_core::log_lifecycle!(
        info,
        "[service] Launching daemon subprocess: {} --daemon",
        exe.display()
    );

    let mut child = match std::process::Command::new(&exe)
        .arg("--daemon")
        .arg("--cwd")
        .arg(&cwd)
        .env("KERVAN_INHERITED_LOG", "1")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(kervan_core::engine::log_sink::service_child_stderr())
        .spawn()
    {
        Ok(c) => c,
        Err(e) => {
            kervan_core::log_lifecycle!(warn, "[service] Failed to spawn daemon subprocess: {}", e);
            return;
        }
    };

    // Monitor loop: wait for SCM shutdown or child exit (#813).
    loop {
        if windows_service::is_shutdown_requested() {
            kervan_core::log_lifecycle!(
                info,
                "[service] SCM requested shutdown, stopping daemon..."
            );
            // Kill child — the daemon's own SIGTERM handler will persist sessions.
            // On Windows, kill() sends a TerminateProcess which is forceful;
            // for graceful shutdown we'd need CTRL_BREAK_EVENT, but the daemon's
            // session persistence is also handled by its periodic save logic.
            if let Err(e) = child.kill() {
                kervan_core::log_lifecycle!(
                    warn,
                    "[daemon] WARNING: could not kill engine child: {} (may have already exited)",
                    e
                );
            }
            break;
        }

        // Check if child exited on its own
        match child.try_wait() {
            Ok(Some(_status)) => {
                // Child exited
                kervan_core::log_lifecycle!(info, "[service] Daemon subprocess exited");
                break;
            }
            Ok(None) => {
                // Still running, wait a bit
                std::thread::sleep(std::time::Duration::from_millis(SERVICE_CHILD_POLL_MS));
            }
            Err(e) => {
                kervan_core::log_lifecycle!(warn, "[service] Error waiting for daemon: {}", e);
                break;
            }
        }
    }

    // Ensure child is reaped; failure here would leak a zombie — surface it.
    if let Err(e) = child.wait() {
        kervan_core::log_lifecycle!(warn, "[daemon] WARNING: child wait failed: {}", e);
    }
}

/// Backfill historical session snapshots into the cross-session search index.
///
/// Idempotent (already-indexed sessions are skipped) and off the startup path;
/// daemon mode only, since one-shot CLI runs must not pay the scan. With no
/// state root there are no snapshots to read, so it is skipped outright rather
/// than scanning a cwd-relative `./sessions` (#669).
fn backfill_cross_session_index(is_daemon: bool) {
    let Some(sessions_dir) = engine::session_persistence::default_sessions_dir() else {
        kervan_core::log_lifecycle!(
            info,
            "[cross-session] no state root (KERVAN_HOME / HOME) — snapshot backfill skipped"
        );
        return;
    };
    if !is_daemon {
        return;
    }
    tokio::task::spawn_blocking(
        move || match engine::cross_session_db::CrossSessionDb::new() {
            Ok(db) => {
                let (sessions, messages) = db.backfill_from_snapshots(&sessions_dir);
                if sessions > 0 {
                    kervan_core::log_lifecycle!(
                        info,
                        "[cross-session] backfill: imported {} historical session(s) ({} messages)",
                        sessions,
                        messages
                    );
                }
            }
            Err(e) => kervan_core::log_lifecycle!(warn, "[cross-session] backfill skipped: {}", e),
        },
    );
}

/// Bootstrap the permanent home base session. With no state root there is
/// nowhere to persist it, so it is skipped rather than seeded (#669).
fn bootstrap_home_session(model: &str) {
    match engine::session_persistence::default_sessions_dir() {
        Some(sessions_dir) => {
            let home_dir = startup::home_directory();
            if let Err(e) =
                startup::bootstrap_home_session_in(&sessions_dir, &home_dir, model)
            {
                kervan_core::log_lifecycle!(warn,
                    "[session-registry] WARNING: failed to bootstrap home session: {}",
                    e
                );
            }
        }
        None => kervan_core::log_lifecycle!(warn,
            "[session-registry] WARNING: no state root (KERVAN_HOME / HOME) — home session bootstrap skipped"
        ),
    }
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().collect();

    // Process-wide subscriber at the entry point: trust/skills load config
    // that warns, and the daemon/engine paths log throughout. --help and
    // --version fire no events, so their output contract is untouched.
    kervan_core::logging::init();
    // Fail-safe JSON crash artifact on panic (#777). Installed after the
    // subscriber so a panic during setup is still captured.
    kervan_core::logging::install_panic_hook();

    // ══════════════════════════════════════════════════════════
    // Windows service management commands (--install-service, etc.)
    // These are only valid on Windows and handled before anything else.
    // ══════════════════════════════════════════════════════════
    #[cfg(target_os = "windows")]
    {
        if args.iter().any(|a| a == "--install-service") {
            if let Err(e) = windows_service::install_service() {
                eprintln!("Error installing service: {}", e);
                std::process::exit(1);
            }
            return Ok(());
        }
        if args.iter().any(|a| a == "--uninstall-service") {
            if let Err(e) = windows_service::uninstall_service() {
                eprintln!("Error uninstalling service: {}", e);
                std::process::exit(1);
            }
            return Ok(());
        }
        if args.iter().any(|a| a == "--run-as-service") {
            // Dispatch to SCM — this blocks until the service stops
            if let Err(e) = windows_service::dispatch_as_service() {
                eprintln!("Service dispatch error: {}", e);
                std::process::exit(1);
            }
            return Ok(());
        }
    }

    // ══════════════════════════════════════════════════════════
    // CLI Mesh subcommands (Plan 23A)
    // ══════════════════════════════════════════════════════════
    if args.get(1).map(|s| s.as_str()) == Some("mesh") {
        return mesh_cli::handle_mesh_cli(&args[2..]).await;
    }

    // ══════════════════════════════════════════════════════════
    // CLI Trust subcommands (workspace trust gate, Phase 1)
    // ══════════════════════════════════════════════════════════
    if args.get(1).map(|s| s.as_str()) == Some("trust") {
        std::process::exit(trust_cli::handle(&args[2..]));
    }

    // ══════════════════════════════════════════════════════════
    // CLI Skills subcommands (#333: operator-facing diagnostics —
    // "why is my skill not showing up?" without reading daemon logs)
    // ══════════════════════════════════════════════════════════
    if args.get(1).map(|s| s.as_str()) == Some("skills") {
        std::process::exit(skills_cli::handle(&args[2..]).await);
    }

    // Parse CLI flags (--daemon, --cwd, --resume, --think, --sandbox)
    let action = match startup::parse_cli_options(&args) {
        Ok(action) => action,
        Err(e) => {
            eprintln!("{}", e);
            eprintln!("\nFor usage information, try '--help'.");
            std::process::exit(1);
        }
    };

    let opts = match action {
        startup::CliAction::Version => {
            println!("{} {}", brand::BIN_CORE, brand::display_version());
            return Ok(());
        }
        startup::CliAction::Help => {
            startup::print_usage();
            return Ok(());
        }
        startup::CliAction::Run(opts) => opts,
    };

    // Workspace trust gate (Phase 1: shadow mode) — runs BEFORE the socket
    // binds so a refused workspace never announces availability, and before
    // any session, prompt load or scheduler exists. Shadow mode
    // (trust_gate.enabled=false, the default) records an audit event only.
    {
        let early_config = config::load_hierarchical_config(
            opts.config_path.as_deref(),
            std::path::Path::new(&opts.cwd_str),
            None,
        );
        if let Err(message) = trust_gate::enforce_workspace_trust(&opts, &early_config, None) {
            eprintln!("{message}");
            std::process::exit(1);
        }
    }

    // Bind daemon socket, announce it on stdout, redirect logs in daemon mode
    let (socket_path, server) = startup::bind_and_announce(&opts.cwd_str, opts.is_daemon).await?;

    // Load config, resolve model profile, build and pre-warm the API client
    let (kervan_config, api_client) = startup::load_config_and_api_client(&opts);
    kervan_core::engine::cost_tracker::init_global_pricing(&kervan_config);

    // Load skill prompt + long-term memory, combine into append_system_prompt
    let (combined_append_prompt, lean_subagent_prompt, memory_store, user_profile) =
        startup::load_prompts_and_memory(
            &opts.cwd_str,
            kervan_config.teams.enabled,
            &kervan_config.trust_gate,
        )
        .await;
    memory_store.set_decay_config(kervan_config.memory.clone());

    // #571: one registry per daemon. It must exist before the tool registry is
    // built so the memory tools resolve the calling session's store, and the
    // same instance is shared with cleanup and the IPC handlers.
    let memory_stores = Arc::new(engine::memory::MemoryStoreRegistry::with_default_path(
        Arc::clone(&memory_store),
        // Same resolution the store itself used; the empty sentinel means "no
        // state root", where the default store is inert anyway (#669).
        engine::memory::MemoryStore::default_memory_path().unwrap_or_default(),
    ));

    // Reuse existing project session or create a new one
    let session_id = startup::resolve_session_id(&opts.cwd_str);

    bootstrap_home_session(&kervan_config.model);

    backfill_cross_session_index(opts.is_daemon);

    // Daemon-wide singletons shared by the kit, the tools and SharedState
    let tool_health = engine::tool_health::ToolHealthHandle::default();
    let evolution_engine = Arc::new(engine::evolution::EvolutionEngine::new(
        std::path::Path::new(&opts.cwd_str),
    ));
    let telemetry_collector =
        engine::telemetry::retention::open_for_daemon(&kervan_config, &tool_health);
    let file_cache = Arc::new(tokio::sync::Mutex::new(
        engine::file_cache::FileCache::default_capacity(),
    ));
    let tool_result_store = Some(Arc::new(
        engine::tool_result_store::ToolResultStore::for_session(&session_id),
    ));

    // Headless engine kit: cron jobs, background tasks, team agents and
    // sub-agents run with full interactive parity minus the permission
    // bridge (they must never hang on a prompt).
    let project_registry = Arc::new(engine::projects::ProjectRegistry::new());
    let cron_manager = Arc::new(engine::cron::CronManager::new());
    let wake_manager = Arc::new(engine::wake::WakeManager::with_options(
        engine::wake::default_wake_path(),
        kervan_config.wake.max_concurrent,
        kervan_config.wake.max_payload_chars,
        kervan_config.wake.history_limit,
        kervan_config.wake.default_min_interval_secs,
    ));
    let catalog_path = std::path::Path::new(&opts.cwd_str)
        .join(".kervan")
        .join("catalog.jsonl");
    // A corrupt snapshot must not silently downgrade the daemon to a
    // non-persistent in-memory catalog. Preserve the bad file for forensics,
    // then reopen a persistent store rebuilt from the surviving event log.
    let catalog_store = Arc::new(
        match engine::catalog::CatalogStore::open(&catalog_path).await {
            Ok(store) => store,
            Err(err) => {
                kervan_core::log_lifecycle!(error,
                "[catalog] ERROR: cannot open catalog at {}: {err}. Preserving the file and rebuilding a persistent catalog.",
                catalog_path.display()
            );
                let backup = catalog_path.with_extension(format!("corrupt-{}", std::process::id()));
                if let Err(rename_err) = tokio::fs::rename(&catalog_path, &backup).await {
                    kervan_core::log_lifecycle!(
                        error,
                        "[catalog] ERROR: could not preserve corrupt catalog: {rename_err}"
                    );
                }
                engine::catalog::CatalogStore::open(&catalog_path)
                    .await
                    .unwrap_or_else(|fatal| {
                        kervan_core::log_lifecycle!(
                            error,
                            "[catalog] FATAL: cannot create a persistent catalog: {fatal}"
                        );
                        engine::catalog::CatalogStore::new_in_memory()
                    })
            }
        },
    );
    // #330: the catalog's skill layer indexes project-scope skills, so it
    // honours the same workspace trust snapshot as the Skill tool.
    catalog_store
        .set_trust_gate(kervan_config.trust_gate.clone())
        .await;
    let _catalog_poller =
        catalog_store.spawn_data_version_poller(std::time::Duration::from_millis(250), None);

    if kervan_config.catalog.reactive {
        let cwd_path = std::path::Path::new(&opts.cwd_str);
        let debounce = std::time::Duration::from_millis(kervan_config.catalog.debounce_ms);
        let _ = catalog_store
            .projection()
            .start_watcher_with_debounce(vec![cwd_path.to_path_buf()], debounce)
            .await;
    }

    let cwd_path = std::path::Path::new(&opts.cwd_str);
    let project_slug = engine::catalog::NamingTemplateEngine::detect_project_slug(cwd_path).await;
    let fleet_event_bus = Arc::new(engine::catalog::FleetEventBus::new(512));
    catalog_store
        .set_fleet_bus(&project_slug, Arc::clone(&fleet_event_bus))
        .await;
    // #208 W7: a "local-only" workspace never leaks catalog entries onto
    // the fleet bus (hence the mesh bridge) or into federation fan-out.
    catalog_store.set_fleet_visibility(kervan_config.catalog.fleet_visibility);
    let federated_catalog = Arc::new(
        engine::catalog::FederatedCatalog::new(project_registry.clone())
            .with_local_store(project_slug.clone(), (*catalog_store).clone())
            .with_fleet_bus(Arc::clone(&fleet_event_bus)),
    );
    let _bus_listener = federated_catalog.clone().spawn_bus_listener();
    catalog_store
        .set_federation(federated_catalog.clone())
        .await;
    catalog_store.set_memory_store(Arc::clone(&memory_store));

    let search_engine = Arc::new(engine::catalog::CatalogSearchEngine::new(
        &kervan_config.catalog.search,
    ));
    catalog_store
        .set_search_engine(Arc::clone(&search_engine))
        .await;

    if kervan_config.catalog.search.enabled {
        let search_engine_bg = Arc::clone(&search_engine);
        let fed_bg = federated_catalog.clone();
        tokio::spawn(async move {
            let _ =
                engine::catalog::search::index_all_fleet_projects(&fed_bg, &search_engine_bg).await;
        });
    }

    let _ = engine::catalog::reconcile_pointers_async(
        cwd_path.to_path_buf(),
        project_slug,
        catalog_store.event_log().clone(),
    )
    .await;

    // Prune ephemeral worktrees left over from crashed runs. Unmerged agent
    // work (unique commits or uncommitted changes) is preserved, never deleted.
    let _ = engine::team::worktree::WorktreeManager::cleanup_orphans(cwd_path).await;

    // #334: ONE activated-skill-directory cell for the whole daemon. Created
    // before the headless kit so the kit's permission bridge (below) and the
    // tool registry's Skill tool can share it — the activation and the
    // read-only allowance must never observe different cells.
    let skill_script_dirs = tools::builtins::script_dirs_cell();

    let mut headless_kit = engine::kit::HeadlessEngineKit {
        append_system_prompt: combined_append_prompt.clone(),
        append_system_prompt_subagent: lean_subagent_prompt,
        lean_subagent_context: kervan_config.teams.lean_subagent_context,
        fallback_models: kervan_config.fallback_models.clone(),
        max_retries_per_model: kervan_config.max_retries_per_model,
        context_window: kervan_config.context_window,
        auto_compact_threshold_ratio: kervan_config.auto_compact_threshold_ratio,
        max_tokens: kervan_config.max_tokens,
        micro_compact: engine::query_engine::MicroCompactConfig::from(&kervan_config),
        max_budget_usd: kervan_config.max_budget_usd,
        telemetry: telemetry_collector.clone(),
        evolution: Some(Arc::clone(&evolution_engine)),
        memory_store: Some(Arc::clone(&memory_store)),
        file_cache: Some(Arc::clone(&file_cache)),
        tool_result_store: tool_result_store.clone(),
        tool_health: Arc::clone(&tool_health),
        sessions_dir: None,
        project_registry: Some(Arc::clone(&project_registry)),
        catalog: Some(Arc::clone(&catalog_store)),
        fleet_bus: Some(Arc::clone(&fleet_event_bus)),
        conflict_policy: kervan_config.catalog.conflict_policy,
        cron: Some(Arc::clone(&cron_manager)),
        wake: Some(Arc::clone(&wake_manager)),
        task_manager: None,
        permission: None,
        api_timeout_secs: Some(kervan_config.network.api_timeout_secs),
        mesh: Default::default(),
        mesh_search_scatter: None,
    };

    // Permission state and the granted-dir lists must exist before the tool
    // registry: TeamTool clones the headless kit at construction, so the
    // teams.tool_permissions bridge has to be resolved first. The granted
    // dirs are seeded later (assemble_shared_state) — the Arcs are shared,
    // so seeds and live grants reach the tools and the bridge alike.
    let (permission_gate, permission_manager) =
        startup::build_permission_state(&kervan_config).await;
    let granted_search_dirs = permissions::GrantedSearchDirs::default();
    let granted_write_dirs = permissions::GrantedWriteDirs::default();
    // What the fixture harness declares for headless runs: the union of
    // toolbelt names across the enabled fixtures. Threaded into the headless
    // bridge so declared headless-safe tools (mailbox) resolve to Allow
    // instead of an instant fail-closed deny (#164). Empty when the fixture
    // loop is disabled — no declaration, no seeds.
    let declared_toolbelt = if kervan_config.fixtures.enabled {
        let dir = kervan_config
            .fixtures
            .dir
            .clone()
            .map(std::path::PathBuf::from)
            .or_else(crate::engine::fixture::default_fixture_dir);
        match dir {
            Some(dir) => crate::engine::fixture::FixtureRegistry::declared_toolbelt_union(&dir),
            // No state root and no configured dir: nothing is declared.
            None => Vec::new(),
        }
    } else {
        Vec::new()
    };
    headless_kit.permission = startup::build_team_permission_bridge(
        &kervan_config.teams,
        &permission_manager,
        &granted_search_dirs,
        &granted_write_dirs,
        &declared_toolbelt,
    )
    .await;
    // #334: stamp the global bundled-script allowance onto the headless bridge
    // AFTER the bridge is resolved (ReadOnly ⇒ None, nothing to stamp). Team
    // and sub-agent kits clone this kit, so stamping here reaches every
    // headless execution path; a project-local config can never set it, because
    // `allow_skill_scripts` is read from the GLOBAL config only.
    if let Some(bridge) = headless_kit.permission.as_mut() {
        bridge.allow_skill_scripts = kervan_config.trust_gate.allow_skill_scripts;
        bridge.skill_script_dirs = Some(Arc::clone(&skill_script_dirs));
    }

    // MCP eager boot connect. Each handshake RPC is bounded by
    // mcp_startup_timeout_secs, so a hung server cannot stall daemon startup;
    // a server that fails its first attempt registers no tools until a
    // reconnect or /mcp refresh succeeds. Buckets publish into the live
    // registry, so later catalog refreshes reach engines without a restart.
    let mcp_servers = if kervan_config.mcp_enabled {
        let mut servers = kervan_core::discovery::mcp_config::discover_mcp_servers(
            std::path::Path::new(&opts.cwd_str),
        )
        .await;
        let workspace_trusted = matches!(
            kervan_core::engine::trust::lookup(
                &kervan_config.trust_gate.trusted_workspaces,
                std::path::Path::new(&opts.cwd_str)
            ),
            kervan_core::engine::trust::TrustDecision::Trusted { .. },
        );
        let allow_project = kervan_config.mcp_allow_project_scope || workspace_trusted;
        if !allow_project {
            let gated: Vec<_> = servers
                .iter()
                .filter(|s| s.project_scope && !s.disabled)
                .collect();
            for s in &gated {
                kervan_core::log_lifecycle!(warn, "[mcp] NOT starting project-scope server '{}' from {} — untrusted workspace (#458). Run `kervan trust add` or set mcp_allow_project_scope=true in global config.", s.name, s.config_path);
            }
            if !gated.is_empty() {
                kervan_core::log_lifecycle!(
                    info,
                    "[mcp] {} project-scope server(s) withheld; user-scope servers start normally.",
                    gated.len()
                );
            }
        }
        servers.retain(|s| allow_project || !s.project_scope);
        servers
    } else {
        Vec::new()
    };
    let mcp_manager = kervan_core::mcp::ConnectionManager::start_all(
        mcp_servers,
        kervan_core::mcp::McpLaunchConfig::from(&kervan_config),
        Some(Arc::clone(&tool_health)),
    )
    .await;

    // Load (or mint) the sovereign mesh identity and pinned peer registry
    // BEFORE the tool registry: the federated search scatter must exist by
    // the time UnifiedSearchTool is constructed. No mesh transport starts
    // here — the TCP listener and stream router come up after the registry
    // so the inbound worker sandbox can snapshot it.
    let (mesh_identity, mesh_peer_registry) = if kervan_config.mesh.enabled {
        let state_dir = kervan_core::mesh::resolve_mesh_state_dir(Some(&kervan_config.mesh));
        kervan_core::mesh::warn_unimported_cwd_identity(
            &state_dir,
            std::path::Path::new(&opts.cwd_str),
        );
        kervan_core::mesh::migrate_legacy_mesh_state(&state_dir);
        let (id_path, peers_path) = kervan_core::mesh::mesh_state_paths(&state_dir);
        match kervan_core::mesh::NodeIdentity::load_or_create(
            &id_path,
            kervan_config.mesh.node_alias.clone(),
        ) {
            Ok(identity) => {
                // Self-diagnosing startup log (issue #186 follow-up): the
                // RESOLVED identity path, node URN, and a pubkey fingerprint
                // (first 12 hex of SHA-256 over the advertised key). Never
                // logs the key or seed itself.
                let resolved_id_path =
                    std::fs::canonicalize(&id_path).unwrap_or_else(|_| id_path.clone());
                kervan_core::log_lifecycle!(
                    info,
                    "[mesh] identity: file={} urn={} pubkey_fp={}",
                    resolved_id_path.display(),
                    identity.node_urn,
                    identity.pubkey_fingerprint()
                );
                match kervan_core::mesh::PeerRegistry::load_or_create(&peers_path) {
                    Ok(registry) => (Some(identity), Some(registry)),
                    Err(e) => {
                        kervan_core::log_lifecycle!(
                            warn,
                            "[mesh] Failed to initialize peer registry: {}",
                            e
                        );
                        (None, None)
                    }
                }
            }
            Err(e) => {
                kervan_core::log_lifecycle!(warn, "[mesh] Failed to load node identity: {}", e);
                (None, None)
            }
        }
    } else {
        (None, None)
    };

    // One scatter instance shared by UnifiedSearchTool, the /find IPC path
    // and the mesh router's Stream 0x08 leg. Without it, mesh-scoped search
    // fails loud instead of silently returning local-only results.
    let mesh_scatter = mesh_identity.as_ref().map(|id| {
        Arc::new(kervan_core::mesh::search::FederatedSearchScatter::new(
            id.clone(),
        ))
    });
    headless_kit.mesh_search_scatter = mesh_scatter.clone();

    // Build the live tool registry (core tools + MCP buckets + AgentTool +
    // ToolSearchTool tail).
    let (tool_registry, task_manager, skill_trust_cell) = startup::build_engine_registry(
        &opts.cwd_str,
        &opts.sandbox_config,
        &api_client,
        &evolution_engine,
        &headless_kit,
        &memory_store,
        &memory_stores,
        &mcp_manager,
        &kervan_config,
        &granted_search_dirs,
        &granted_write_dirs,
        &skill_script_dirs,
    )
    .await;
    headless_kit.task_manager = Some(Arc::clone(&task_manager));

    // Write metadata file for discovery by CLI
    write_meta(&socket_path, &opts.cwd_str, &session_id);

    // Distributed Fleet Mesh Transport Server, LAN Discovery & Event Bridge (Plans 23A, 23B, 23C)
    // The stream router multiplexes established peer connections: Stream 0x03
    // catalog events, Stream 0x05 inbound remote sub-agent dispatch (MeshWorker
    // sandbox), Stream 0x07 distributed aborts, and Stream 0x08 federated
    // search (inbound serve + outbound scatter). It doubles as the
    // production RemoteToolDispatcher for outbound cross-host team tasks.
    let (mesh_server, mesh_discovery, mesh_bridge, mesh_router) = if kervan_config.mesh.enabled {
        match (mesh_identity, mesh_peer_registry) {
            (Some(identity), Some(registry)) => {
                let reg_arc = Arc::new(tokio::sync::RwLock::new(registry.clone()));
                // The wire scrubber is built with the daemon's actual secret
                // values (#643): an empty list made the exact-secret pass a
                // no-op and left the regex passes as the only guard, which
                // nothing invoked on outbound payloads.
                let mut wire_secrets: Vec<String> = Vec::new();
                for profile in kervan_config.model_profiles.values() {
                    if let Some(key) = profile
                        .api_key
                        .as_deref()
                        .map(str::trim)
                        .filter(|k| !k.is_empty())
                    {
                        wire_secrets.push(key.to_string());
                    }
                }
                for secret in [
                    kervan_config.search.brave_api_key.as_deref(),
                    kervan_config.image.api_key.as_deref(),
                    kervan_config
                        .telegram
                        .as_ref()
                        .and_then(|t| t.token.as_deref()),
                    kervan_config
                        .feishu
                        .as_ref()
                        .and_then(|f| f.app_secret.as_deref()),
                    kervan_config.web.as_ref().and_then(|w| w.token.as_deref()),
                ]
                .into_iter()
                .flatten()
                {
                    let secret = secret.trim();
                    if !secret.is_empty() {
                        wire_secrets.push(secret.to_string());
                    }
                }
                let scrubber = Arc::new(kervan_core::mesh::WireScrubber::new(&wire_secrets));

                // Inbound execution sandbox: remote sub-agent tasks run in
                // an ephemeral dir under remote_worktree_base (defaulting to
                // ~/.kervan/mesh/worktrees with 0700 permissions), never in
                // caller paths.
                let sandbox_base = kervan_core::mesh::sandbox::resolve_remote_worktree_base(
                    kervan_config.mesh.remote_worktree_base.as_deref(),
                );
                let mesh_worker = Arc::new(
                    kervan_core::mesh::MeshWorker::new(
                        identity.clone(),
                        Some(sandbox_base.clone()),
                    )
                    .with_exact_secrets(&wire_secrets),
                );
                mesh_worker
                    .register_tool(Arc::new(
                        kervan_core::tools::builtins::SubagentTaskTool::new(
                            Arc::clone(&api_client),
                            headless_kit.clone(),
                            tool_registry.snapshot_without(
                                kervan_core::engine::team::executor::SUBAGENT_EXCLUDED_TOOLS,
                            ),
                            Some(Arc::clone(&project_registry)),
                        ),
                    ))
                    .await;

                let bridge = kervan_core::mesh::MeshEventBridge::start(
                    identity.clone(),
                    fleet_event_bus.clone(),
                    reg_arc.clone(),
                );
                let router = kervan_core::mesh::MeshStreamRouter::new(
                    identity.clone(),
                    reg_arc.clone(),
                    Some(Arc::clone(&mesh_worker)),
                    Some(sandbox_base),
                );
                router.set_bridge(bridge.clone()).await;
                router
                    .set_inbound_concurrency(kervan_config.mesh.inbound_concurrency)
                    .await;
                // Egress DLP: every outbound frame is scrubbed before
                // encryption (#643). Signed payloads were already scrubbed
                // pre-attestation via the worker guard above, so this final
                // pass is a no-op for healthy traffic and a fail-closed net
                // for everything else.
                router.set_wire_scrubber(Arc::clone(&scrubber)).await;
                bridge.set_wire_scrubber(Arc::clone(&scrubber)).await;
                // Cross-node Consent Gate (#636): elevated inbound tool
                // executions suspend until the operator approves or the
                // 120s ceiling elapses; pending requests are listed via
                // `meshStatus` and decided via `meshApproveConsent` /
                // `meshRejectConsent`.
                router
                    .set_consent_gate(Arc::new(
                        kervan_core::permissions::distributed_gate::DistributedConsentGate::default(
                        ),
                    ))
                    .await;

                // Store-and-forward agent mailbox (Stream 0x04, issue #115):
                // enveloped messages survive peer downtime, flush on the next
                // connect, and drain into a wake session. Payloads are data,
                // never instructions.
                let mailbox = Arc::new(
                    kervan_core::mesh::mailbox::AgentMailbox::new(identity.clone())
                        // Envelope payloads are scrubbed pre-sign with the
                        // same secret set, so the router's final wire pass
                        // stays a no-op for mailbox frames (#643).
                        .with_exact_secrets(&wire_secrets),
                );
                // Oversight journal persists across restarts (issue #192):
                // JSONL in the mesh state dir, seeded back at startup.
                mailbox
                    .set_journal_store(
                        kervan_core::mesh::resolve_mesh_state_dir(Some(&kervan_config.mesh))
                            .join("mailbox-journal.jsonl"),
                    )
                    .await;
                mailbox.load_journal().await;
                mailbox.set_wake(Arc::clone(&wake_manager)).await;
                if let Some(ref catalog) = headless_kit.catalog {
                    mailbox
                        .set_artifact_resolver(Arc::new(
                            kervan_core::mesh::mailbox::CatalogArtifactResolver::new(Arc::clone(
                                catalog,
                            )),
                        ))
                        .await;
                }
                router.set_mailbox_leg(Arc::clone(&mailbox)).await;

                // Federated search leg: inbound Stream 0x08 queries are
                // answered from the same memory/catalog layers the local
                // UnifiedSearchTool reads; outbound scatter queries reuse the
                // router as their per-peer dispatcher.
                if let Some(ref scatter) = mesh_scatter {
                    let handler = Arc::new(kervan_core::mesh::search::FederatedSearchHandler::new(
                        identity.clone(),
                    ));
                    let memory_for_search = Arc::clone(&memory_store);
                    let catalog_for_search = headless_kit.catalog.clone();
                    let registry_for_search = headless_kit.project_registry.clone();
                    let local_search: kervan_core::mesh::router::LocalFederatedSearch = Arc::new(
                        move |req: kervan_core::mesh::search::FederatedSearchRequest| {
                            let tool = kervan_core::tools::builtins::UnifiedSearchTool::new(
                                Arc::clone(&memory_for_search),
                                catalog_for_search.clone(),
                                registry_for_search.clone(),
                            );
                            Box::pin(async move { tool.local_federated_results(&req).await })
                        },
                    );
                    router
                        .set_search_leg(handler, Arc::clone(scatter), local_search)
                        .await;
                }

                {
                    let cas_cache_dir =
                        kervan_core::mesh::state::resolve_mesh_state_dir(Some(&kervan_config.mesh))
                            .join("cache")
                            .join("cas");
                    if let Ok(cas_store) = kervan_core::mesh::cas::CasStore::with_budget(
                        cas_cache_dir,
                        kervan_config.mesh.cas_budget_bytes,
                    ) {
                        let cas_store = Arc::new(cas_store);
                        mesh_worker.set_cas_store(cas_store.clone());
                        // Origin-side provenance (#208 W5): manifest-declared
                        // publications register a publisher-viewpoint entry in
                        // this node's own catalog.
                        if let Some(ref catalog) = headless_kit.catalog {
                            mesh_worker.set_catalog_store((**catalog).clone());
                        }
                        let cas_serve =
                            kervan_core::mesh::cas::CasServeHandler::from_store(cas_store.clone());
                        router
                            .set_cas_leg(
                                cas_store,
                                cas_serve,
                                kervan_core::mesh::cas::CAS_MAX_TRANSFER_BYTES,
                            )
                            .await;
                    }
                }

                let server_opt = match kervan_core::mesh::MeshTransportServer::start(
                    identity.clone(),
                    reg_arc.clone(),
                    &kervan_config.mesh,
                    scrubber,
                )
                .await
                {
                    Ok(srv) => {
                        kervan_core::log_lifecycle!(
                            info,
                            "[mesh] Fleet Mesh TCP listener active on {}",
                            srv.local_addr
                        );
                        srv.set_event_bridge(bridge.clone()).await;
                        srv.set_stream_router(router.clone()).await;
                        Some(Arc::new(srv))
                    }
                    Err(e) => {
                        kervan_core::log_lifecycle!(
                            warn,
                            "[mesh] Failed to bind mesh listener: {}",
                            e
                        );
                        None
                    }
                };

                let discovery_opt = match kervan_core::mesh::MeshDiscoveryManager::start(
                    identity,
                    kervan_config.mesh.clone(),
                    reg_arc,
                    server_opt.clone(),
                )
                .await
                {
                    Ok(disc) => Some(disc),
                    Err(e) => {
                        kervan_core::log_lifecycle!(
                            warn,
                            "[mesh-discovery] Failed to start discovery manager: {}",
                            e
                        );
                        None
                    }
                };

                (server_opt, discovery_opt, Some(bridge), Some(router))
            }
            _ => (None, None, None, None),
        }
    } else {
        (None, None, None, None)
    };

    // Late-bind the mesh handles onto the kit's shared cell. TeamTool (and
    // any other tool) cloned this kit BEFORE the mesh server started; every
    // clone holds the same cell, so binding here is visible to all of them
    // at call time — the frozen-None clone bug is gone.
    if let Some(ref srv) = mesh_server {
        headless_kit.mesh.set_server(Some(Arc::clone(srv)));
        headless_kit
            .mesh
            .set_peers(Some(Arc::clone(&srv.state.registry)));
    }
    if let Some(ref disc) = mesh_discovery {
        headless_kit.mesh.set_discovery(Some(Arc::clone(disc)));
    }
    if let Some(ref router) = mesh_router {
        headless_kit.mesh.set_remote_dispatcher(Some(Arc::new(
            kervan_core::mesh::MeshToolDispatcher::new(Arc::clone(router)),
        )));
    }

    // Spawn periodic background registry reload watcher so external changes
    // (CLI pinning, edits) are observed without restarting daemon.
    if let Some(ref srv) = mesh_server {
        let reg_watcher = Arc::clone(&srv.state.registry);
        let disc_watcher = mesh_discovery.clone();
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(std::time::Duration::from_secs(2));
            loop {
                interval.tick().await;
                let reloaded = kervan_core::mesh::refresh_registry(&reg_watcher).await;
                if reloaded {
                    if let Some(ref disc) = disc_watcher {
                        disc.reevaluate_discovered().await;
                    }
                }
            }
        });
    }

    // Assemble the daemon SharedState
    let (shared, should_exit) = startup::assemble_shared_state(
        opts.is_daemon,
        kervan_config,
        api_client,
        tool_registry,
        permission_gate,
        permission_manager,
        granted_search_dirs,
        granted_write_dirs,
        tool_health,
        evolution_engine,
        memory_store,
        memory_stores,
        user_profile,
        combined_append_prompt,
        skill_trust_cell,
        skill_script_dirs,
        opts.cwd_str.clone(),
        telemetry_collector,
        file_cache,
        tool_result_store,
        headless_kit,
        task_manager,
        opts.cli_thinking_config,
        opts.cli_resume_session_id,
        session_id,
        mcp_manager,
        fleet_event_bus,
        mesh_server,
        mesh_discovery,
        mesh_bridge,
        mesh_router,
    )
    .await;

    // Pre-seed the resident home base session in the registry so it remains
    // permanently in memory across client disconnects and project switches.
    {
        let shared_for_home = shared.clone();
        let home_cwd = startup::home_directory();
        let home_model = shared.kervan_config.read().unwrap().model.clone();
        let (home_session, is_new, resumed, _archived) = shared
            .session_registry
            .get_or_create_with_restore("home", || {
                build_shared_engine(
                    &shared_for_home,
                    home_cwd.clone(),
                    "home".to_string(),
                    home_model,
                    engine::trust::TrustScopeStatus::Unchecked,
                )
            })
            .await;
        let _ = ipc::lifecycle::lc_restore_session_history(
            &home_session,
            is_new,
            resumed,
            &home_cwd,
            "home",
        )
        .await;
    }

    // Start cron scheduler, event-driven wake system, memory cleanup, and
    // shutdown signal handlers
    kervan_core::engine::process_stats::start_lag_probe(opts.is_daemon);
    startup::start_cron_scheduler(&shared).await;
    startup::start_wake_system(&shared);
    startup::start_background_tasks(&shared, opts.is_daemon);

    // Main accept loop — one task per client connection
    startup::run_accept_loop(&server, &shared, &should_exit).await;

    // Cleanup. The RPC `shutdown` path reaches here by flipping should_exit
    // (SIGTERM/SIGINT run their own graceful_stop inside the handler task —
    // installed by startup::start_background_tasks — then process::exit(0),
    // so they never reach this block); cleanup_meta therefore serves only the
    // RPC shutdown path, and must run the same graceful cleanup before the
    // runtime drop cancels every spawned task: persist_all + MCP shutdown
    // (issue #419). The per-connection lc_session_close work is NOT
    // replicated — completed turns are already durable via the snapshot writer.
    cleanup_meta(&socket_path);
    // Drop the listener before the lock so a successor's socket is not unlinked.
    drop(server);
    startup::graceful_stop(&shared).await;
    kervan_core::log_lifecycle!(info, "kervan-core shutdown complete");
    Ok(())
}

#[cfg(test)]
mod daemon_limiter_tests {
    use super::*;
    use std::sync::atomic::Ordering;
    use std::time::Duration;

    #[test]
    fn reload_limiter_enforces_daemon_wide_budget_then_resets() {
        let limiter = PreHandshakeReloadLimiter::new();
        let start = std::time::Instant::now();
        let window = Duration::from_secs(60);
        for _ in 0..3 {
            assert!(limiter.try_allow(start, 3, window));
        }
        // 4th reload in the window is refused daemon-wide.
        assert!(!limiter.try_allow(start, 3, window));
        // A new window resets the budget.
        assert!(limiter.try_allow(start + window, 3, window));
    }

    #[tokio::test]
    async fn client_task_tracker_waits_for_tracked_tasks() {
        let tracker = ClientTaskTracker::default();
        let flag = Arc::new(AtomicBool::new(false));
        let worker_flag = Arc::clone(&flag);
        let handle = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(20)).await;
            worker_flag.store(true, Ordering::Relaxed);
        });
        tracker.track(handle);
        tracker.wait_all().await;
        assert!(flag.load(Ordering::Relaxed));
    }
}
