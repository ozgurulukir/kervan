//! Fleet-wide catalog search coordination across registered workspaces.
//!
//! Indexes deliverables across all projects registered in `ProjectRegistry`
//! and evaluates their local freshness status.

use futures::stream::{self, StreamExt};
use std::future::Future;
use std::path::PathBuf;
use std::sync::Arc;
use tokio::sync::Semaphore;

use super::CatalogSearchEngine;
use crate::engine::catalog::entry::IndexEntry;
use crate::engine::catalog::federation::fleet_query::FLEET_IO_CONCURRENCY;
use crate::engine::catalog::federation::slug_for_cwd;
use crate::engine::catalog::federation::FederatedCatalog;
use crate::engine::catalog::store::{CatalogStore, FleetVisibility};

/// Index all deliverables across all registered fleet workspaces into `CatalogSearchEngine`.
///
/// Returns the total number of deliverables indexed.
pub async fn index_all_fleet_projects(
    fed: &FederatedCatalog,
    engine: &CatalogSearchEngine,
) -> usize {
    index_all_fleet_projects_with(fed, |slug, cwd_path, store, entry| async move {
        let status = store.check_freshness_local(&entry, &cwd_path, None).await;
        engine
            .index_entry(&slug, &cwd_path, &entry, status.is_fresh())
            .await;
    })
    .await
}

/// Same fleet indexing pipeline with an injectable per-entry action so
/// concurrency, memory, and duplicate-URN ordering can be pinned hermetically.
pub async fn index_all_fleet_projects_with<F, Fut>(fed: &FederatedCatalog, index_one: F) -> usize
where
    F: Fn(String, PathBuf, CatalogStore, IndexEntry) -> Fut,
    Fut: Future<Output = ()>,
{
    let projects = fed.registry().list().await;
    let permits = Arc::new(Semaphore::new(FLEET_IO_CONCURRENCY));
    let index_one = &index_one;

    // Bounded discovery yields one project's entries at a time in registry
    // order; `.then` drains and drops each project's Vec before pulling the
    // next. Peak transient entry memory is O(FLEET_IO_CONCURRENCY *
    // max_entries_in_one_project) (the discovery prefetch window), never
    // O(total fleet entries). The shared semaphore caps discovery + indexing
    // I/O at FLEET_IO_CONCURRENCY in flight; ordered `buffered` streams at
    // both levels make the duplicate-URN winner deterministic (last project
    // in registry order, then last entry in store order).
    stream::iter(projects)
        .map(|proj| {
            let permits = Arc::clone(&permits);
            async move {
                let _permit = permits
                    .acquire()
                    .await
                    .expect("fleet indexing semaphore is never closed");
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
                    return None;
                };
                // #511 / #208 W7: A LocalOnly workspace must never be indexed for fleet search
                if store.fleet_visibility() == FleetVisibility::LocalOnly
                    || crate::config::workspace_fleet_visibility_override(&cwd_path)
                        == Some(FleetVisibility::LocalOnly)
                {
                    return None;
                }
                let entries = store.list_all().await;
                Some((slug, cwd_path, store, entries))
            }
        })
        .buffered(FLEET_IO_CONCURRENCY)
        .then(|project| {
            let permits = Arc::clone(&permits);
            async move {
                let Some((slug, cwd_path, store, entries)) = project else {
                    return 0;
                };
                stream::iter(entries)
                    .map(|entry| {
                        let permits = Arc::clone(&permits);
                        let slug = slug.clone();
                        let cwd_path = cwd_path.clone();
                        let store = store.clone();
                        async move {
                            let _permit = permits
                                .acquire()
                                .await
                                .expect("fleet indexing semaphore is never closed");
                            index_one(slug, cwd_path, store, entry).await;
                        }
                    })
                    .buffered(FLEET_IO_CONCURRENCY)
                    .count()
                    .await
            }
        })
        .fold(0usize, |total, count| async move { total + count })
        .await
}
