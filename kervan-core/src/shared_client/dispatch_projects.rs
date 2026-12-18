// Project registry, session history and export RPC handlers (split from shared_client/mod.rs dispatch loop).
use super::*;

pub(crate) async fn dispatch_projects(
    shared: &SharedState,
    writer: WriterRef<'_>,
    id: RequestId,
    method: ClientMethod,
    session: &mut Arc<SharedSession>,
    session_id: &mut String,
    work_cwd: &mut PathBuf,
    client_id: &mut u64,
    broadcast_handle: &mut tokio::task::JoinHandle<()>,
) -> Option<ScmFlow> {
    match method {
        ClientMethod::ProjectsList => {
            scm_projects_list(shared, writer, id).await;
        }
        ClientMethod::ProjectsSwitch { id_prefix } => {
            scm_projects_switch(
                shared,
                writer,
                session,
                client_id,
                broadcast_handle,
                session_id,
                work_cwd,
                id,
                id_prefix,
            )
            .await;
        }
        ClientMethod::ProjectsNew { cwd, description } => {
            scm_projects_new(
                shared,
                writer,
                session,
                client_id,
                broadcast_handle,
                session_id,
                work_cwd,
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
            scm_projects_update_desc(shared, writer, id, id_prefix, description).await;
        }
        ClientMethod::ProjectsRemove { id_prefix } => {
            scm_projects_remove(shared, writer, id, id_prefix).await;
        }
        ClientMethod::ProjectsStatus { id_prefix } => {
            scm_projects_status(shared, writer, id, id_prefix).await;
        }
        ClientMethod::TalkTail { count } => {
            scm_talk_tail(session, writer, id, count).await;
        }
        ClientMethod::SearchHistory { query, max_results } => {
            scm_search_history(session, writer, id, query, max_results).await;
        }
        ClientMethod::DocUpload { file_path } => {
            scm_doc_upload(writer, id, file_path).await;
        }
        ClientMethod::Export { output_path } => {
            scm_export(session, work_cwd, writer, id, output_path).await;
        }

        _ => {}
    }
    None
}
