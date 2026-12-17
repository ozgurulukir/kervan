use kervan_core::ipc::protocol::{JSONRPC_INTERNAL_ERROR, JSONRPC_INVALID_PARAMS};
use std::path::Path;
use std::str::FromStr;

use kervan_core::engine::catalog::entry::IndexCategory;
use kervan_core::engine::catalog::store::CatalogQuery;
use kervan_core::engine::catalog::CatalogError;
use kervan_core::ipc::protocol::RequestId;

use super::WriterRef;
use crate::SharedState;

pub(super) async fn scm_catalog_list(
    shared: &SharedState,
    writer: WriterRef<'_>,
    id: RequestId,
    category: Option<String>,
    project: Option<String>,
    limit: usize,
) {
    let catalog = match &shared.headless_kit.catalog {
        Some(cat) => cat,
        None => {
            let mut conn_guard = writer.lock().await;
            super::log_send(
                conn_guard
                    .send_response(id, serde_json::json!({ "entries": [], "count": 0 }))
                    .await,
            );
            return;
        }
    };

    let cat_filter = category.and_then(|c| IndexCategory::from_str(&c).ok());
    let query = CatalogQuery {
        category: cat_filter,
        project,
        keyword: None,
        limit: if limit == 0 { Some(50) } else { Some(limit) },
        ..Default::default()
    };

    let entries = catalog.query(&query).await;
    let count = entries.len();

    let mut conn_guard = writer.lock().await;
    super::log_send(
        conn_guard
            .send_response(
                id,
                serde_json::json!({
                    "entries": entries,
                    "count": count,
                }),
            )
            .await,
    );
}

pub(super) async fn scm_catalog_get(
    shared: &SharedState,
    writer: WriterRef<'_>,
    id: RequestId,
    urn_or_path: String,
) {
    let catalog = match &shared.headless_kit.catalog {
        Some(cat) => cat,
        None => {
            let mut conn_guard = writer.lock().await;
            super::log_send(
                conn_guard
                    .send_error(
                        Some(id),
                        JSONRPC_INTERNAL_ERROR,
                        "Catalog is not available".to_string(),
                    )
                    .await,
            );
            return;
        }
    };

    let entry = if urn_or_path.starts_with("urn:kervan:") {
        catalog.get(&urn_or_path).await
    } else {
        let p = Path::new(&urn_or_path);
        let clean_p = p.strip_prefix("./").unwrap_or(p);
        match catalog.find_by_path(clean_p).await {
            Some(e) => Some(e),
            None => catalog.find_by_path(p).await,
        }
    };

    let mut conn_guard = writer.lock().await;
    match entry {
        Some(e) => {
            super::log_send(
                conn_guard
                    .send_response(id, serde_json::to_value(e).unwrap_or_default())
                    .await,
            );
        }
        None => {
            super::log_send(
                conn_guard
                    .send_error(
                        Some(id),
                        JSONRPC_INVALID_PARAMS,
                        format!("Entry not found in catalog: {}", urn_or_path),
                    )
                    .await,
            );
        }
    }
}

pub(super) async fn scm_catalog_query(
    shared: &SharedState,
    writer: WriterRef<'_>,
    id: RequestId,
    query_str: Option<String>,
    category: Option<String>,
    project: Option<String>,
    limit: usize,
) {
    let catalog = match &shared.headless_kit.catalog {
        Some(cat) => cat,
        None => {
            let mut conn_guard = writer.lock().await;
            super::log_send(
                conn_guard
                    .send_response(id, serde_json::json!({ "results": [], "count": 0 }))
                    .await,
            );
            return;
        }
    };

    let cat_filter = category.and_then(|c| IndexCategory::from_str(&c).ok());
    let query = CatalogQuery {
        category: cat_filter,
        project,
        keyword: query_str,
        limit: if limit == 0 { Some(50) } else { Some(limit) },
        ..Default::default()
    };

    let entries = catalog.query(&query).await;
    let count = entries.len();

    let mut conn_guard = writer.lock().await;
    super::log_send(
        conn_guard
            .send_response(
                id,
                serde_json::json!({
                    "results": entries,
                    "count": count,
                }),
            )
            .await,
    );
}

pub(super) async fn scm_catalog_freshness(
    shared: &SharedState,
    writer: WriterRef<'_>,
    id: RequestId,
    urn_or_path: String,
    cwd_opt: Option<String>,
    fallback_cwd: &Path,
) {
    let catalog = match &shared.headless_kit.catalog {
        Some(cat) => cat,
        None => {
            let mut conn_guard = writer.lock().await;
            super::log_send(
                conn_guard
                    .send_error(
                        Some(id),
                        JSONRPC_INTERNAL_ERROR,
                        "Catalog is not available".to_string(),
                    )
                    .await,
            );
            return;
        }
    };

    let target_cwd = cwd_opt.as_ref().map(Path::new).unwrap_or(fallback_cwd);

    let status = if urn_or_path.starts_with("urn:kervan:") {
        catalog
            .check_freshness(&urn_or_path, target_cwd, None)
            .await
    } else {
        let p = Path::new(&urn_or_path);
        let clean_p = p.strip_prefix("./").unwrap_or(p);
        match catalog
            .find_freshness_by_path(clean_p, target_cwd, None)
            .await
        {
            Some(s) => Some(s),
            None => catalog.find_freshness_by_path(p, target_cwd, None).await,
        }
    };

    let mut conn_guard = writer.lock().await;
    match status {
        Some(st) => {
            super::log_send(
                conn_guard
                    .send_response(id, serde_json::to_value(st).unwrap_or_default())
                    .await,
            );
        }
        None => {
            super::log_send(
                conn_guard
                    .send_error(
                        Some(id),
                        JSONRPC_INVALID_PARAMS,
                        format!("Entry not found in catalog: {}", urn_or_path),
                    )
                    .await,
            );
        }
    }
}

pub(super) async fn scm_catalog_watch(
    shared: &SharedState,
    writer: WriterRef<'_>,
    id: RequestId,
    from_seq: Option<i64>,
    stream_prefix: Option<String>,
    event_types: Option<Vec<String>>,
    filter: Option<kervan_core::ipc::router::CatalogWatchFilterParams>,
) {
    let catalog = match &shared.headless_kit.catalog {
        Some(cat) => cat,
        None => {
            let mut conn_guard = writer.lock().await;
            super::log_send(
                conn_guard
                    .send_error(
                        Some(id),
                        JSONRPC_INTERNAL_ERROR,
                        "Catalog is not available".to_string(),
                    )
                    .await,
            );
            return;
        }
    };

    let (pfx, types) = match filter {
        Some(f) => (
            f.stream_prefix.or(stream_prefix),
            f.event_types.or(event_types),
        ),
        None => (stream_prefix, event_types),
    };
    let watch_filter = kervan_core::engine::catalog::events::WatchFilter {
        stream_prefix: pfx,
        event_types: types,
    };

    match catalog.watch(from_seq, watch_filter) {
        Ok(mut watcher) => {
            let task_writer = writer.clone();
            tokio::spawn(async move {
                loop {
                    match watcher.next().await {
                        Ok(Some(record)) => {
                            let mut conn_guard = task_writer.lock().await;
                            if kervan_core::ipc::events::send_catalog_event(
                                &mut conn_guard,
                                &record,
                            )
                            .await
                            .is_err()
                            {
                                break;
                            }
                        }
                        Ok(None) => break,
                        Err(e) => {
                            kervan_core::log_lifecycle!(warn, "[catalog] watcher error: {e}");
                            break;
                        }
                    }
                }
            });

            let mut conn_guard = writer.lock().await;
            super::log_send(
                conn_guard
                    .send_response(
                        id,
                        serde_json::json!({
                            "status": "watching",
                            "from_seq": from_seq
                        }),
                    )
                    .await,
            );
        }
        Err(e) => {
            let mut conn_guard = writer.lock().await;
            super::log_send(
                conn_guard
                    .send_error(Some(id), JSONRPC_INVALID_PARAMS, e.to_string())
                    .await,
            );
        }
    }
}

pub(super) async fn scm_catalog_checkpoint(
    shared: &SharedState,
    writer: WriterRef<'_>,
    id: RequestId,
    consumer: String,
    seq: Option<i64>,
) {
    let catalog = match &shared.headless_kit.catalog {
        Some(cat) => cat,
        None => {
            let mut conn_guard = writer.lock().await;
            super::log_send(
                conn_guard
                    .send_error(
                        Some(id),
                        JSONRPC_INTERNAL_ERROR,
                        "Catalog is not available".to_string(),
                    )
                    .await,
            );
            return;
        }
    };

    match seq {
        Some(s) => match catalog.set_checkpoint(&consumer, s) {
            Ok(()) => {
                let mut conn_guard = writer.lock().await;
                super::log_send(
                    conn_guard
                        .send_response(
                            id,
                            serde_json::json!({
                                "consumer": consumer,
                                "seq": s,
                                "updated": true
                            }),
                        )
                        .await,
                );
            }
            Err(e) => {
                let mut conn_guard = writer.lock().await;
                super::log_send(
                    conn_guard
                        .send_error(
                            Some(id),
                            JSONRPC_INTERNAL_ERROR,
                            format!("Failed to set checkpoint: {e}"),
                        )
                        .await,
                );
            }
        },
        None => match catalog.get_checkpoint(&consumer) {
            Ok(cp_seq) => {
                let mut conn_guard = writer.lock().await;
                super::log_send(
                    conn_guard
                        .send_response(
                            id,
                            serde_json::json!({
                                "consumer": consumer,
                                "seq": cp_seq
                            }),
                        )
                        .await,
                );
            }
            Err(e) => {
                let mut conn_guard = writer.lock().await;
                super::log_send(
                    conn_guard
                        .send_error(
                            Some(id),
                            JSONRPC_INTERNAL_ERROR,
                            format!("Failed to get checkpoint: {e}"),
                        )
                        .await,
                );
            }
        },
    }
}

pub(super) async fn scm_catalog_history(
    shared: &SharedState,
    writer: WriterRef<'_>,
    id: RequestId,
    urn_or_path: String,
    at_opt: Option<String>,
    limit: usize,
) {
    let catalog = match &shared.headless_kit.catalog {
        Some(cat) => cat,
        None => {
            let mut conn_guard = writer.lock().await;
            super::log_send(
                conn_guard
                    .send_error(
                        Some(id),
                        JSONRPC_INTERNAL_ERROR,
                        "Catalog is not available".to_string(),
                    )
                    .await,
            );
            return;
        }
    };

    let target_urn = if urn_or_path.starts_with("urn:kervan:") {
        urn_or_path.clone()
    } else {
        let p = Path::new(&urn_or_path);
        let clean_p = p.strip_prefix("./").unwrap_or(p);
        match catalog.find_by_path(clean_p).await {
            Some(e) => e.urn,
            None => match catalog.find_by_path(p).await {
                Some(e) => e.urn,
                None => {
                    let mut conn_guard = writer.lock().await;
                    super::log_send(
                        conn_guard
                            .send_error(
                                Some(id),
                                JSONRPC_INVALID_PARAMS,
                                format!("Entry not found in catalog: {}", urn_or_path),
                            )
                            .await,
                    );
                    return;
                }
            },
        }
    };

    let max_seq = match at_opt.as_deref() {
        Some(spec) => {
            let replay = match catalog.state_at(spec) {
                Ok(r) => r,
                Err(e) => {
                    let mut conn_guard = writer.lock().await;
                    super::log_send(
                        conn_guard
                            .send_error(Some(id), JSONRPC_INVALID_PARAMS, e.to_string())
                            .await,
                    );
                    return;
                }
            };
            Some(replay.info.effective_seq)
        }
        None => None,
    };

    match catalog.history(&target_urn, max_seq).await {
        Ok(mut records) => {
            if limit > 0 && records.len() > limit {
                records.truncate(limit);
            }
            let count = records.len();
            let mut conn_guard = writer.lock().await;
            super::log_send(
                conn_guard
                    .send_response(
                        id,
                        serde_json::json!({
                            "urn": target_urn,
                            "count": count,
                            "events": records,
                        }),
                    )
                    .await,
            );
        }
        Err(e) => {
            let mut conn_guard = writer.lock().await;
            super::log_send(
                conn_guard
                    .send_error(Some(id), JSONRPC_INVALID_PARAMS, e.to_string())
                    .await,
            );
        }
    }
}

pub(super) async fn scm_catalog_why(
    shared: &SharedState,
    writer: WriterRef<'_>,
    id: RequestId,
    urn_or_path: String,
    at_opt: Option<String>,
) {
    let catalog = match &shared.headless_kit.catalog {
        Some(cat) => cat,
        None => {
            let mut conn_guard = writer.lock().await;
            super::log_send(
                conn_guard
                    .send_error(
                        Some(id),
                        JSONRPC_INTERNAL_ERROR,
                        "Catalog is not available".to_string(),
                    )
                    .await,
            );
            return;
        }
    };

    let target_urn = if urn_or_path.starts_with("urn:kervan:") {
        urn_or_path.clone()
    } else {
        let p = Path::new(&urn_or_path);
        let clean_p = p.strip_prefix("./").unwrap_or(p);
        match catalog.find_by_path(clean_p).await {
            Some(e) => e.urn,
            None => match catalog.find_by_path(p).await {
                Some(e) => e.urn,
                None => {
                    let mut conn_guard = writer.lock().await;
                    super::log_send(
                        conn_guard
                            .send_error(
                                Some(id),
                                JSONRPC_INVALID_PARAMS,
                                format!("Entry not found in catalog: {}", urn_or_path),
                            )
                            .await,
                    );
                    return;
                }
            },
        }
    };

    match catalog.why(&target_urn, at_opt.as_deref()).await {
        Ok(explanation) => {
            let mut conn_guard = writer.lock().await;
            super::log_send(
                conn_guard
                    .send_response(id, serde_json::to_value(explanation).unwrap_or_default())
                    .await,
            );
        }
        Err(e) => {
            let code = match &e {
                CatalogError::NotFound(_)
                | CatalogError::InvalidUrn(_)
                | CatalogError::InvalidPath(_)
                | CatalogError::UnknownCategory(_) => JSONRPC_INVALID_PARAMS,
                CatalogError::Storage(msg) if msg.starts_with("Cannot parse timestamp") => {
                    JSONRPC_INVALID_PARAMS
                }
                _ => JSONRPC_INVALID_PARAMS,
            };
            let mut conn_guard = writer.lock().await;
            super::log_send(conn_guard.send_error(Some(id), code, e.to_string()).await);
        }
    }
}

pub(super) async fn scm_catalog_fleet_status(
    shared: &SharedState,
    writer: WriterRef<'_>,
    id: RequestId,
) {
    let federation = crate::engine::catalog::FederatedCatalog::new(shared.project_registry.clone());
    let federation = if let Some(ref cat) = shared.headless_kit.catalog {
        let current_dir = std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));
        let slug = current_dir
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("current")
            .to_string();
        federation.with_local_store(slug, (**cat).clone())
    } else {
        federation
    };

    match federation.fleet_status().await {
        Ok(report) => {
            let mut conn_guard = writer.lock().await;
            super::log_send(
                conn_guard
                    .send_response(id, serde_json::to_value(report).unwrap_or_default())
                    .await,
            );
        }
        Err(e) => {
            let mut conn_guard = writer.lock().await;
            super::log_send(
                conn_guard
                    .send_error(Some(id), JSONRPC_INTERNAL_ERROR, e.to_string())
                    .await,
            );
        }
    }
}

pub(super) async fn scm_catalog_subscribe(
    shared: &SharedState,
    writer: WriterRef<'_>,
    id: RequestId,
    project: Option<String>,
    urn_prefix: Option<String>,
    category: Option<String>,
    subscription_handle: &mut Option<tokio::task::JoinHandle<()>>,
) {
    if let Some(old) = subscription_handle.take() {
        old.abort();
    }

    let cat_filter =
        category.and_then(|c| kervan_core::engine::catalog::IndexCategory::from_str(&c).ok());
    let filter = kervan_core::engine::catalog::event_bus::FleetEventFilter {
        project,
        urn_prefix,
        category: cat_filter,
    };

    let mut rx = shared.fleet_event_bus.subscribe();
    let task_writer = writer.clone();
    let handle = tokio::spawn(async move {
        loop {
            match rx.recv().await {
                Ok(envelope) => {
                    if filter.matches(&envelope) {
                        let mut conn_guard = task_writer.lock().await;
                        if kervan_core::ipc::events::send_fleet_event(&mut conn_guard, &envelope)
                            .await
                            .is_err()
                        {
                            break;
                        }
                    }
                }
                Err(tokio::sync::broadcast::error::RecvError::Lagged(n)) => {
                    kervan_core::log_lifecycle!(
                        warn,
                        "[catalog-subscribe] receiver lagged by {} events",
                        n
                    );
                    continue;
                }
                Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
            }
        }
    });

    *subscription_handle = Some(handle);

    let mut conn_guard = writer.lock().await;
    super::log_send(
        conn_guard
            .send_response(
                id,
                serde_json::json!({
                    "subscribed": true,
                    "message": "Subscribed to fleet catalog events"
                }),
            )
            .await,
    );
}

pub(super) async fn scm_catalog_unsubscribe(
    writer: WriterRef<'_>,
    id: RequestId,
    subscription_handle: &mut Option<tokio::task::JoinHandle<()>>,
) {
    let was_subscribed = if let Some(handle) = subscription_handle.take() {
        handle.abort();
        true
    } else {
        false
    };

    let mut conn_guard = writer.lock().await;
    super::log_send(
        conn_guard
            .send_response(
                id,
                serde_json::json!({
                    "unsubscribed": true,
                    "was_subscribed": was_subscribed
                }),
            )
            .await,
    );
}

pub(super) async fn scm_unified_search(
    shared: &SharedState,
    cwd: &std::path::Path,
    writer: WriterRef<'_>,
    id: RequestId,
    query: String,
    scope: String,
    mesh_scope: Option<String>,
    cross_project: bool,
    limit: usize,
) {
    use kervan_core::tools::trait_def::{ProgressSender, Tool, ToolContext};

    // Same scatter instance the registry's UnifiedSearchTool holds, so /find
    // --mesh scatters to live peers exactly like the tool does (and fails
    // loud when mesh is off or no peers are connected).
    let mut tool = kervan_core::tools::builtins::UnifiedSearchTool::new(
        shared.memory_stores.store_for(cwd),
        shared.headless_kit.catalog.clone(),
        shared.headless_kit.project_registry.clone(),
    );
    if let Some(ref scatter) = shared.headless_kit.mesh_search_scatter {
        tool = tool.with_mesh_scatter(std::sync::Arc::clone(scatter));
    }

    let (_abort_tx, abort_rx) = tokio::sync::watch::channel(false);
    let ctx = ToolContext {
        cwd: std::env::current_dir().unwrap_or_default(),
        model: "daemon".to_string(),
        abort_signal: std::sync::Arc::new(abort_rx),
        file_cache: None,
        tool_result_store: None,
        context_window: 200_000,
        auto_compact_threshold_ratio: 0.7,
        locality: Default::default(),
        caller_node_urn: None,
    };

    struct NoopProg;
    #[async_trait::async_trait]
    impl ProgressSender for NoopProg {
        async fn send_progress(&self, _id: &str, _data: serde_json::Value) {}
    }

    let mut input_map = serde_json::Map::new();
    input_map.insert("query".to_string(), serde_json::Value::String(query));
    input_map.insert("scope".to_string(), serde_json::Value::String(scope));
    if let Some(ms) = mesh_scope {
        input_map.insert("mesh_scope".to_string(), serde_json::Value::String(ms));
    }
    input_map.insert(
        "cross_project".to_string(),
        serde_json::Value::Bool(cross_project),
    );
    input_map.insert(
        "limit".to_string(),
        serde_json::Value::Number(serde_json::Number::from(limit)),
    );
    let input = serde_json::Value::Object(input_map);

    let res = tool.call(input, &ctx, &NoopProg).await;
    let mut conn_guard = writer.lock().await;
    match res {
        Ok(tool_res) => {
            super::log_send(conn_guard.send_response(id, tool_res.data).await);
        }
        Err(e) => {
            super::log_send(
                conn_guard
                    .send_error(Some(id), JSONRPC_INTERNAL_ERROR, e.to_string())
                    .await,
            );
        }
    }
}
