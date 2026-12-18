// Session info, config, tool-health and catalog RPC handlers (split from shared_client/mod.rs dispatch loop).
use super::*;

pub(crate) async fn dispatch_catalog(
    shared: &SharedState,
    writer: WriterRef<'_>,
    id: RequestId,
    method: ClientMethod,
    session: &mut Arc<SharedSession>,
    session_id: &mut String,
    work_cwd: &mut PathBuf,
    catalog_sub_handle: &mut Option<tokio::task::JoinHandle<()>>,
) -> Option<ScmFlow> {
    match method {
        // ── Session Info / Token / Cost handlers (P2-2) ──
        ClientMethod::SessionTokens => {
            scm_session_tokens(session, shared, session_id, writer, id).await;
        }
        ClientMethod::SessionCost => {
            scm_session_cost(session, shared, writer, id).await;
        }
        ClientMethod::SessionInfo => {
            session_info::scm_session_info(session, shared, session_id, work_cwd, writer, id).await;
        }
        ClientMethod::SessionsList => {
            sessions::scm_sessions_list(shared, writer, id).await;
        }
        ClientMethod::Health => {
            sessions::scm_health(shared, writer, id).await;
        }
        ClientMethod::ConfigModel => {
            scm_config_model(shared, writer, id).await;
        }
        ClientMethod::ConfigShow => {
            scm_config_show(shared, writer, id).await;
        }
        ClientMethod::ConfigReload => {
            scm_config_reload(shared, writer, id).await;
        }
        ClientMethod::ConfigSet {
            key,
            value,
            confirm,
        } => {
            scm_config_set(shared, writer, id, key, value, confirm).await;
        }
        ClientMethod::ToolHealth => {
            scm_tool_health(shared, writer, id).await;
        }

        // ── Catalog handlers ──
        ClientMethod::CatalogList {
            category,
            project,
            limit,
        } => {
            scm_catalog_list(shared, writer, id, category, project, limit).await;
        }
        ClientMethod::CatalogGet { urn_or_path } => {
            scm_catalog_get(shared, writer, id, urn_or_path).await;
        }
        ClientMethod::CatalogQuery {
            query,
            category,
            project,
            limit,
        } => {
            scm_catalog_query(shared, writer, id, query, category, project, limit).await;
        }
        ClientMethod::CatalogFreshness { urn_or_path, cwd } => {
            scm_catalog_freshness(shared, writer, id, urn_or_path, cwd, work_cwd).await;
        }
        ClientMethod::CatalogWatch {
            from_seq,
            stream_prefix,
            event_types,
            filter,
        } => {
            scm_catalog_watch(
                shared,
                writer,
                id,
                from_seq,
                stream_prefix,
                event_types,
                filter,
            )
            .await;
        }
        ClientMethod::CatalogCheckpoint { consumer, seq } => {
            scm_catalog_checkpoint(shared, writer, id, consumer, seq).await;
        }
        ClientMethod::CatalogHistory {
            urn_or_path,
            at,
            limit,
        } => {
            scm_catalog_history(shared, writer, id, urn_or_path, at, limit).await;
        }
        ClientMethod::CatalogWhy { urn_or_path, at } => {
            scm_catalog_why(shared, writer, id, urn_or_path, at).await;
        }
        ClientMethod::CatalogFleetStatus {} => {
            scm_catalog_fleet_status(shared, writer, id).await;
        }
        ClientMethod::CatalogSubscribe {
            project,
            urn_prefix,
            category,
        } => {
            scm_catalog_subscribe(
                shared,
                writer,
                id,
                project,
                urn_prefix,
                category,
                catalog_sub_handle,
            )
            .await;
        }
        ClientMethod::CatalogUnsubscribe {} => {
            scm_catalog_unsubscribe(writer, id, catalog_sub_handle).await;
        }
        _ => {}
    }
    None
}
