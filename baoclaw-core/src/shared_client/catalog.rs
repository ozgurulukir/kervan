use std::path::Path;
use std::str::FromStr;

use baoclaw_core::engine::catalog::entry::IndexCategory;
use baoclaw_core::engine::catalog::store::CatalogQuery;
use baoclaw_core::ipc::protocol::RequestId;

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
            let _ = conn_guard
                .send_response(id, serde_json::json!({ "entries": [], "count": 0 }))
                .await;
            return;
        }
    };

    let cat_filter = category.and_then(|c| IndexCategory::from_str(&c).ok());
    let query = CatalogQuery {
        category: cat_filter,
        project,
        team_id: None,
        agent_id: None,
        keyword: None,
        limit: if limit == 0 { Some(50) } else { Some(limit) },
    };

    let entries = catalog.query(&query).await;
    let count = entries.len();

    let mut conn_guard = writer.lock().await;
    let _ = conn_guard
        .send_response(
            id,
            serde_json::json!({
                "entries": entries,
                "count": count,
            }),
        )
        .await;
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
            let _ = conn_guard
                .send_error(Some(id), -32603, "Catalog is not available".to_string())
                .await;
            return;
        }
    };

    let entry = if urn_or_path.starts_with("urn:baoclaw:") {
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
            let _ = conn_guard
                .send_response(id, serde_json::to_value(e).unwrap_or_default())
                .await;
        }
        None => {
            let _ = conn_guard
                .send_error(
                    Some(id),
                    -32602,
                    format!("Entry not found in catalog: {}", urn_or_path),
                )
                .await;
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
            let _ = conn_guard
                .send_response(id, serde_json::json!({ "results": [], "count": 0 }))
                .await;
            return;
        }
    };

    let cat_filter = category.and_then(|c| IndexCategory::from_str(&c).ok());
    let query = CatalogQuery {
        category: cat_filter,
        project,
        team_id: None,
        agent_id: None,
        keyword: query_str,
        limit: if limit == 0 { Some(50) } else { Some(limit) },
    };

    let entries = catalog.query(&query).await;
    let count = entries.len();

    let mut conn_guard = writer.lock().await;
    let _ = conn_guard
        .send_response(
            id,
            serde_json::json!({
                "results": entries,
                "count": count,
            }),
        )
        .await;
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
            let _ = conn_guard
                .send_error(Some(id), -32603, "Catalog is not available".to_string())
                .await;
            return;
        }
    };

    let target_cwd = cwd_opt.as_ref().map(Path::new).unwrap_or(fallback_cwd);

    let status = if urn_or_path.starts_with("urn:baoclaw:") {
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
            let _ = conn_guard
                .send_response(id, serde_json::to_value(st).unwrap_or_default())
                .await;
        }
        None => {
            let _ = conn_guard
                .send_error(
                    Some(id),
                    -32602,
                    format!("Entry not found in catalog: {}", urn_or_path),
                )
                .await;
        }
    }
}
