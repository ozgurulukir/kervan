//! Federated multi-project catalog coordinator.
//!
//! Connects independent per-project catalog event stores across workspaces,
//! enabling cross-project deliverable resolution, lineage traversal, and fleet health gates.

pub mod cross_lineage;
pub mod fleet_query;
pub mod resolver;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::sync::RwLock;

use crate::engine::catalog::entry::IndexEntry;
use crate::engine::catalog::history::WhyExplanation;
use crate::engine::catalog::policy::FreshnessStatus;
use crate::engine::catalog::store::CatalogStore;
use crate::engine::catalog::CatalogError;
use crate::engine::projects::ProjectRegistry;

pub use cross_lineage::stitch_cross_project_why;
pub use fleet_query::{FleetStatusReport, ProjectFleetStatus};
pub use resolver::{
    extract_project_from_urn, find_project_by_slug, locate_catalog_db, resolve_project_and_id,
};

/// Federated multi-project catalog coordinator.
pub struct FederatedCatalog {
    registry: Arc<ProjectRegistry>,
    stores: Arc<RwLock<HashMap<String, CatalogStore>>>,
    local_slug: Option<String>,
    local_store: Option<CatalogStore>,
}

impl FederatedCatalog {
    /// Create a new FederatedCatalog coordinator backed by a project registry.
    pub fn new(registry: Arc<ProjectRegistry>) -> Self {
        Self {
            registry,
            stores: Arc::new(RwLock::new(HashMap::new())),
            local_slug: None,
            local_store: None,
        }
    }

    /// Attach the active workspace's local store to serve local queries directly.
    pub fn with_local_store(mut self, slug: impl Into<String>, store: CatalogStore) -> Self {
        let slug_str = slug.into();
        self.local_slug = Some(slug_str);
        self.local_store = Some(store);
        self
    }

    /// Access the underlying project registry.
    pub fn registry(&self) -> &Arc<ProjectRegistry> {
        &self.registry
    }

    /// Register an active CatalogStore instance directly into federation cache.
    pub async fn register_store(&self, project_slug: &str, store: CatalogStore) {
        let mut cache = self.stores.write().await;
        cache.insert(project_slug.to_string(), store);
    }

    /// Resolve a project slug or name to its corresponding CatalogStore.
    pub async fn get_store_for_project(
        &self,
        project_slug: &str,
    ) -> Result<CatalogStore, CatalogError> {
        if let (Some(ref local_slug), Some(ref local_store)) = (&self.local_slug, &self.local_store)
        {
            if local_slug.eq_ignore_ascii_case(project_slug) {
                return Ok(local_store.clone());
            }
        }

        {
            let cache = self.stores.read().await;
            if let Some(store) = cache.get(project_slug) {
                let _ = store.refresh().await;
                return Ok(store.clone());
            }
        }

        let projects = self.registry.list().await;
        let entry = find_project_by_slug(&projects, project_slug).ok_or_else(|| {
            CatalogError::NotFound(format!(
                "Cannot resolve project '{}' in workspace registry (~/.baoclaw/projects.json). Use 'ProjectTool(operation: \"list\")' to inspect available fleet workspaces.",
                project_slug
            ))
        })?;

        let cwd_path = PathBuf::from(&entry.cwd);
        let db_path = locate_catalog_db(&cwd_path).ok_or_else(|| {
            CatalogError::NotFound(format!(
                "Project '{}' does not have a catalog database initialized at '{}/.baoclaw'.",
                project_slug, entry.cwd
            ))
        })?;

        let store = CatalogStore::open_read_only(&db_path).await?;

        let mut cache = self.stores.write().await;
        cache.insert(project_slug.to_string(), store.clone());
        cache.insert(entry.id.clone(), store.clone());
        Ok(store)
    }

    /// Resolve a canonical URN to its originating CatalogStore and IndexEntry.
    pub async fn resolve_urn(&self, urn: &str) -> Result<(CatalogStore, IndexEntry), CatalogError> {
        let (project_slug, item_id) = resolve_project_and_id(urn)?;
        let store = self.get_store_for_project(&project_slug).await?;
        let entry = {
            let guard = store.state().read().await;
            guard
                .entries
                .get(urn)
                .cloned()
                .or_else(|| guard.entries.values().find(|e| e.name == item_id).cloned())
        };
        let entry = entry.ok_or_else(|| {
            CatalogError::NotFound(format!(
                "Entry '{}' not found in project '{}' catalog.",
                urn, project_slug
            ))
        })?;
        Ok((store, entry))
    }

    /// Retrieve an entry by URN across any fleet project.
    pub async fn get(&self, urn: &str) -> Option<IndexEntry> {
        self.resolve_urn(urn).await.ok().map(|(_, e)| e)
    }

    /// Check freshness of a deliverable across project boundaries.
    pub async fn check_freshness(&self, urn: &str) -> Option<FreshnessStatus> {
        let (store, entry) = self.resolve_urn(urn).await.ok()?;
        let project_slug = extract_project_from_urn(urn).ok()?;
        let projects = self.registry.list().await;
        let project_entry = find_project_by_slug(&projects, &project_slug)?;
        Some(
            store
                .check_freshness_local(&entry, Path::new(&project_entry.cwd), None)
                .await,
        )
    }

    /// Explain the causal staleness of a deliverable, stitching cross-project dependencies.
    pub async fn why(&self, urn: &str, at: Option<&str>) -> Result<WhyExplanation, CatalogError> {
        let (store, _) = self.resolve_urn(urn).await?;
        let local_why = store.why(urn, at).await?;
        stitch_cross_project_why(self, urn, local_why, at).await
    }

    /// Aggregate fleet-wide deliverable status across all registered projects.
    pub async fn fleet_status(&self) -> Result<FleetStatusReport, CatalogError> {
        let projects = self.registry.list().await;
        let mut statuses = Vec::new();

        for proj in projects {
            let cwd_path = PathBuf::from(&proj.cwd);
            let slug = proj
                .cwd
                .split('/')
                .next_back()
                .unwrap_or(&proj.id)
                .to_string();

            let store_res = if let (Some(ref local_slug), Some(ref local_store)) =
                (&self.local_slug, &self.local_store)
            {
                if local_slug == &slug || local_slug == &proj.id {
                    Ok(local_store.clone())
                } else {
                    self.get_store_for_project(&proj.id).await
                }
            } else {
                self.get_store_for_project(&proj.id).await
            };

            match store_res {
                Ok(store) => {
                    let entries = store.list_all().await;
                    let artifact_count = entries.len();
                    let mut fresh_count = 0;
                    let mut stale_count = 0;
                    let mut stale_reasons = Vec::new();
                    let mut last_updated = None;

                    for entry in entries {
                        if last_updated.is_none()
                            || Some(entry.updated_at.to_rfc3339()) > last_updated
                        {
                            last_updated = Some(entry.updated_at.to_rfc3339());
                        }

                        let status = store.check_freshness_local(&entry, &cwd_path, None).await;

                        if status.is_fresh() {
                            fresh_count += 1;
                        } else {
                            stale_count += 1;
                            match status {
                                FreshnessStatus::Stale(reason) => {
                                    stale_reasons.push(format!("{}: {:?}", entry.urn, reason));
                                }
                                FreshnessStatus::Expired {
                                    elapsed_secs,
                                    ttl_secs,
                                } => {
                                    stale_reasons.push(format!(
                                        "{}: expired ({}s > {}s)",
                                        entry.urn, elapsed_secs, ttl_secs
                                    ));
                                }
                                FreshnessStatus::Dirty { upstream_urns } => {
                                    stale_reasons.push(format!(
                                        "{}: dirty upstream ({})",
                                        entry.urn,
                                        upstream_urns.join(", ")
                                    ));
                                }
                                FreshnessStatus::Missing => {
                                    stale_reasons
                                        .push(format!("{}: file missing from disk", entry.urn));
                                }
                                FreshnessStatus::Fresh => {}
                            }
                        }
                    }

                    statuses.push(ProjectFleetStatus {
                        project_slug: slug,
                        project_id: proj.id,
                        cwd: proj.cwd,
                        description: proj.description,
                        artifact_count,
                        fresh_count,
                        stale_count,
                        stale_reasons,
                        last_updated,
                    });
                }
                Err(_) => {
                    statuses.push(ProjectFleetStatus {
                        project_slug: slug,
                        project_id: proj.id,
                        cwd: proj.cwd,
                        description: proj.description,
                        artifact_count: 0,
                        fresh_count: 0,
                        stale_count: 0,
                        stale_reasons: vec!["Catalog not initialized".to_string()],
                        last_updated: None,
                    });
                }
            }
        }

        Ok(FleetStatusReport::new(statuses))
    }

    /// Propagate an upstream deliverable invalidation event to all dependent fleet projects.
    pub async fn propagate_invalidation(&self, updated_urn: &str) -> Vec<String> {
        let mut all_invalidated = Vec::new();
        let projects = self.registry.list().await;

        for proj in projects {
            if let Ok(store) = self.get_store_for_project(&proj.id).await {
                let invalidated = store.invalidate_recursive(updated_urn).await;
                all_invalidated.extend(invalidated);
            }
        }

        all_invalidated
    }
}
