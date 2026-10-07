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
    fleet_bus: Option<Arc<super::event_bus::FleetEventBus>>,
}

impl FederatedCatalog {
    /// Create a new FederatedCatalog coordinator backed by a project registry.
    pub fn new(registry: Arc<ProjectRegistry>) -> Self {
        Self {
            registry,
            stores: Arc::new(RwLock::new(HashMap::new())),
            local_slug: None,
            local_store: None,
            fleet_bus: None,
        }
    }

    /// Attach an in-memory fleet event bus to this coordinator.
    pub fn with_fleet_bus(mut self, bus: Arc<super::event_bus::FleetEventBus>) -> Self {
        self.fleet_bus = Some(bus);
        self
    }

    /// Access the attached fleet event bus, if any.
    pub fn fleet_bus(&self) -> Option<&Arc<super::event_bus::FleetEventBus>> {
        self.fleet_bus.as_ref()
    }

    /// Handle an incoming fleet event envelope from the internal event bus.
    /// Selectively evicts foreign cached stores and invalidates local dependents in memory.
    /// Strictly adheres to zero-disk-mutation on foreign projects.
    pub async fn handle_fleet_event(
        &self,
        envelope: &super::event_bus::CatalogEventEnvelope,
    ) -> bool {
        let is_foreign = match &self.local_slug {
            Some(slug) => !slug.eq_ignore_ascii_case(&envelope.source_project),
            None => true,
        };

        if is_foreign {
            // Evict foreign store from federation cache so next access reloads fresh state
            let mut cache = self.stores.write().await;
            cache.remove(&envelope.source_project);
        }

        // If a URN is affected and we have a local store, invalidate any local entries depending on it
        if let Some(ref urn) = envelope.urn {
            if let Some(ref local) = self.local_store {
                let has_deps = {
                    let guard = local.state().read().await;
                    guard.dependents.contains_key(urn)
                };
                if has_deps {
                    local.projection().invalidate_all().await;
                    if !local.is_read_only() {
                        local.invalidate_recursive(urn).await;
                    }
                    return true;
                }
            }
        }

        false
    }

    /// Spawn a background task listening to FleetEventBus to invalidate cache and dependents.
    pub fn spawn_bus_listener(self: Arc<Self>) -> Option<tokio::task::JoinHandle<()>> {
        let bus = self.fleet_bus.as_ref()?.clone();
        let mut rx = bus.subscribe();
        let handle = tokio::spawn(async move {
            loop {
                match rx.recv().await {
                    Ok(envelope) => {
                        self.handle_fleet_event(&envelope).await;
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(n)) => {
                        eprintln!("[federation] FleetEventBus receiver lagged by {} events", n);
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                }
            }
        });
        Some(handle)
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

    pub(crate) fn local_slug(&self) -> Option<&str> {
        self.local_slug.as_deref()
    }

    pub(crate) fn local_store(&self) -> Option<&CatalogStore> {
        self.local_store.as_ref()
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

        if let (Some(ref local_slug), Some(ref local_store)) = (&self.local_slug, &self.local_store)
        {
            let entry_slug = Path::new(&entry.cwd)
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("");
            if local_slug.eq_ignore_ascii_case(&entry.id)
                || local_slug.eq_ignore_ascii_case(entry_slug)
            {
                return Ok(local_store.clone());
            }
        }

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
        fleet_query::aggregate_fleet_status(self).await
    }

    /// Propagate an upstream deliverable invalidation event to all dependent fleet projects.
    /// Only writable stores (such as the active local workspace) can persist invalidations directly;
    /// read-only foreign stores are skipped to maintain strict workspace isolation.
    pub async fn propagate_invalidation(&self, updated_urn: &str) -> Vec<String> {
        let mut all_invalidated = Vec::new();
        let projects = self.registry.list().await;

        for proj in projects {
            if let Ok(store) = self.get_store_for_project(&proj.id).await {
                if !store.is_read_only() {
                    let invalidated = store.invalidate_recursive(updated_urn).await;
                    all_invalidated.extend(invalidated);
                }
            }
        }

        all_invalidated
    }
}
