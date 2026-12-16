//! Shared-mode client RPC handling and request loop.
#![allow(clippy::too_many_arguments, clippy::ptr_arg)]
pub(crate) mod broadcast;
pub(crate) use broadcast::spawn_shared_broadcast;
// Wire-contract application error codes (ipc/protocol.rs); children import
// these via `use super::{...}` so no send site hardcodes a raw number.
pub(crate) use crate::ipc::protocol::{
    JSONRPC_APP_ERROR, JSONRPC_PROJECT_ERROR, JSONRPC_SESSION_BUSY, JSONRPC_SESSION_MUTATION_BUSY,
};
pub(crate) mod catalog;
pub(crate) mod cron;
pub(crate) mod evolution;
pub(crate) mod export_path;
pub(crate) mod git;
pub(crate) mod history;
pub(crate) mod mcp;
pub(crate) mod memory;
pub(crate) mod mesh;
pub(crate) mod mesh_scoping;
pub(crate) mod permissions;
pub(crate) mod permissions_mode;
pub(crate) mod projects;
pub(crate) mod session;
pub(crate) mod session_info;
pub(crate) mod sessions;
pub(crate) mod spec;
pub(crate) mod system;
pub(crate) mod tasks;
pub(crate) mod team;
pub(crate) mod telemetry;
pub(crate) mod telemetry_reply;
pub(crate) mod template;
pub(crate) mod tools;
pub(crate) mod trust;
pub(crate) mod wake;
pub(crate) mod web_roots;
use kervan_core::engine::query_engine::EngineEvent;
use kervan_core::engine::shared_session::{ClientId, SharedSession};
use kervan_core::ipc::protocol::JsonRpcMessage;
use kervan_core::ipc::protocol::{JSONRPC_INVALID_REQUEST, JSONRPC_METHOD_NOT_FOUND};
use kervan_core::ipc::router::{parse_client_method, ClientMethod};
use kervan_core::ipc::server::{IpcConnection, IpcError, IpcWriter};
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use tokio::sync::Mutex as TokioMutex;

use self::catalog::*;
use self::cron::*;
use self::evolution::*;
use self::git::*;
use self::history::*;
use self::mcp::*;
use self::memory::*;
use self::permissions::*;
use self::permissions_mode::scm_permissions_set_mode;
use self::projects::*;
use self::session::*;
use self::spec::*;
use self::system::*;
use self::tasks::*;
use self::team::*;
use self::telemetry::*;
use self::template::*;
use self::tools::*;
use self::trust::*;
use self::wake::*;
use crate::SharedState;

/// Loop control returned by `scm_*` handlers that contain early exits.
pub(super) enum ScmFlow {
    Continue,
    Break,
}

pub(super) type WriterRef<'a> = &'a Arc<TokioMutex<IpcWriter>>;

pub(super) async fn handle_shared_client(
    conn: IpcConnection,
    shared: SharedState,
    mut session: Arc<SharedSession>,
    mut client_id: ClientId,
    broadcast_rx: tokio::sync::broadcast::Receiver<(EngineEvent, Option<ClientId>)>,
    mut work_cwd: PathBuf,
    mut session_id: String,
) -> (Arc<SharedSession>, ClientId, String, PathBuf) {
    // Split reader/writer: the request loop owns the reader and parks on it
    // waiting for the next request, while spawned turn drains, broadcasts and
    // cron events write through the shared writer without contention.
    let (mut reader, writer) = conn.into_split();

    // Spawn background task to forward broadcast events to this client (Task 5.2)
    let mut broadcast_handle =
        spawn_shared_broadcast(writer.clone(), session.clone(), client_id, broadcast_rx);

    // Dynamic subscription handle for fleet catalog events (Plan 17)
    let mut catalog_sub_handle: Option<tokio::task::JoinHandle<()>> = None;

    // Spawn background task to forward cron results to this client.
    // Cron jobs run independently (not tied to any session), so their
    // results are delivered via a separate broadcast channel.
    let conn_for_cron = Arc::clone(&writer);
    let mut cron_rx = shared.cron_manager.subscribe();
    let cron_broadcast_handle = tokio::spawn(async move {
        loop {
            match cron_rx.recv().await {
                Ok(cron_result) => {
                    let mut conn_guard = conn_for_cron.lock().await;
                    let params = serde_json::json!({
                        "job_id": cron_result.job_id,
                        "job_name": cron_result.job_name,
                        "text": cron_result.text,
                        "timestamp": cron_result.timestamp,
                    });
                    if conn_guard
                        .send_notification("cron_result", params)
                        .await
                        .is_err()
                    {
                        break; // Client disconnected
                    }
                }
                Err(tokio::sync::broadcast::error::RecvError::Lagged(n)) => {
                    kervan_core::log_lifecycle!(
                        warn,
                        client_id = client_id,
                        "Cron result receiver lagged by {} events",
                        n
                    );
                    continue;
                }
                Err(tokio::sync::broadcast::error::RecvError::Closed) => {
                    break;
                }
            }
        }
    });

    // Spawn background task to forward wake results to this client.
    // Wake sessions run independently (not tied to any session), so their
    // results ride a separate broadcast channel, mirroring cron results.
    let conn_for_wake = Arc::clone(&writer);
    let mut wake_rx = shared.wake_manager.subscribe();
    let wake_broadcast_handle = tokio::spawn(async move {
        loop {
            match wake_rx.recv().await {
                Ok(wake_result) => {
                    let mut conn_guard = conn_for_wake.lock().await;
                    let params = serde_json::json!({
                        "subscription_id": wake_result.subscription_id,
                        "subscription_name": wake_result.subscription_name,
                        "event_kind": wake_result.event_kind,
                        "text": wake_result.text,
                        "timestamp": wake_result.timestamp,
                    });
                    if conn_guard
                        .send_notification("wake_result", params)
                        .await
                        .is_err()
                    {
                        break; // Client disconnected
                    }
                }
                Err(tokio::sync::broadcast::error::RecvError::Lagged(n)) => {
                    kervan_core::log_lifecycle!(
                        warn,
                        client_id = client_id,
                        "Wake result receiver lagged by {} events",
                        n
                    );
                    continue;
                }
                Err(tokio::sync::broadcast::error::RecvError::Closed) => {
                    break;
                }
            }
        }
    });

    // ── Shared-mode RPC loop ──
    loop {
        if shared.should_exit.load(Ordering::Relaxed) {
            break;
        }

        let msg = {
            match reader.recv_message().await {
                Ok(msg) => msg,
                Err(IpcError::ConnectionClosed) => {
                    kervan_core::log_lifecycle!(
                        info,
                        session_id = %session_id,
                        client_id = client_id,
                        cwd = %work_cwd.display(),
                        "Shared client {} disconnected",
                        client_id
                    );
                    break;
                }
                Err(e) => {
                    kervan_core::log_lifecycle!(
                        warn,
                        session_id = %session_id,
                        client_id = client_id,
                        cwd = %work_cwd.display(),
                        "Shared client {} IPC error: {}",
                        client_id,
                        e
                    );
                    break;
                }
            }
        };

        // #457 finding 4: response/error/notification frames on the request
        // connection used to fall through with no reply and no log — a
        // client sending a notification-shaped request hung forever. They
        // are now answered with an invalid-request error (id null per
        // JSON-RPC) and logged.
        if !matches!(msg, JsonRpcMessage::Request(_)) {
            kervan_core::log_lifecycle!(
                info,
                session_id = %session_id,
                client_id = client_id,
                cwd = %work_cwd.display(),
                "Shared client {} sent a non-request frame; replying invalid-request",
                client_id
            );
            {
                let mut conn_guard = writer.lock().await;
                let _ = conn_guard
                    .send_error(
                        None,
                        JSONRPC_INVALID_REQUEST,
                        "Only JSON-RPC requests are accepted on this connection".into(),
                    )
                    .await;
            }
            continue;
        }
        if let JsonRpcMessage::Request(req) = msg {
            let id = req.id.clone();
            match parse_client_method(&req) {
                Ok(method) => {
                    match method {
                        // ── Task 5.1: submitMessage in shared mode ──
                        ClientMethod::SubmitMessage {
                            prompt,
                            attachments,
                            ..
                        } => {
                            match scm_submit_message(
                                &session,
                                &writer,
                                &shared,
                                client_id,
                                &session_id,
                                id,
                                prompt,
                                attachments,
                            )
                            .await
                            {
                                ScmFlow::Break => break,
                                ScmFlow::Continue => continue,
                            }
                        }

                        // ── Task 5.3: abort — any client can call ──
                        // Known window: an abort landing while a submit's
                        // setup is running (which resets the abort watch) can
                        // be wiped; the window is sub-millisecond outside
                        // auto-compact and predates the concurrent loop.
                        ClientMethod::Abort => {
                            scm_abort(&session, &writer, id).await;
                        }

                        // ── Task 6.2: shutdown in shared mode ──
                        ClientMethod::Shutdown => match scm_shutdown(&shared, &writer, id).await {
                            ScmFlow::Break => break,
                            ScmFlow::Continue => continue,
                        },

                        ClientMethod::UpdateSettings { settings } => {
                            scm_update_settings(&session, &writer, id, settings).await;
                        }

                        ClientMethod::PermissionResponse {
                            tool_use_id,
                            decision,
                            rule,
                        } => {
                            scm_permission_response(
                                &shared,
                                &writer,
                                id,
                                &session_id,
                                tool_use_id,
                                decision,
                                rule,
                            )
                            .await;
                        }

                        ClientMethod::Initialize { .. } => {
                            scm_initialize(&writer, id).await;
                        }

                        // ── Task 5.3: Read-only operations — always allowed ──
                        ClientMethod::ListTools => {
                            scm_list_tools(&shared, &writer, id).await;
                        }
                        ClientMethod::ListMcpServers => {
                            scm_list_mcp_servers(&shared, &work_cwd, &writer, id).await;
                        }
                        ClientMethod::McpRefresh { server } => {
                            scm_mcp_refresh(&shared, server, &writer, id).await;
                        }
                        ClientMethod::ListSkills => {
                            scm_list_skills(&shared, &work_cwd, &writer, id).await;
                        }
                        ClientMethod::ListPlugins => {
                            scm_list_plugins(&work_cwd, &writer, id).await;
                        }
                        ClientMethod::GitStatus => {
                            scm_git_status(&work_cwd, &writer, id).await;
                        }
                        ClientMethod::GitDiff => {
                            scm_git_diff(&work_cwd, &writer, id).await;
                        }

                        // ── Task 5.3: Write operations — blocked if ActiveSubmitter exists ──
                        ClientMethod::Compact => match scm_compact(&session, &writer, id).await {
                            ScmFlow::Break => break,
                            ScmFlow::Continue => continue,
                        },
                        ClientMethod::ClearSession => {
                            scm_clear_session(&shared, &session, &session_id, &writer, id).await;
                        }
                        ClientMethod::SwitchModel {
                            model,
                            session_id: sid,
                        } => {
                            scm_switch_model(
                                (&session, &session_id),
                                &shared,
                                &writer,
                                id,
                                model,
                                sid,
                            )
                            .await;
                        }
                        ClientMethod::GitCommit { message } => {
                            // Commit is a WRITE operation (#456): blocked while an active submitter owns the session.
                            if session.has_active_submitter().await {
                                let mut conn_guard = writer.lock().await;
                                let _ = conn_guard
                                    .send_error(
                                        Some(id.clone()),
                                        JSONRPC_APP_ERROR,
                                        "gitCommit refused: a turn is active on this session; commits are write operations and cannot run concurrently with a submit.".to_string(),
                                    )
                                    .await;
                                continue;
                            }
                            scm_git_commit(&work_cwd, &writer, id, message).await;
                        }

                        ClientMethod::TaskCreate {
                            description,
                            prompt,
                        } => {
                            scm_task_create(&shared, &work_cwd, &writer, id, description, prompt)
                                .await;
                        }
                        ClientMethod::TaskList => {
                            scm_task_list(&shared, &writer, id).await;
                        }
                        ClientMethod::TaskStatus { task_id } => {
                            scm_task_status(&shared, &writer, id, task_id).await;
                        }
                        ClientMethod::TaskStop { task_id } => {
                            scm_task_stop(&shared, &writer, id, task_id).await;
                        }
                        ClientMethod::MemoryList => {
                            scm_memory_list(&shared, &work_cwd, &writer, id).await;
                        }
                        ClientMethod::MemoryAdd { content, category } => {
                            scm_memory_add(&shared, &work_cwd, &writer, id, content, category)
                                .await;
                        }
                        ClientMethod::MemoryDelete { id: mem_id } => {
                            scm_memory_delete(&shared, &work_cwd, &writer, id, mem_id).await;
                        }
                        ClientMethod::MemoryClear => {
                            scm_memory_clear(&shared, &work_cwd, &writer, id).await;
                        }
                        ClientMethod::MemoryStats => {
                            scm_memory_stats(&shared, &work_cwd, &writer, id).await;
                        }
                        ClientMethod::MemoryArchive { id: mem_id } => {
                            scm_memory_archive(&shared, &work_cwd, &writer, id, mem_id).await;
                        }
                        ClientMethod::MemoryRestore { id: mem_id } => {
                            scm_memory_restore(&shared, &work_cwd, &writer, id, mem_id).await;
                        }
                        ClientMethod::MemoryArchiveList => {
                            scm_memory_archive_list(&shared, &writer, id).await;
                        }
                        ClientMethod::MemoryCleanup => {
                            scm_memory_cleanup(&shared, &writer, id).await;
                        }
                        ClientMethod::CronAdd {
                            name,
                            prompt,
                            schedule,
                            cwd,
                        } => {
                            scm_cron_add(&shared, &writer, id, name, prompt, schedule, cwd).await;
                        }
                        ClientMethod::CronRemove { id: job_id } => {
                            scm_cron_remove(&shared, &writer, id, job_id).await;
                        }
                        ClientMethod::CronToggle { id: job_id } => {
                            scm_cron_toggle(&shared, &writer, id, job_id).await;
                        }
                        ClientMethod::CronList => {
                            scm_cron_list(&shared, &writer, id).await;
                        }
                        ClientMethod::WakeAdd {
                            name,
                            event_pattern,
                            prompt,
                            cwd,
                            min_interval_secs,
                            dedup_window_secs,
                            quiet_hours,
                        } => {
                            scm_wake_add(
                                &shared,
                                &writer,
                                id,
                                name,
                                event_pattern,
                                prompt,
                                cwd,
                                min_interval_secs,
                                dedup_window_secs,
                                quiet_hours,
                            )
                            .await;
                        }
                        ClientMethod::WakeRemove { id: sub_id } => {
                            scm_wake_remove(&shared, &writer, id, sub_id).await;
                        }
                        ClientMethod::WakeToggle { id: sub_id } => {
                            scm_wake_toggle(&shared, &writer, id, sub_id).await;
                        }
                        ClientMethod::WakeList => {
                            scm_wake_list(&shared, &writer, id).await;
                        }
                        ClientMethod::WakeStatus => {
                            scm_wake_status(&shared, &writer, id).await;
                        }
                        ClientMethod::ProjectsList => {
                            scm_projects_list(&shared, &writer, id).await;
                        }
                        ClientMethod::ProjectsSwitch { id_prefix } => {
                            scm_projects_switch(
                                &shared,
                                &writer,
                                &mut session,
                                &mut client_id,
                                &mut broadcast_handle,
                                &mut session_id,
                                &mut work_cwd,
                                id,
                                id_prefix,
                            )
                            .await;
                        }
                        ClientMethod::ProjectsNew { cwd, description } => {
                            scm_projects_new(
                                &shared,
                                &writer,
                                &mut session,
                                &mut client_id,
                                &mut broadcast_handle,
                                &mut session_id,
                                &mut work_cwd,
                                id,
                                cwd,
                                description,
                            )
                            .await;
                        }
                        ClientMethod::ProjectsUpdateDesc {
                            id_prefix,
                            description,
                        } => {
                            scm_projects_update_desc(&shared, &writer, id, id_prefix, description)
                                .await;
                        }
                        ClientMethod::ProjectsRemove { id_prefix } => {
                            scm_projects_remove(&shared, &writer, id, id_prefix).await;
                        }
                        ClientMethod::ProjectsStatus { id_prefix } => {
                            scm_projects_status(&shared, &writer, id, id_prefix).await;
                        }
                        ClientMethod::TalkTail { count } => {
                            scm_talk_tail(&session, &writer, id, count).await;
                        }
                        ClientMethod::SearchHistory { query, max_results } => {
                            scm_search_history(&session, &writer, id, query, max_results).await;
                        }
                        ClientMethod::DocUpload { file_path } => {
                            scm_doc_upload(&writer, id, file_path).await;
                        }
                        ClientMethod::Export { output_path } => {
                            scm_export(&session, &work_cwd, &writer, id, output_path).await;
                        }

                        // ── Spec-Driven Development RPC ──
                        ClientMethod::SpecNew {
                            feature_name,
                            workflow,
                            spec_type,
                        } => {
                            scm_spec_new(&work_cwd, &writer, id, feature_name, workflow, spec_type)
                                .await;
                        }
                        ClientMethod::SpecList => {
                            scm_spec_list(&work_cwd, &writer, id).await;
                        }
                        ClientMethod::SpecShow { feature_name } => {
                            scm_spec_show(&work_cwd, &writer, id, feature_name).await;
                        }
                        ClientMethod::SpecStatus { feature_name } => {
                            scm_spec_status(&work_cwd, &writer, id, feature_name).await;
                        }
                        ClientMethod::SpecRun {
                            feature_name,
                            task_id,
                        } => {
                            match scm_spec_run(&work_cwd, &writer, id, feature_name, task_id).await
                            {
                                ScmFlow::Break => break,
                                ScmFlow::Continue => continue,
                            }
                        }
                        ClientMethod::SpecEdit {
                            feature_name,
                            phase,
                        } => {
                            scm_spec_edit(&work_cwd, &writer, id, feature_name, phase).await;
                        }

                        // ── Team Management RPC ──
                        ClientMethod::TeamSpawn {
                            count,
                            mode,
                            task,
                            policy,
                            project,
                        } => {
                            match scm_team_spawn(
                                &shared, &work_cwd, &writer, id, count, mode, task, policy, project,
                            )
                            .await
                            {
                                ScmFlow::Break => break,
                                ScmFlow::Continue => continue,
                            }
                        }
                        ClientMethod::TeamList => {
                            scm_team_list(&shared, &writer, id).await;
                        }
                        ClientMethod::TeamStatus { team_id } => {
                            scm_team_status(&shared, &writer, id, team_id).await;
                        }
                        ClientMethod::TeamResults { team_id } => {
                            scm_team_results(&shared, &writer, id, team_id).await;
                        }
                        ClientMethod::TeamAbort { team_id } => {
                            scm_team_abort(&shared, &writer, id, team_id).await;
                        }
                        ClientMethod::TeamExecute { team_id } => {
                            scm_team_execute(&shared, &work_cwd, &writer, id, team_id).await;
                        }
                        ClientMethod::TeamSpawnAndRun {
                            count,
                            mode,
                            task,
                            policy,
                            step_by_step,
                            team,
                            project,
                        } => {
                            match scm_team_spawn_and_run(
                                &shared,
                                &work_cwd,
                                &writer,
                                id,
                                count,
                                mode,
                                task,
                                policy,
                                step_by_step,
                                team,
                                project,
                            )
                            .await
                            {
                                ScmFlow::Break => break,
                                ScmFlow::Continue => continue,
                            }
                        }
                        ClientMethod::TeamPause { team_id } => {
                            scm_team_pause(&shared, &writer, id, team_id).await;
                        }
                        ClientMethod::TeamResume {
                            team_id,
                            injected_state,
                        } => {
                            scm_team_resume(&shared, &writer, id, team_id, injected_state).await;
                        }
                        ClientMethod::TeamInjectState { team_id, state } => {
                            scm_team_inject_state(&shared, &writer, id, team_id, state).await;
                        }
                        ClientMethod::TeamSubscribe { team_id } => {
                            scm_team_subscribe(&shared, &writer, id, team_id).await;
                        }

                        // ── Template Engine handlers ──
                        ClientMethod::TemplateList => {
                            scm_template_list(&writer, id).await;
                        }
                        ClientMethod::TemplateCreate { json } => {
                            scm_template_create(&writer, id, json).await;
                        }
                        ClientMethod::TemplateDelete { name } => {
                            scm_template_delete(&writer, id, name).await;
                        }
                        ClientMethod::TemplateExport { name } => {
                            scm_template_export(&writer, id, name).await;
                        }
                        ClientMethod::TemplateImport { url } => {
                            scm_template_import(&writer, id, url).await;
                        }

                        // ── Git Integration handlers ──
                        // #456 finding 1: every git/GitHub operation runs in
                        // the SESSION workspace (work_cwd), never the daemon
                        // process cwd — a client attached to an approved
                        // workspace must not be able to open a PR against a
                        // different repository than the one it was
                        // authorized for.
                        ClientMethod::GitPrList => {
                            scm_git_pr_list(&work_cwd, &writer, id).await;
                        }
                        ClientMethod::GitPrCreate {
                            title,
                            body,
                            base,
                            head,
                        } => {
                            // #456 finding 1: the head field is plumbed
                            // through instead of being silently discarded.
                            scm_git_pr_create(&work_cwd, &writer, id, title, body, base, head)
                                .await;
                        }
                        ClientMethod::GitBranchList => {
                            scm_git_branch_list(&work_cwd, &writer, id).await;
                        }
                        ClientMethod::GitConflictCheck => {
                            scm_git_conflict_check(&work_cwd, &writer, id).await;
                        }

                        // ── Model Router handlers ──
                        ClientMethod::ModelList => {
                            scm_model_list(&writer, id).await;
                        }
                        ClientMethod::ModelRoute { task } => {
                            scm_model_route(&writer, id, task).await;
                        }
                        ClientMethod::ModelBudget => {
                            scm_model_budget(&writer, id).await;
                        }

                        // ── Telemetry handlers ──
                        ClientMethod::TelemetryStats { since } => {
                            let _ = scm_telemetry_stats(&shared, &writer, id, since).await;
                        }
                        ClientMethod::TelemetryTrends { days } => {
                            let _ = scm_telemetry_trends(&shared, &writer, id, days).await;
                        }
                        ClientMethod::TelemetryExport { format } => {
                            let _ = scm_telemetry_export(&shared, &writer, id, format).await;
                        }
                        ClientMethod::TelemetryEvents(p) => {
                            let _ = scm_telemetry_events(
                                &shared, &writer, id, p.count, p.cursor, p.since,
                            )
                            .await;
                        }
                        ClientMethod::TelemetrySetEnabled { enabled } => {
                            scm_telemetry_set_enabled(&shared, &writer, id, enabled).await;
                        }

                        // ── Permission Gate handlers ──
                        ClientMethod::PermissionStatus => {
                            scm_permission_status(&shared, &writer, id).await;
                        }
                        ClientMethod::PermissionGrant {
                            tool,
                            action,
                            target,
                            permanent,
                        } => {
                            scm_permission_grant(
                                &shared, &writer, id, tool, action, target, permanent,
                            )
                            .await;
                        }
                        ClientMethod::PermissionRevoke {
                            tool,
                            action: _action,
                            target,
                        } => {
                            scm_permission_revoke(&shared, &writer, id, tool, target).await;
                        }

                        // ── Permission Manager handlers (rule-based) ──
                        ClientMethod::PermissionsInfo => {
                            scm_permissions_info(&shared, &writer, id).await;
                        }
                        ClientMethod::PermissionsAddRule {
                            category,
                            tool_name,
                            rule_content,
                        } => {
                            scm_permissions_add_rule(
                                &shared,
                                &writer,
                                id,
                                category,
                                tool_name,
                                rule_content,
                            )
                            .await;
                        }
                        ClientMethod::PermissionsRemoveRule {
                            category,
                            tool_name,
                            rule_content,
                        } => {
                            scm_permissions_remove_rule(
                                &shared,
                                &writer,
                                id,
                                category,
                                tool_name,
                                rule_content,
                            )
                            .await;
                        }
                        ClientMethod::PermissionsSetMode { mode } => {
                            scm_permissions_set_mode(&shared, &writer, id, mode).await;
                        }

                        ClientMethod::PermissionsSetAutoAllow { channel, enabled } => {
                            scm_permissions_set_auto_allow(&shared, &writer, id, channel, enabled)
                                .await;
                        }

                        ClientMethod::PermissionsSetAskTimeout { seconds } => {
                            scm_permissions_set_ask_timeout(&shared, &writer, id, seconds).await;
                        }

                        ClientMethod::PermissionsSetPersistGrants { enabled } => {
                            scm_permissions_set_persist_grants(&shared, &writer, id, enabled).await;
                        }

                        // ── Workspace Trust handlers (Phase 2) ──
                        ClientMethod::TrustList => {
                            scm_trust_list(&shared, &writer, id).await;
                        }
                        ClientMethod::TrustAdd { path, scope, via } => {
                            scm_trust_add(&shared, &writer, id, path, scope, via).await;
                        }
                        ClientMethod::TrustRevoke { target } => {
                            scm_trust_revoke(&shared, &writer, id, target).await;
                        }

                        ClientMethod::EvolutionRateTrajectory {
                            rating,
                            session_id: s,
                        } => {
                            scm_rate_trajectory(&shared, &writer, id, rating, s, &session_id).await;
                        }
                        ClientMethod::EvolutionCandidates { limit } => {
                            scm_evolution_candidates(&shared, &writer, id, limit).await;
                        }
                        ClientMethod::EvolutionStats => {
                            scm_evolution_stats(&shared, &writer, id).await;
                        }
                        ClientMethod::EvolutionExport { path } => {
                            scm_evolution_export(&shared, &work_cwd, &writer, id, path).await;
                        }

                        // ── Session Info / Token / Cost handlers (P2-2) ──
                        ClientMethod::SessionTokens => {
                            scm_session_tokens(&session, &shared, &session_id, &writer, id).await;
                        }
                        ClientMethod::SessionCost => {
                            scm_session_cost(&session, &shared, &writer, id).await;
                        }
                        ClientMethod::SessionInfo => {
                            session_info::scm_session_info(
                                &session,
                                &shared,
                                &session_id,
                                &work_cwd,
                                &writer,
                                id,
                            )
                            .await;
                        }
                        ClientMethod::SessionsList => {
                            sessions::scm_sessions_list(&shared, &writer, id).await;
                        }
                        ClientMethod::Health => {
                            sessions::scm_health(&shared, &writer, id).await;
                        }
                        ClientMethod::ConfigModel => {
                            scm_config_model(&shared, &writer, id).await;
                        }
                        ClientMethod::ConfigShow => {
                            scm_config_show(&shared, &writer, id).await;
                        }
                        ClientMethod::ConfigReload => {
                            scm_config_reload(&shared, &writer, id).await;
                        }
                        ClientMethod::ConfigSet {
                            key,
                            value,
                            confirm,
                        } => {
                            scm_config_set(&shared, &writer, id, key, value, confirm).await;
                        }
                        ClientMethod::ToolHealth => {
                            scm_tool_health(&shared, &writer, id).await;
                        }

                        // ── Catalog handlers ──
                        ClientMethod::CatalogList {
                            category,
                            project,
                            limit,
                        } => {
                            scm_catalog_list(&shared, &writer, id, category, project, limit).await;
                        }
                        ClientMethod::CatalogGet { urn_or_path } => {
                            scm_catalog_get(&shared, &writer, id, urn_or_path).await;
                        }
                        ClientMethod::CatalogQuery {
                            query,
                            category,
                            project,
                            limit,
                        } => {
                            scm_catalog_query(
                                &shared, &writer, id, query, category, project, limit,
                            )
                            .await;
                        }
                        ClientMethod::CatalogFreshness { urn_or_path, cwd } => {
                            scm_catalog_freshness(
                                &shared,
                                &writer,
                                id,
                                urn_or_path,
                                cwd,
                                &work_cwd,
                            )
                            .await;
                        }
                        ClientMethod::CatalogWatch {
                            from_seq,
                            stream_prefix,
                            event_types,
                            filter,
                        } => {
                            scm_catalog_watch(
                                &shared,
                                &writer,
                                id,
                                from_seq,
                                stream_prefix,
                                event_types,
                                filter,
                            )
                            .await;
                        }
                        ClientMethod::CatalogCheckpoint { consumer, seq } => {
                            scm_catalog_checkpoint(&shared, &writer, id, consumer, seq).await;
                        }
                        ClientMethod::CatalogHistory {
                            urn_or_path,
                            at,
                            limit,
                        } => {
                            scm_catalog_history(&shared, &writer, id, urn_or_path, at, limit).await;
                        }
                        ClientMethod::CatalogWhy { urn_or_path, at } => {
                            scm_catalog_why(&shared, &writer, id, urn_or_path, at).await;
                        }
                        ClientMethod::CatalogFleetStatus {} => {
                            scm_catalog_fleet_status(&shared, &writer, id).await;
                        }
                        ClientMethod::CatalogSubscribe {
                            project,
                            urn_prefix,
                            category,
                        } => {
                            scm_catalog_subscribe(
                                &shared,
                                &writer,
                                id,
                                project,
                                urn_prefix,
                                category,
                                &mut catalog_sub_handle,
                            )
                            .await;
                        }
                        ClientMethod::CatalogUnsubscribe {} => {
                            scm_catalog_unsubscribe(&writer, id, &mut catalog_sub_handle).await;
                        }
                        ClientMethod::UnifiedSearch {
                            query,
                            scope,
                            mesh_scope,
                            cross_project,
                            limit,
                        } => {
                            scm_unified_search(
                                &shared,
                                &work_cwd,
                                &writer,
                                id,
                                query,
                                scope,
                                mesh_scope,
                                cross_project,
                                limit,
                            )
                            .await;
                        }
                        ClientMethod::MailboxList => {
                            mesh::scm_mailbox_list(&shared, &writer, id).await;
                        }
                        ClientMethod::MailboxDetail { message_id } => {
                            mesh::scm_mailbox_detail(&shared, &writer, id, message_id).await;
                        }
                        ClientMethod::MailboxThread { correlation_id } => {
                            mesh::scm_mailbox_thread(&shared, &writer, id, correlation_id).await;
                        }
                        ClientMethod::MailboxHealth => {
                            mesh::scm_mailbox_health(&shared, &writer, id).await;
                        }
                        m @ (ClientMethod::MeshStatus
                        | ClientMethod::MeshPeers { .. }
                        | ClientMethod::MeshPending
                        | ClientMethod::MeshScan { .. }
                        | ClientMethod::MeshPair { .. }
                        | ClientMethod::MeshApproveConsent { .. }
                        | ClientMethod::MeshRejectConsent { .. }
                        | ClientMethod::MeshBlock { .. }
                        | ClientMethod::MeshUnblock { .. }
                        | ClientMethod::MeshRemovePeer { .. }
                        | ClientMethod::MeshSetTier { .. }
                        | ClientMethod::MeshSetProjects { .. }) => {
                            mesh_scoping::dispatch_mesh_rpc(&shared, &writer, id, m).await;
                        }
                    }
                }
                Err(e) => {
                    let mut conn_guard = writer.lock().await;
                    let _ = conn_guard
                        .send_error(Some(id), JSONRPC_METHOD_NOT_FOUND, format!("{}", e))
                        .await;
                }
            }
        }
    }

    // Cancel the broadcast receiver tasks
    broadcast_handle.abort();
    cron_broadcast_handle.abort();
    wake_broadcast_handle.abort();
    if let Some(h) = catalog_sub_handle {
        h.abort();
    }
    (session, client_id, session_id, work_cwd)
}

#[cfg(test)]
mod config_path_wiring_tests {
    /// Compile-time guard: every config-mutating shared-client handler must
    /// derive its path from the daemon's `SharedState`, never from a fresh
    /// env/default lookup that would ignore `--config` (#942 follow-up).
    #[test]
    fn mutation_handlers_use_shared_config_path() {
        for (name, full_src) in [
            ("system.rs", include_str!("system.rs")),
            ("trust.rs", include_str!("trust.rs")),
            ("telemetry.rs", include_str!("telemetry.rs")),
        ] {
            // Tests may deliberately exercise config_path(); only production
            // code must never re-resolve it at mutation time.
            let src = full_src.split("#[cfg(test)]").next().unwrap_or(full_src);
            assert!(
                !src.contains("config::config_path()"),
                "{name} must not re-resolve the env/default config path at mutation time"
            );
            assert!(
                src.contains("shared.config_path"),
                "{name} must take the mutation path from SharedState"
            );
        }
    }
}

#[cfg(test)]
mod export_path_tests;
