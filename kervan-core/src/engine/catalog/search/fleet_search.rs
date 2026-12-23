//! Fleet-wide catalog search coordination across registered workspaces.
//!
//! Indexes deliverables across all projects registered in `ProjectRegistry`
//! and evaluates their local freshness status.

use futures::stream::{self, StreamExt};
use std::path::PathBuf;

use super::CatalogSearchEngine;
use crate::engine::catalog::federation::fleet_query::FLEET_IO_CONCURRENCY;
use crate::engine::catalog::federation::slug_for_cwd;
use crate::engine::catalog::federation::FederatedCatalog;

/// Index all deliverables across all registered fleet workspaces into `CatalogSearchEngine`.
///
/// Returns the total number of deliverables indexed.
pub async fn index_all_fleet_projects(
    fed: &FederatedCatalog,
    engine: &CatalogSearchEngine,
) -> usize {
    let projects = fed.registry().list().await;

    let per_project = stream::iter(projects)
        .map(|proj| async move {
            let cwd_path = PathBuf::from(&proj.cwd);
            let slug = slug_for_cwd(&proj.cwd, &proj.id);

            let store_res = if let (Some(local_slug), Some(local_store)) =
                (fed.local_slug(), fed.local_store())
            {
                if local_slug.eq_ignore_ascii_case(&slug)
                    || local_slug.eq_ignore_ascii_case(&proj.id)
                {
                    Ok(local_store.clone())
                } else {
                    fed.get_store_for_project(&proj.id).await
                }
            } else {
                fed.get_store_for_project(&proj.id).await
            };

            let Ok(store) = store_res else {
                return Vec::new();
            };
            // #511 / #208 W7: A LocalOnly workspace must never be indexed for fleet search
            if store.fleet_visibility() == crate::engine::catalog::store::FleetVisibility::LocalOnly
                || crate::config::workspace_fleet_visibility_override(&cwd_path)
                    == Some(crate::engine::catalog::store::FleetVisibility::LocalOnly)
            {
                return Vec::new();
            }
            store
                .list_all()
                .await
                .into_iter()
                .map(|entry| (slug.clone(), cwd_path.clone(), store.clone(), entry))
                .collect::<Vec<_>>()
        })
        .buffered(FLEET_IO_CONCURRENCY)
        .collect::<Vec<_>>()
        .await;

    let work: Vec<_> = per_project.into_iter().flatten().collect();
    stream::iter(work)
        .map(|(slug, cwd_path, store, entry)| async move {
            let status = store.check_freshness_local(&entry, &cwd_path, None).await;
            engine
                .index_entry(&slug, &cwd_path, &entry, status.is_fresh())
                .await;
        })
        .buffer_unordered(FLEET_IO_CONCURRENCY)
        .count()
        .await
}
