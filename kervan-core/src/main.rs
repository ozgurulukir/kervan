// `lc_*` handlers take `&PathBuf` to mirror the verbatim former inline code
// (same allowance as `shared_client.rs`).
#![allow(clippy::ptr_arg)]

#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

use kervan_core::ipc::protocol::{JSONRPC_INVALID_PARAMS, JSONRPC_INVALID_REQUEST};
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

pub(crate) const IPC_PROTOCOL_VERSION: &str = "1";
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
use engine::query_engine::{EngineEvent, QueryEngine, QueryEngineConfig, ThinkingConfig};
use engine::shared_session::{ClientId, SessionRegistry, SharedSession};
use engine::task_manager::TaskManager;
use ipc::events::{engine_event_params_with_owner, engine_event_to_notification};
use ipc::protocol::JsonRpcMessage;
use ipc::router::{parse_client_method, ClientMethod};
use ipc::server::{IpcConnection, IpcError, IpcWriter};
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
    session_registry: Arc<SessionRegistry>,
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
    memory_store: Arc<engine::memory::MemoryStore>,
    user_profile: Arc<engine::user_profile::UserProfileManager>,
    /// Local telemetry recorder (None if the telemetry DB cannot be opened).
    telemetry: Option<Arc<engine::telemetry::collector::TelemetryCollector>>,
    memory_archive: Arc<engine::memory::MemoryArchive>,
    memory_cleanup: Arc<engine::memory::MemoryCleanupScheduler>,
    evolution_engine: Arc<engine::evolution::EvolutionEngine>,
    cron_manager: Arc<engine::cron::CronManager>,
    /// Event-driven wake subscriptions (~/.kervan/wake.json).
    wake_manager: Arc<engine::wake::WakeManager>,
    project_registry: Arc<engine::projects::ProjectRegistry>,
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
        eprintln!(
            "[daemon] WARNING: could not write daemon meta {}: {}",
            meta_path.display(),
            e
        );
    }
}

fn cleanup_meta(socket_path: &std::path::Path) {
    // Best-effort cleanup: a stale meta file is harmless (next daemon overwrites it),
    // but log so operators can spot permission problems.
    if let Err(e) = std::fs::remove_file(socket_path.with_extension("json")) {
        if e.kind() != std::io::ErrorKind::NotFound {
            eprintln!("[daemon] WARNING: could not remove daemon meta: {}", e);
        }
    }
}

// ══════════════════════════════════════════════════════════
// Loop Header rendering for TUI
// ══════════════════════════════════════════════════════════

/// Render a Loop Header line when a new turn starts.
/// Outputs a formatted line like: `── Loop 1 ──`
/// If an agent_label is provided, includes it: `── Loop 1 (agent: sub) ──`
fn render_loop_header(turn_id: u32, agent_label: Option<&str>) {
    let label_part = match agent_label {
        Some(label) => format!(" ({})", label),
        None => String::new(),
    };
    eprintln!("── Loop {}{} ──", turn_id, label_part);
}

/// Update the Loop Header with statistics when a turn ends.
/// Outputs a formatted line like: `── Loop 1 ── tools: 3, 2.1s ──`
fn update_loop_header(turn_id: u32, tool_count: u32, duration_ms: u64) {
    let duration_secs = duration_ms as f64 / 1000.0;
    eprintln!(
        "── Loop {} ── tools: {}, {:.1}s ──",
        turn_id, tool_count, duration_secs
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

        // Home Base write boundaries: scratchpad workspace & ~/.kervan only
        let mut home_write = vec![cwd.clone()];
        let kervan_dir = engine::session_persistence::default_sessions_dir()
            .parent()
            .map(|p| p.to_path_buf())
            .unwrap_or_else(|| {
                PathBuf::from(std::env::var("HOME").unwrap_or_else(|_| "/tmp".into()))
                    .join(".kervan")
            });
        if !home_write.contains(&kervan_dir) {
            home_write.push(kervan_dir);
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
        memory_store: Some(Arc::clone(&shared.memory_store)),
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
            granted_dirs: Arc::clone(&shared.granted_dirs),
            granted_write_dirs,
            interactive: true,
            trust_scope,
            // #334: the GLOBAL knob (never project-overridable) plus the
            // daemon's shared activation cell. Interactive sessions still run
            // full rule resolution below the trust-scope gate, so a prompt (or
            // a deny rule) is unaffected by the allowance.
            allow_skill_scripts: cfg.trust_gate.allow_skill_scripts,
            skill_script_dirs: Some(Arc::clone(&shared.skill_script_dirs)),
        }),
        sessions_dir: None,
        api_timeout_secs: cfg.network.api_timeout_secs,
    })
}

fn spawn_shared_broadcast(
    writer: Arc<TokioMutex<IpcWriter>>,
    session: Arc<SharedSession>,
    client_id: ClientId,
    mut rx: tokio::sync::broadcast::Receiver<(EngineEvent, Option<ClientId>)>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        loop {
            match rx.recv().await {
                Ok((event, owner)) => {
                    // Terminal events are hand-delivered to the submitting
                    // client by its turn drain. Consume the hand-off first:
                    // once `release_submitter` has run, the check below no
                    // longer skips for the submitting client, and without the
                    // hand-off it would receive the Result/Error a second
                    // time (duplicated assistant messages on chat gateways).
                    if matches!(event, EngineEvent::Result(_) | EngineEvent::Error(_))
                        && session.take_terminal_handoff(client_id).await
                    {
                        continue;
                    }
                    if session.is_active_submitter(client_id).await {
                        continue;
                    }
                    let notif = engine_event_to_notification(&event);
                    // Stamp the notification with the owning client's id so
                    // gateways can drop other runs' events (telegram message
                    // duplication). Background runs broadcast with `owner ==
                    // None` and stay untagged — distinguishable from any
                    // connected client's run.
                    let params = engine_event_params_with_owner(&event, owner);
                    let mut conn_guard = writer.lock().await;
                    if conn_guard
                        .send_notification(&notif.method, params)
                        .await
                        .is_err()
                    {
                        break;
                    }
                }
                Err(tokio::sync::broadcast::error::RecvError::Lagged(n)) => {
                    eprintln!("Shared client {} lagged by {} events", client_id, n);
                }
                Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
            }
        }
    })
}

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
        eprintln!("client_id_changed notification failed: {e}");
    }
    shared.memory_store.switch_project(&target_cwd).await;
    if !is_target_home {
        shared
            .project_registry
            .ensure_registered(&target_cwd.to_string_lossy(), None)
            .await;
    }
    Ok(session.engine_read().await.get_messages().len())
}

/// Releases the session submitter when the spawned turn drain ends —
/// including on panic. `armed` is cleared once the normal release path has
/// run, so the guard only acts as a safety net.
struct SubmitterGuard {
    session: Arc<SharedSession>,
    client_id: ClientId,
    armed: bool,
}

impl Drop for SubmitterGuard {
    fn drop(&mut self) {
        if self.armed {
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
    // Wait for initialize request (handshake + protocol/resume validation)
    let (init_id, init_cwd, init_model, init_shared_session_id) =
        match lc_read_initialize(&mut conn, &shared).await {
            Some(t) => t,
            None => return,
        };

    let model = init_model
        .or_else(|| std::env::var("ANTHROPIC_MODEL").ok())
        .unwrap_or_else(|| shared.kervan_config.read().unwrap().model.clone());
    let work_cwd = init_cwd;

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
                eprintln!(
                    "[session-registry] WARNING: legacy migration skipped: {}",
                    error
                );
            }
        }
        eprintln!(
            "Client connecting to session '{}' (cwd: {})",
            session_id_clone,
            work_cwd.display()
        );
        let shared_clone = shared.clone();
        let model_clone = model.clone();
        let work_cwd_clone = work_cwd.clone();

        let (session, is_new, resumed) = shared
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

        // ── Resume session history: snapshot-first, legacy transcript fallback ──
        let resumed =
            lc_restore_session_history(&session, is_new, resumed, &work_cwd, &session_id_clone)
                .await;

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
        lc_session_close(
            &shared_clone,
            &session,
            client_id,
            &session_id_clone,
            &hook_cwd,
        )
        .await;

        eprintln!("Shared client {} session ended", client_id);
        return;
    }

    // All clients use shared mode.
    eprintln!("Client disconnected: no shared_session_id provided");
    let _ = conn
        .send_error(
            Some(init_id),
            JSONRPC_INVALID_REQUEST,
            "shared_session_id is required".into(),
        )
        .await;
}

/// Read and validate the `initialize` handshake.
///
/// Requests on an allowlisted **recovery** method (`crate::recovery`, #370) are
/// served first and the connection then keeps waiting for its handshake: those
/// methods are workspace-independent, so a client stuck in an untrusted/moved
/// workspace can still run the documented recovery sequence (`kervan trust add
/// '<path>'` + `kervan config reload`) without a daemon restart. Every other
/// non-`initialize` request is refused as before.
///
/// Returns `None` (after replying with the appropriate error) when the
/// handshake fails and the connection must be dropped.
async fn lc_read_initialize(
    conn: &mut IpcConnection,
    shared: &SharedState,
) -> Option<(
    ipc::protocol::RequestId,
    PathBuf,
    Option<String>,
    Option<String>,
)> {
    let init_msg = loop {
        let msg = match conn.recv_message().await {
            Ok(msg) => msg,
            Err(IpcError::ConnectionClosed) => {
                eprintln!("Client disconnected before initialize");
                return None;
            }
            Err(e) => {
                eprintln!("Error reading init: {}", e);
                return None;
            }
        };

        match msg {
            JsonRpcMessage::Request(req) => match parse_client_method(&req) {
                Ok(method) => match recovery::RecoveryRpc::from_method(&method) {
                    // #370: workspace-independent recovery RPCs do not need a
                    // session, so serve them before the handshake and keep
                    // waiting. The trust gate is not consulted here and does
                    // not need to be: the allowlist cannot reach workspace
                    // state.
                    Some(rpc) => {
                        recovery::serve(conn, shared, rpc, req.id.clone()).await;
                        continue;
                    }
                    None => break (req, method),
                },
                Err(e) => {
                    let _ = conn
                        .send_error(
                            Some(req.id),
                            JSONRPC_INVALID_REQUEST,
                            format!("Invalid init: {}", e),
                        )
                        .await;
                    return None;
                }
            },
            _ => return None,
        }
    };

    let (init_request, init_method) = init_msg;
    let init_id = init_request.id.clone();
    let (
        init_cwd,
        init_model,
        init_resume_session_id,
        init_shared_session_id,
        init_protocol_version,
    ) = match init_method {
        ClientMethod::Initialize {
            cwd: c,
            model: m,
            protocol_version: p,
            resume_session_id: r,
            shared_session_id: s,
            ..
        } => (c, m, r, s, p),
        _ => {
            let _ = conn
                .send_error(
                    Some(init_request.id),
                    JSONRPC_INVALID_REQUEST,
                    "Expected 'initialize' as first request".into(),
                )
                .await;
            return None;
        }
    };

    if let Some(protocol_version) = init_protocol_version {
        if protocol_version != IPC_PROTOCOL_VERSION {
            let _ = conn
                .send_error(
                    Some(init_id),
                    -32001,
                    format!(
                        "Incompatible IPC protocol version '{}'; daemon supports '{}'. Upgrade the client or daemon.",
                        protocol_version, IPC_PROTOCOL_VERSION
                    ),
                )
                .await;
            return None;
        }
    }

    if init_resume_session_id.is_some() {
        let _ = conn
            .send_error(
                Some(init_id),
                JSONRPC_INVALID_PARAMS,
                "resume_session_id is not supported; use shared_session_id instead".into(),
            )
            .await;
        return None;
    }

    Some((init_id, init_cwd, init_model, init_shared_session_id))
}

/// Restore session history for a shared session: snapshot-first, legacy
/// transcript fallback. Returns the final `resumed` flag.
///
/// Inspired by Claude Code: load pre-written summary + recent tail,
/// NEVER rebuild the full history or do on-demand API summarization.
async fn lc_restore_session_history(
    session: &Arc<SharedSession>,
    is_new: bool,
    mut resumed: bool,
    work_cwd: &PathBuf,
    session_id: &str,
) -> bool {
    let current_msg_count = session.engine_read().await.get_messages().len();
    if (is_new || current_msg_count == 0) && !resumed {
        let cwd_str_for_resume = work_cwd.to_string_lossy().to_string();
        // Surface-scoped resume: only this session's own transcript, never
        // another surface's (telegram must not inherit the web session).
        if let Some(rid) =
            engine::transcript::find_latest_session_for_cwd(&cwd_str_for_resume, session_id)
        {
            match engine::transcript::TranscriptWriter::load_async(&rid).await {
                Ok(entries) => {
                    let entry_count = entries.len();
                    let old_summary_obj = crate::engine::session_memory::SessionMemory::load(&rid);
                    let old_summary = old_summary_obj.get();
                    let has_summary = old_summary_obj.is_available();

                    // ── Three-tier loading strategy ──
                    let messages = if has_summary {
                        // Tier 1 (best): pre-written summary exists
                        // Load summary + last 200 entries only — instant
                        let tail_size = 200.min(entry_count);
                        eprintln!("Session resume: loading pre-written summary + {} recent entries (of {} total)",
                            tail_size, entry_count);
                        engine::transcript::rebuild_messages_from_transcript_limited(
                            &entries,
                            tail_size,
                            Some(&old_summary),
                        )
                    } else if entry_count <= 400 {
                        // Tier 2: small session, no summary — safe to rebuild all
                        eprintln!(
                            "Session resume: small session ({} entries), rebuilding all",
                            entry_count
                        );
                        engine::transcript::rebuild_messages_from_transcript(&entries)
                    } else {
                        // Tier 3 (fallback): large session with NO summary
                        // Don't rebuild all (would cause 10-min auto-compact).
                        // Load last 200 entries with a warning header instead.
                        let tail_size = 200.min(entry_count);
                        eprintln!(
                            "WARNING: Large session ({} entries) with no pre-written summary. \
                             Loading only last {} entries. Context from earlier turns may be lost. \
                             (Summary will be generated during this session for next time.)",
                            entry_count, tail_size
                        );
                        let mut msgs = engine::transcript::rebuild_messages_from_transcript_limited(
                            &entries, tail_size, None,
                        );

                        // Prepend a warning so the LLM knows context is incomplete
                        if !msgs.is_empty() {
                            let warning = crate::models::message::Message {
                                uuid: uuid::Uuid::new_v4().to_string(),
                                timestamp: chrono::Utc::now().to_rfc3339(),
                                content: crate::models::message::MessageContent::System {
                                    subtype: crate::models::message::SystemSubtype::CompactBoundary,
                                    content: format!(
                                        "[Session resumed — {} earlier conversation entries were omitted because no summary was available. \
                                         The current session will generate one for next time.]",
                                        entry_count - tail_size
                                    ),
                                },
                            };
                            msgs.insert(0, warning);
                        }
                        msgs
                    };

                    if !messages.is_empty() {
                        let mut engine = session.engine_write().await;
                        engine.set_messages(messages);

                        // Load and apply persisted token baseline
                        engine.load_token_baseline(&rid).await;

                        // Seed the new session's memory with the old summary
                        engine.seed_session_memory(&old_summary);

                        eprintln!(
                            "Resumed session {} ({} entries → {} messages)",
                            rid,
                            entry_count,
                            engine.get_messages().len()
                        );
                        resumed = true;
                    }
                }
                Err(e) => eprintln!("Failed to resume session {}: {}", rid, e),
            }
        }
    }
    resumed
}

/// Handle client disconnect for the last client of a shared session (Task 6.1):
/// session-close evolution hook, heuristic session memory, final persistence,
/// and session removal.
async fn lc_session_close(
    shared: &SharedState,
    session: &Arc<SharedSession>,
    client_id: ClientId,
    session_id: &str,
    hook_cwd: &str,
) {
    let is_last = session.remove_client(client_id).await;
    let cleanup_guard = if is_last {
        shared
            .session_registry
            .acquire_last_client_cleanup(session_id, session)
            .await
    } else {
        None
    };
    if is_last && cleanup_guard.is_some() {
        // ── Session-close evolution hook ──
        // Extract structured summary before removing the session.
        {
            let engine = session.engine_read().await;
            let messages = engine.get_messages();
            let usage = engine.get_usage().clone();
            let model = engine.get_model().to_string();
            let messages_clone = messages.to_vec();
            drop(engine);

            // Estimate session duration from first and last message timestamps
            let duration_secs = if let [first, .., last] = messages_clone.as_slice() {
                let first_ts = &first.timestamp;
                let last_ts = &last.timestamp;
                (|| -> Option<u64> {
                    let t1 = chrono::DateTime::parse_from_rfc3339(first_ts).ok()?;
                    let t2 = chrono::DateTime::parse_from_rfc3339(last_ts).ok()?;
                    Some((t2 - t1).num_seconds().max(0) as u64)
                })()
                .unwrap_or(0)
            } else {
                0
            };

            // Estimate total cost from token usage (Claude Sonnet pricing)
            let estimated_cost = (usage.input_tokens as f64 * 3.0e-6)
                + (usage.output_tokens as f64 * 15.0e-6)
                + (usage.cache_read_input_tokens.unwrap_or(0) as f64 * 0.3e-6);

            // ── Save session memory on close if not yet written ──
            // This ensures that even if the background updater never ran
            // (e.g., short session), the next startup will have a summary.
            {
                let engine = session.engine_read().await;
                if let Some(ref sm) = engine.get_session_memory() {
                    if !sm.is_available() && messages_clone.len() >= 4 {
                        eprintln!(
                            "Session close: generating heuristic session memory ({} messages)",
                            messages_clone.len()
                        );

                        let mut summary_parts = vec!["# Session Summary".to_string()];

                        // Extract user messages as task list
                        let mut task_descriptions = Vec::new();
                        for msg in &messages_clone {
                            if let crate::models::message::MessageContent::User {
                                message, ..
                            } = &msg.content
                            {
                                if let serde_json::Value::String(s) = &message.content {
                                    let first_line = s.lines().next().unwrap_or("");
                                    if !first_line.is_empty() && first_line.len() < 200 {
                                        task_descriptions.push(first_line.to_string());
                                    }
                                }
                            }
                        }

                        if !task_descriptions.is_empty() {
                            summary_parts.push("## Tasks Discussed".to_string());
                            for (i, task) in task_descriptions.iter().take(20).enumerate() {
                                summary_parts.push(format!("{}. {}", i + 1, task));
                            }
                        }

                        summary_parts.push(format!(
                            "\n## Stats\n- Messages: {}\n- Duration: {}s\n- Cost: ${:.4}",
                            messages_clone.len(),
                            duration_secs,
                            estimated_cost
                        ));

                        let summary = summary_parts.join("\n");
                        sm.update(summary);
                        eprintln!("Session memory saved on close ({} chars)", sm.get().len());
                    }
                }
            }

            shared
                .evolution_engine
                .on_session_close(
                    session_id,
                    hook_cwd,
                    &model,
                    &messages_clone,
                    &usage,
                    estimated_cost,
                    duration_secs,
                )
                .await;

            // Merge this session's stats into the persistent user profile
            // (~/.kervan/USER.md). Turns = user messages; tools_used counts
            // ToolUse blocks across assistant messages.
            {
                use crate::models::message::MessageContent;
                use std::collections::BTreeMap;
                let mut turns = 0u64;
                let mut tool_counts: BTreeMap<String, u32> = BTreeMap::new();
                for msg in &messages_clone {
                    match &msg.content {
                        // Synthetic tool-result/system injections are not
                        // turns — same semantics as the search backfill.
                        MessageContent::User { is_meta, .. } if !*is_meta => turns += 1,
                        MessageContent::Assistant { message, .. } => {
                            for block in &message.content {
                                if let crate::models::message::ContentBlock::ToolUse {
                                    name, ..
                                } = block
                                {
                                    *tool_counts.entry(name.clone()).or_insert(0) += 1;
                                }
                            }
                        }
                        _ => {}
                    }
                }
                let tools_total: u32 = tool_counts.values().sum();
                shared
                    .user_profile
                    .merge_session_stats(&engine::user_profile::SessionStats {
                        turns,
                        cost_usd: estimated_cost,
                        tools_used: tool_counts.into_iter().collect(),
                        duration_secs: duration_secs as f64,
                        // Task-type classification is not implemented; left
                        // empty rather than guessed.
                        task_types: Vec::new(),
                    });
                shared.user_profile.save();

                // Session-level telemetry (same values as the profile merge).
                if let Some(ref telemetry) = shared.telemetry {
                    let now = chrono::Utc::now().timestamp();
                    let total_tokens = usage.input_tokens + usage.output_tokens;
                    if let Err(e) = telemetry.record_session(
                        session_id,
                        now - duration_secs as i64,
                        now,
                        turns,
                        total_tokens,
                        estimated_cost,
                        tools_total as u64,
                        // File-change counting is not wired; honest zero.
                        0,
                    ) {
                        eprintln!("Telemetry record_session failed: {}", e);
                    }
                }

                // Finalize the cross-session search index: the query loop
                // stubbed this row (foreign key for message indexing); the
                // upsert here fills in the final turn count, cost and end
                // time.
                let now_rfc3339 = chrono::Utc::now().to_rfc3339();
                let started_rfc3339 = (chrono::Utc::now()
                    - chrono::Duration::seconds(duration_secs as i64))
                .to_rfc3339();
                if let Ok(db) = engine::cross_session_db::CrossSessionDb::new() {
                    let summary = engine::cross_session_db::SessionIndex {
                        id: session_id.to_string(),
                        cwd: hook_cwd.to_string(),
                        model,
                        started_at: started_rfc3339,
                        ended_at: now_rfc3339,
                        turn_count: turns as i32,
                        cost_usd: estimated_cost,
                    };
                    if let Err(e) = db.index_session(summary) {
                        eprintln!(
                            "[cross-session] WARNING: session summary not indexed: {}",
                            e
                        );
                    }
                }
            }
        }

        match shared.session_registry.persist_session(session_id).await {
            Ok(()) => {
                if session_id != "home" {
                    shared
                        .session_registry
                        .remove_after_last_client_cleanup(session_id)
                        .await;
                    eprintln!(
                        "Shared session '{}' removed (last client disconnected)",
                        session_id
                    );
                } else {
                    eprintln!(
                        "Home session 'home' persisted and kept resident in memory (persistent)",
                    );
                }
            }
            Err(error) => eprintln!(
                "[daemon] WARNING: keeping session '{}' in memory because final persistence failed: {}",
                session_id, error
            ),
        }
    }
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
            eprintln!("[service] Cannot find current exe: {}", e);
            return;
        }
    };

    let cwd = std::env::current_dir().unwrap_or_default();

    eprintln!(
        "[service] Launching daemon subprocess: {} --daemon",
        exe.display()
    );

    let mut child = match std::process::Command::new(&exe)
        .arg("--daemon")
        .arg("--cwd")
        .arg(&cwd)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
    {
        Ok(c) => c,
        Err(e) => {
            eprintln!("[service] Failed to spawn daemon subprocess: {}", e);
            return;
        }
    };

    // Monitor loop: wait for SCM shutdown or child exit
    loop {
        // Check if SCM requested shutdown
        if windows_service::is_shutdown_requested() {
            eprintln!("[service] SCM requested shutdown, stopping daemon...");
            // Kill child — the daemon's own SIGTERM handler will persist sessions.
            // On Windows, kill() sends a TerminateProcess which is forceful;
            // for graceful shutdown we'd need CTRL_BREAK_EVENT, but the daemon's
            // session persistence is also handled by its periodic save logic.
            if let Err(e) = child.kill() {
                eprintln!(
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
                eprintln!("[service] Daemon subprocess exited");
                break;
            }
            Ok(None) => {
                // Still running, wait a bit
                std::thread::sleep(std::time::Duration::from_millis(SERVICE_CHILD_POLL_MS));
            }
            Err(e) => {
                eprintln!("[service] Error waiting for daemon: {}", e);
                break;
            }
        }
    }

    // Ensure child is reaped; failure here would leak a zombie — surface it.
    if let Err(e) = child.wait() {
        eprintln!("[daemon] WARNING: child wait failed: {}", e);
    }
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().collect();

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

    // Reuse existing project session or create a new one
    let session_id = startup::resolve_session_id(&opts.cwd_str);

    // Bootstrap permanent home base session
    let home_dir = startup::home_directory();
    if let Err(e) = startup::bootstrap_home_session_in(
        &engine::session_persistence::default_sessions_dir(),
        &home_dir,
        &kervan_config.model,
    ) {
        eprintln!(
            "[session-registry] WARNING: failed to bootstrap home session: {}",
            e
        );
    }

    // Backfill historical session snapshots into the cross-session search
    // index. Idempotent (already-indexed sessions are skipped) and runs in
    // the background so startup never waits on it; daemon mode only —
    // one-shot CLI runs must not pay the scan.
    if opts.is_daemon {
        tokio::task::spawn_blocking(|| match engine::cross_session_db::CrossSessionDb::new() {
            Ok(db) => {
                let (sessions, messages) = db
                    .backfill_from_snapshots(&engine::session_persistence::default_sessions_dir());
                if sessions > 0 {
                    eprintln!(
                        "[cross-session] backfill: imported {} historical session(s) ({} messages)",
                        sessions, messages
                    );
                }
            }
            Err(e) => eprintln!("[cross-session] backfill skipped: {}", e),
        });
    }

    // Daemon-wide singletons shared by the kit, the tools and SharedState
    let tool_health = engine::tool_health::ToolHealthHandle::default();
    let evolution_engine = Arc::new(engine::evolution::EvolutionEngine::new(
        std::path::Path::new(&opts.cwd_str),
    ));
    let telemetry_collector = match engine::telemetry::collector::TelemetryCollector::new() {
        Ok(c) => {
            c.set_enabled(kervan_config.telemetry_enabled);
            Some(Arc::new(c))
        }
        Err(e) => {
            eprintln!("Telemetry disabled (DB open failed): {}", e);
            None
        }
    };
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
    let catalog_store = Arc::new(
        engine::catalog::CatalogStore::open(&catalog_path)
            .await
            .unwrap_or_else(|_| engine::catalog::CatalogStore::new_in_memory()),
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

    // Prune any dangling ephemeral worktrees or branches from previous crashes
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
            .unwrap_or_else(crate::engine::fixture::default_fixture_dir);
        crate::engine::fixture::FixtureRegistry::declared_toolbelt_union(&dir)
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
        kervan_core::discovery::mcp_config::discover_mcp_servers(std::path::Path::new(
            &opts.cwd_str,
        ))
        .await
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
                eprintln!(
                    "[mesh] identity: file={} urn={} pubkey_fp={}",
                    resolved_id_path.display(),
                    identity.node_urn,
                    identity.pubkey_fingerprint()
                );
                match kervan_core::mesh::PeerRegistry::load_or_create(&peers_path) {
                    Ok(registry) => (Some(identity), Some(registry)),
                    Err(e) => {
                        eprintln!("[mesh] Failed to initialize peer registry: {}", e);
                        (None, None)
                    }
                }
            }
            Err(e) => {
                eprintln!("[mesh] Failed to load node identity: {}", e);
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
                let scrubber = kervan_core::mesh::WireScrubber::new(&[]);

                // Inbound execution sandbox: remote sub-agent tasks run in
                // an ephemeral dir under remote_worktree_base (defaulting to
                // ~/.kervan/mesh/worktrees with 0700 permissions), never in
                // caller paths.
                let sandbox_base = kervan_core::mesh::sandbox::resolve_remote_worktree_base(
                    kervan_config.mesh.remote_worktree_base.as_deref(),
                );
                let mesh_worker = Arc::new(kervan_core::mesh::MeshWorker::new(
                    identity.clone(),
                    Some(sandbox_base.clone()),
                ));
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

                // Store-and-forward agent mailbox (Stream 0x04, issue #115):
                // enveloped messages survive peer downtime, flush on the next
                // connect, and drain into a wake session. Payloads are data,
                // never instructions.
                let mailbox = Arc::new(kervan_core::mesh::mailbox::AgentMailbox::new(
                    identity.clone(),
                ));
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

                // CAS deliverable-transfer leg (Stream 0x06): serves locally
                // cached artifacts to authorized peers over the existing session
                // multiplex, and receives the worker-side publication of
                // caller-requested deliverables (issue #160 item 5).
                // Authorization rides the pin registry's tenant boundary;
                // integrity rides the receiver's SHA-256 verification.
                {
                    let cas_cache_dir =
                        kervan_core::mesh::state::resolve_mesh_state_dir(Some(&kervan_config.mesh))
                            .join("cache")
                            .join("cas");
                    if let Ok(cas_store) = kervan_core::mesh::cas::CasStore::new(cas_cache_dir) {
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
                        eprintln!(
                            "[mesh] Fleet Mesh TCP listener active on {}",
                            srv.local_addr
                        );
                        srv.set_event_bridge(bridge.clone()).await;
                        srv.set_stream_router(router.clone()).await;
                        Some(Arc::new(srv))
                    }
                    Err(e) => {
                        eprintln!("[mesh] Failed to bind mesh listener: {}", e);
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
                        eprintln!("[mesh-discovery] Failed to start discovery manager: {}", e);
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
        let (home_session, is_new, resumed) = shared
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
        let _ = lc_restore_session_history(&home_session, is_new, resumed, &home_cwd, "home").await;
    }

    // Start cron scheduler, event-driven wake system, memory cleanup, and
    // shutdown signal handlers
    startup::start_cron_scheduler(&shared).await;
    startup::start_wake_system(&shared);
    startup::start_background_tasks(&shared);

    // Main accept loop — one task per client connection
    startup::run_accept_loop(&server, &shared, &should_exit).await;

    // Cleanup
    cleanup_meta(&socket_path);
    drop(server);
    eprintln!("kervan-core shutdown complete");
    Ok(())
}
