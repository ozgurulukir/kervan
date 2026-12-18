// Session control, tools, git status/diff and write guards (split from shared_client/mod.rs dispatch loop).
use super::*;

pub(crate) async fn dispatch_core(
    shared: &SharedState,
    writer: WriterRef<'_>,
    id: RequestId,
    method: ClientMethod,
    session: &mut Arc<SharedSession>,
    session_id: &mut String,
    work_cwd: &mut PathBuf,
    client_id: &mut u64,
) -> Option<ScmFlow> {
    match method {
        // ── Task 5.1: submitMessage in shared mode ──
        ClientMethod::SubmitMessage {
            prompt,
            attachments,
            ..
        } => {
            match scm_submit_message(
                session,
                writer,
                shared,
                *client_id,
                session_id,
                id,
                prompt,
                attachments,
            )
            .await
            {
                ScmFlow::Break => return Some(ScmFlow::Break),
                ScmFlow::Continue => return Some(ScmFlow::Continue),
            }
        }

        // ── Task 5.3: abort — any client can call ──
        // Known window: an abort landing while a submit's
        // setup is running (which resets the abort watch) can
        // be wiped; the window is sub-millisecond outside
        // auto-compact and predates the concurrent loop.
        ClientMethod::Abort => {
            scm_abort(session, writer, id).await;
        }

        // ── Task 6.2: shutdown in shared mode ──
        ClientMethod::Shutdown => match scm_shutdown(shared, writer, id).await {
            ScmFlow::Break => return Some(ScmFlow::Break),
            ScmFlow::Continue => return Some(ScmFlow::Continue),
        },

        ClientMethod::UpdateSettings { settings } => {
            scm_update_settings(session, writer, id, settings).await;
        }

        ClientMethod::PermissionResponse {
            tool_use_id,
            decision,
            rule,
        } => {
            scm_permission_response(shared, writer, id, session_id, tool_use_id, decision, rule)
                .await;
        }

        ClientMethod::Initialize { .. } => {
            scm_initialize(writer, id).await;
        }

        // ── Task 5.3: Read-only operations — always allowed ──
        ClientMethod::ListTools => {
            scm_list_tools(shared, writer, id).await;
        }
        ClientMethod::ListMcpServers => {
            scm_list_mcp_servers(shared, work_cwd, writer, id).await;
        }
        ClientMethod::McpRefresh { server } => {
            scm_mcp_refresh(shared, server, writer, id).await;
        }
        ClientMethod::ListSkills => {
            scm_list_skills(shared, work_cwd, writer, id).await;
        }
        ClientMethod::ListPlugins => {
            scm_list_plugins(work_cwd, writer, id).await;
        }
        ClientMethod::GitStatus => {
            scm_git_status(work_cwd, writer, id).await;
        }
        ClientMethod::GitDiff => {
            scm_git_diff(work_cwd, writer, id).await;
        }

        // ── Task 5.3: Write operations — blocked if ActiveSubmitter exists ──
        ClientMethod::Compact => match scm_compact(session, writer, id).await {
            ScmFlow::Break => return Some(ScmFlow::Break),
            ScmFlow::Continue => return Some(ScmFlow::Continue),
        },
        ClientMethod::ClearSession => {
            scm_clear_session(shared, session, session_id, writer, id).await;
        }
        ClientMethod::SwitchModel {
            model,
            session_id: sid,
        } => {
            scm_switch_model((session, session_id), shared, writer, id, model, sid).await;
        }
        ClientMethod::GitCommit { message } => {
            // Commit is a WRITE operation (#456): blocked while an active submitter owns the session.
            if session.has_active_submitter().await {
                let mut conn_guard = writer.lock().await;
                log_send(conn_guard
            .send_error(
                Some(id.clone()),
                JSONRPC_APP_ERROR,
                "gitCommit refused: a turn is active on this session; commits are write operations and cannot run concurrently with a submit.".to_string(),
            )
            .await);
                return Some(ScmFlow::Continue);
            }
            scm_git_commit(work_cwd, writer, id, message).await;
        }
        _ => {}
    }
    None
}
