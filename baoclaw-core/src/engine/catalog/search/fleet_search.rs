//! Fleet-wide catalog search coordination across registered workspaces.
//!
//! Indexes deliverables across all projects registered in `ProjectRegistry`
//! and evaluates their local freshness status.

use std::path::PathBuf;

use super::CatalogSearchEngine;
use crate::engine::catalog::federation::slug_for_cwd;
use crate::engine::catalog::federation::FederatedCatalog;

/// Index all deliverables across all registered fleet workspaces into `CatalogSearchEngine`.
///
/// Returns the total number of deliverables indexed.
pub async fn index_all_fleet_projects(
    fed: &FederatedCatalog,
    engine: &CatalogSearchEngine,
) -> usize {
    let mut total_indexed = 0;
    let projects = fed.registry().list().await;

    for proj in projects {
        let cwd_path = PathBuf::from(&proj.cwd);
        let slug = slug_for_cwd(&proj.cwd, &proj.id);

        let store_res = if let (Some(local_slug), Some(local_store)) =
            (fed.local_slug(), fed.local_store())
        {
            if local_slug.eq_ignore_ascii_case(&slug) || local_slug.eq_ignore_ascii_case(&proj.id) {
                Ok(local_store.clone())
            } else {
                fed.get_store_for_project(&proj.id).await
            }
        } else {
            fed.get_store_for_project(&proj.id).await
        };

        if let Ok(store) = store_res {
            let entries = store.list_all().await;
            for entry in entries {
                let status = store.check_freshness_local(&entry, &cwd_path, None).await;
                let is_fresh = status.is_fresh();
                engine.index_entry(&slug, &cwd_path, &entry, is_fresh).await;
                total_indexed += 1;
            }
        }
    }

    total_indexed
}

/// Coordinator for fleet-wide search operations across registered workspaces.
pub struct FleetSearchCoordinator;

impl FleetSearchCoordinator {
    /// Index all deliverables across all registered fleet workspaces into `CatalogSearchEngine`.
    pub async fn index_all_fleet_projects(
        fed: &FederatedCatalog,
        engine: &CatalogSearchEngine,
    ) -> usize {
        index_all_fleet_projects(fed, engine).await
    }
}
