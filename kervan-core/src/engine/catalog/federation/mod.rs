//! Federated multi-project catalog coordinator.
//!
//! Connects independent per-project catalog event stores across workspaces,
//! enabling cross-project deliverable resolution, lineage traversal, and fleet health gates.

pub mod cross_lineage;
pub mod fleet_fold;
pub mod fleet_query;
pub mod resolver;
pub mod tier_gate;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::sync::RwLock;

use crate::engine::catalog::entry::IndexEntry;
use crate::engine::catalog::history::WhyExplanation;
use crate::engine::catalog::policy::FreshnessStatus;
use crate::engine::catalog::store::{CatalogQuery, CatalogStore};
use crate::engine::catalog::CatalogError;
use crate::engine::projects::ProjectRegistry;

pub use cross_lineage::stitch_cross_project_why;
pub use fleet_fold::{FleetArtifactFold, LogicalArtifact};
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
    /// Fleet-wide sha-dedupe fold (#208 W5), fed by the bus listener.
    /// Sync lock: acquired only for short `apply`/snapshot calls, never
    /// held across an await.
    fleet_fold: Arc<std::sync::Mutex<FleetArtifactFold>>,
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
            fleet_fold: Arc::new(std::sync::Mutex::new(FleetArtifactFold::new())),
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
            // Evict every cached foreign store so next access reloads fresh
            // state. Events can arrive under any alias of the source project
            // (slug or registry id), so selective eviction by the envelope's
            // source slug alone could strand stale entries under the others.
            // The cache only ever holds foreign stores, and deliverable
            // events are low-frequency, so a full clear stays bounded.
            let mut cache = self.stores.write().await;
            cache.clear();

            if let Some(ref local) = self.local_store {
                if let Some(search_engine) = local.search_engine() {
                    search_engine.remove_project(&envelope.source_project).await;
                }
            }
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
                    if let Some(search_engine) = local.search_engine() {
                        search_engine.update_freshness(urn, false).await;
                    }
                    return true;
                }
            }
        }

        false
    }

    /// Spawn a background task listening to FleetEventBus to invalidate
    /// cache and dependents, and to fold sha-anchored registrations into
    /// the fleet-wide logical-artifact view (#208 W5).
    pub fn spawn_bus_listener(self: Arc<Self>) -> Option<tokio::task::JoinHandle<()>> {
        let bus = self.fleet_bus.as_ref()?.clone();
        let mut rx = bus.subscribe();
        let handle = tokio::spawn(async move {
            loop {
                match rx.recv().await {
                    Ok(envelope) => {
                        // Short sync critical section — no await inside.
                        if let Ok(mut fold) = self.fleet_fold.lock() {
                            fold.apply(&envelope);
                        }
                        self.handle_fleet_event(&envelope).await;
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(n)) => {
                        crate::log_lifecycle!(
                            warn,
                            "[federation] FleetEventBus receiver lagged by {} events",
                            n
                        );
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                }
            }
        });
        Some(handle)
    }

    /// Snapshot of the fleet fold's logical artifacts (#208 W5): one entry
    /// per `content_sha256`, deduped across publisher/landing viewpoints.
    pub fn fleet_logical_artifacts(&self) -> Vec<LogicalArtifact> {
        match self.fleet_fold.lock() {
            Ok(fold) => fold.artifacts().cloned().collect::<Vec<_>>(),
            Err(_) => Vec::new(),
        }
    }

    /// Number of distinct logical artifacts the fold currently tracks.
    pub fn fleet_fold_len(&self) -> usize {
        self.fleet_fold.lock().map(|f| f.len()).unwrap_or(0)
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
                // Cached foreign stores are read-only and never mutated here;
                // freshness across processes is the fleet event bus's job
                // (handle_fleet_event evicts on foreign deliverable events),
                // so cache hits must not re-read and re-replay the whole
                // event log on every query.
                return Ok(store.clone());
            }
        }

        let projects = self.registry.list().await;
        let entry = find_project_by_slug(&projects, project_slug).ok_or_else(|| {
            CatalogError::NotFound(format!(
                "Cannot resolve project '{}' in workspace registry (~/.kervan/projects.json). Use 'ProjectTool(operation: \"list\")' to inspect available fleet workspaces.",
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
                "Project '{}' does not have a catalog database initialized at '{}/.kervan'.",
                project_slug, entry.cwd
            ))
        })?;

        let store = CatalogStore::open_read_only(&db_path).await?;
        // #208 W7: a foreign workspace may hide itself from fleet queries
        // via its own allowlisted project-local override — opt-out only,
        // it can never widen exposure beyond the global default.
        if crate::config::workspace_fleet_visibility_override(&cwd_path)
            == Some(super::store::FleetVisibility::LocalOnly)
        {
            store.set_fleet_visibility(super::store::FleetVisibility::LocalOnly);
        }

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

    /// Fan a catalog query over every registered project's store, tagging each
    /// entry with the serving project's slug. Projects without a catalog store
    /// are skipped, as are `local-only` workspaces (#208 W7) — their entries
    /// never leak into fleet queries. Stores are queried without a limit so
    /// the requested limit binds exactly once, after the global newest-first
    /// merge; duplicate URNs keep their newest occurrence.
    pub async fn query_all(&self, query: &CatalogQuery) -> Vec<(String, IndexEntry)> {
        let store_query = CatalogQuery {
            limit: None,
            ..query.clone()
        };
        let mut out: Vec<(String, IndexEntry)> = Vec::new();

        for proj in self.registry.list().await {
            let store = match self.get_store_for_project(&proj.id).await {
                Ok(s) => s,
                Err(_) => continue,
            };
            if store.fleet_visibility() == super::store::FleetVisibility::LocalOnly {
                continue;
            }
            let slug = slug_for_cwd(&proj.cwd, &proj.id);
            for entry in store.query(&store_query).await {
                out.push((slug.clone(), entry));
            }
        }

        out.sort_by_key(|(_, entry)| std::cmp::Reverse(entry.created_at));
        out.dedup_by(|a, b| a.1.urn == b.1.urn);
        if let Some(limit) = query.limit {
            out.truncate(limit);
        }
        out
    }

    /// Find an entry by relative path across all registered project stores.
    /// Returns the serving store, the entry, and the project's workspace root
    /// (the freshness evaluation root for that entry). Relative paths are
    /// ambiguous across projects, so the first registered project holding the
    /// path wins.
    pub async fn find_by_path_across(
        &self,
        path: &Path,
    ) -> Option<(CatalogStore, IndexEntry, PathBuf)> {
        for proj in self.registry.list().await {
            let store = match self.get_store_for_project(&proj.id).await {
                Ok(s) => s,
                Err(_) => continue,
            };
            if let Some(entry) = store.find_by_path(path).await {
                return Some((store, entry, PathBuf::from(&proj.cwd)));
            }
        }
        None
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

/// Display slug for a registered project workspace: the directory basename,
/// falling back to the registry id.
pub(crate) fn slug_for_cwd(cwd: &str, id: &str) -> String {
    Path::new(cwd)
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|n| !n.is_empty())
        .unwrap_or(id)
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::catalog::entry::{IndexCategory, Provenance};
    use chrono::Utc;
    use serde_json::json;

    /// Create a project workspace with a file-backed catalog store holding a
    /// single fresh artifact. The store is dropped (and its WAL checkpointed)
    /// before returning so read-only opens succeed afterwards.
    async fn seed_project(root: &Path, urn: &str, name: &str, rel: &str) {
        let cat_path = root.join(".kervan").join("catalog.jsonl");
        let store = CatalogStore::open(&cat_path).await.unwrap();

        let file = root.join(rel);
        tokio::fs::create_dir_all(file.parent().unwrap())
            .await
            .unwrap();
        let content = format!("# {name}");
        tokio::fs::write(&file, content.as_bytes()).await.unwrap();

        let entry = IndexEntry {
            urn: urn.to_string(),
            category: IndexCategory::Artifact,
            name: name.to_string(),
            relative_path: PathBuf::from(rel),
            content_hash: IndexEntry::compute_sha256(content.as_bytes()),
            size_bytes: content.len() as u64,
            created_at: Utc::now(),
            updated_at: Utc::now(),
            provenance: Provenance::default(),
            metadata: json!({}),
        };
        store.insert(entry).await.unwrap();
    }

    async fn registry_with(temp: &Path, projects: &[(&Path, &str)]) -> Arc<ProjectRegistry> {
        let reg = Arc::new(ProjectRegistry::new_with_path(temp.join("projects.json")));
        for (cwd, description) in projects {
            reg.register(cwd.to_string_lossy().to_string(), description.to_string())
                .await
                .unwrap();
        }
        reg
    }

    #[tokio::test]
    async fn test_query_all_fans_out_tags_and_skips_storeless_projects() {
        let temp = tempfile::tempdir().unwrap();
        let alpha = temp.path().join("alpha");
        let beta = temp.path().join("beta");
        let gamma = temp.path().join("gamma"); // registered, no catalog store
        tokio::fs::create_dir_all(&gamma).await.unwrap();

        seed_project(
            &alpha,
            "urn:kervan:artifact:alpha:doc",
            "alpha-doc",
            "docs/a.md",
        )
        .await;
        seed_project(
            &beta,
            "urn:kervan:artifact:beta:doc",
            "beta-doc",
            "docs/b.md",
        )
        .await;

        let reg = registry_with(
            temp.path(),
            &[(&alpha, "Alpha"), (&beta, "Beta"), (&gamma, "Gamma")],
        )
        .await;

        let fed = FederatedCatalog::new(reg);
        let query = CatalogQuery {
            limit: Some(10),
            ..Default::default()
        };
        let tagged = fed.query_all(&query).await;

        assert_eq!(tagged.len(), 2, "storeless project must be skipped");
        let by_slug: std::collections::HashMap<&str, &str> = tagged
            .iter()
            .map(|(slug, e)| (slug.as_str(), e.urn.as_str()))
            .collect();
        assert_eq!(by_slug.get("alpha"), Some(&"urn:kervan:artifact:alpha:doc"));
        assert_eq!(by_slug.get("beta"), Some(&"urn:kervan:artifact:beta:doc"));
    }

    #[tokio::test]
    async fn test_query_all_applies_keyword_and_limit() {
        let temp = tempfile::tempdir().unwrap();
        let alpha = temp.path().join("alpha");
        let beta = temp.path().join("beta");
        seed_project(
            &alpha,
            "urn:kervan:artifact:alpha:audit",
            "audit-report",
            "docs/audit.md",
        )
        .await;
        seed_project(
            &beta,
            "urn:kervan:artifact:beta:doc",
            "beta-doc",
            "docs/b.md",
        )
        .await;

        let reg = registry_with(temp.path(), &[(&alpha, "Alpha"), (&beta, "Beta")]).await;
        let fed = FederatedCatalog::new(reg);

        let query = CatalogQuery {
            keyword: Some("audit".to_string()),
            ..Default::default()
        };
        let tagged = fed.query_all(&query).await;
        assert_eq!(tagged.len(), 1);
        assert_eq!(tagged[0].1.urn, "urn:kervan:artifact:alpha:audit");

        let query = CatalogQuery {
            limit: Some(1),
            ..Default::default()
        };
        let tagged = fed.query_all(&query).await;
        assert_eq!(tagged.len(), 1, "global limit applies after the merge");
    }

    #[tokio::test]
    async fn test_find_by_path_across_returns_owning_project_root() {
        let temp = tempfile::tempdir().unwrap();
        let alpha = temp.path().join("alpha");
        let beta = temp.path().join("beta");
        seed_project(
            &alpha,
            "urn:kervan:artifact:alpha:doc",
            "alpha-doc",
            "docs/a.md",
        )
        .await;
        seed_project(
            &beta,
            "urn:kervan:artifact:beta:doc",
            "beta-doc",
            "docs/b.md",
        )
        .await;

        let reg = registry_with(temp.path(), &[(&alpha, "Alpha"), (&beta, "Beta")]).await;
        let fed = FederatedCatalog::new(reg);

        let (store, entry, project_root) = fed
            .find_by_path_across(Path::new("docs/b.md"))
            .await
            .expect("entry must resolve across stores");
        assert_eq!(entry.urn, "urn:kervan:artifact:beta:doc");
        assert_eq!(project_root, beta);

        // The serving store can evaluate freshness against the owning root.
        let status = store
            .check_freshness_local(&entry, &project_root, None)
            .await;
        assert!(status.is_fresh());

        assert!(fed
            .find_by_path_across(Path::new("docs/missing.md"))
            .await
            .is_none());
    }

    /// Regression: the global merge must be newest-first across projects, so
    /// a fresh entry in a later-registered project outranks an older entry in
    /// an earlier one even under a tight limit.
    #[tokio::test]
    async fn test_query_all_limit_applies_after_global_newest_first_merge() {
        let temp = tempfile::tempdir().unwrap();
        let alpha = temp.path().join("alpha");
        let beta = temp.path().join("beta");
        seed_project(
            &alpha,
            "urn:kervan:artifact:alpha:old",
            "old-entry",
            "docs/old.md",
        )
        .await;
        seed_project(
            &beta,
            "urn:kervan:artifact:beta:new",
            "new-entry",
            "docs/new.md",
        )
        .await;
        // Backdate alpha's entry so it is strictly older than beta's.
        {
            let cat_path = alpha.join(".kervan").join("catalog.jsonl");
            let store = CatalogStore::open(&cat_path).await.unwrap();
            let entry = store.get("urn:kervan:artifact:alpha:old").await.unwrap();
            let mut backdated = entry.clone();
            backdated.created_at = entry.created_at - chrono::Duration::hours(2);
            backdated.updated_at = backdated.created_at;
            store.insert(backdated).await.unwrap();
        }

        let reg = registry_with(temp.path(), &[(&alpha, "Alpha"), (&beta, "Beta")]).await;
        let fed = FederatedCatalog::new(reg);

        let query = CatalogQuery {
            limit: Some(1),
            ..Default::default()
        };
        let tagged = fed.query_all(&query).await;
        assert_eq!(tagged.len(), 1);
        assert_eq!(
            tagged[0].1.urn, "urn:kervan:artifact:beta:new",
            "the newest entry must win regardless of registry order"
        );
        assert_eq!(tagged[0].0, "beta");
    }
}
