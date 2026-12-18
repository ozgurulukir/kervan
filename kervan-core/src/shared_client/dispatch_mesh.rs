// Unified search, mailbox and mesh RPC handlers (split from shared_client/mod.rs dispatch loop).
use super::*;

pub(crate) async fn dispatch_mesh(
    shared: &SharedState,
    writer: WriterRef<'_>,
    id: RequestId,
    method: ClientMethod,
    work_cwd: &mut PathBuf,
) -> Option<ScmFlow> {
    match method {
        ClientMethod::UnifiedSearch {
            query,
            scope,
            mesh_scope,
            cross_project,
            limit,
        } => {
            scm_unified_search(
                shared,
                work_cwd,
                writer,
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
            mesh::scm_mailbox_list(shared, writer, id).await;
        }
        ClientMethod::MailboxDetail { message_id } => {
            mesh::scm_mailbox_detail(shared, writer, id, message_id).await;
        }
        ClientMethod::MailboxThread { correlation_id } => {
            mesh::scm_mailbox_thread(shared, writer, id, correlation_id).await;
        }
        ClientMethod::MailboxHealth => {
            mesh::scm_mailbox_health(shared, writer, id).await;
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
            mesh_scoping::dispatch_mesh_rpc(shared, writer, id, m).await;
        }
        _ => {}
    }
    None
}
