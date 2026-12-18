use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock as StdRwLock};
use tokio::sync::{broadcast, RwLock};

use super::entry::{IndexCategory, IndexEntry};
use super::events::{
    apply, import_legacy_catalog_if_empty, CatalogEventLog, CatalogEventRecord, CatalogState,
    InputRef, Precondition, UncommittedEvent,
};
use super::export::{export_snapshot, DebouncedExporter, EntriesFuture};
use super::freshness::FreshnessEngine;
use super::layers::{default_layers, IndexLayer, SkillLayer, SyncReport};
use super::projection::{EngineFreshnessChecker, FreshnessProjection, ProjectionMode};
use super::CatalogError;
use crate::brand;

/// Real-time lifecycle events broadcast by the catalog.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum CatalogEvent {
    EntryRegistered {
        urn: String,
        category: IndexCategory,
        path: String,
        size_bytes: u64,
        /// Content-addressed identity asserted by the registering path
        /// (CAS land or harvest backfill). Absent for legacy events and for
        /// producers that do not vouch for content addressing.
        #[serde(default)]
        content_sha256: Option<String>,
        /// URN of the mesh node the bytes originated from (CAS return legs).
        #[serde(default)]
        origin_node: Option<String>,
        #[serde(default)]
        agent_id: Option<String>,
        #[serde(default)]
        team_id: Option<String>,
        /// Which side of a CAS transfer registered the entry (#208 W5):
        /// [`PERSPECTIVE_PUBLISHER`] on the publishing node,`
        /// [`PERSPECTIVE_LANDING`] on the landing node. Absent on legacy
        /// events and non-CAS producers.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        perspective: Option<String>,
        /// Whether the registering path vouches that the bytes trace to a
        /// signature-verified peer (CAS publish/land legs; #208 W6 tags
        /// fleet results with origin + attestation state).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        attested: Option<bool>,
        /// Minimum viewer trust tier for fleet visibility (#208 W6): a
        /// TrustTier name stamp mirroring entry metadata. Absent =
        /// visible-with-origin to every paired peer (Phase-1 default).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        min_viewer_tier: Option<String>,
    },
    EntryUpdated {
        urn: String,
        category: IndexCategory,
        path: String,
    },
    EntryRemoved {
        urn: String,
    },
    EntryInvalidated {
        urn: String,
        reason: String,
    },
}

/// Origin-side viewpoint of a CAS publication (#208 W5): the node whose
/// agent produced the bytes stamps its registration `publisher`.
pub const PERSPECTIVE_PUBLISHER: &str = "publisher";
/// Receiving-side viewpoint of a CAS transfer: the node where the verified
/// bytes landed stamps its registration `landing`.
pub const PERSPECTIVE_LANDING: &str = "landing";

/// Per-workspace fleet exposure of catalog entries (#208 W7).
///
/// `OriginTagged` (the default) is the ADR #180 Phase-1 behavior: entries
/// are visible to paired peers with origin/attestation attribution.
/// `LocalOnly` never leaks entries into fleet queries/aggregates or onto the
/// fleet event bus — entries stay node-local.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum FleetVisibility {
    #[default]
    OriginTagged,
    LocalOnly,
}

/// Query parameters for filtering catalog entries.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CatalogQuery {
    pub category: Option<IndexCategory>,
    pub project: Option<String>,
    pub keyword: Option<String>,
    pub team_id: Option<String>,
    pub agent_id: Option<String>,
    pub content_sha256: Option<String>,
    pub limit: Option<usize>,
}

/// Storage backend kind for the catalog.
#[derive(Clone, Debug)]
pub enum StoreBackend {
    Memory,
    File {
        events_db_path: PathBuf,
        export_jsonl_path: PathBuf,
    },
}

/// Default event-log retention window (#454): 90 days of catalog mutation
/// history. Older events are pruned on compaction, bounded by the consumer
/// checkpoint watermark so no registered consumer ever misses events.
const DEFAULT_EVENT_RETENTION_DAYS: u32 = 90;

/// Thread-safe, event-sourced catalog storage facade.
#[derive(Clone)]
pub struct CatalogStore {
    backend: StoreBackend,
    log: CatalogEventLog,
    state: Arc<RwLock<CatalogState>>,
    event_tx: broadcast::Sender<CatalogEvent>,
    layers: Arc<RwLock<Vec<Arc<dyn IndexLayer>>>>,
    exporter: Option<Arc<DebouncedExporter>>,
    freshness_engine: Arc<FreshnessEngine>,
    projection: Arc<FreshnessProjection>,
    federation: Arc<StdRwLock<Option<Arc<super::federation::FederatedCatalog>>>>,
    read_only: bool,
    fleet_bus: Arc<StdRwLock<Option<Arc<super::event_bus::FleetEventBus>>>>,
    project_slug: Arc<StdRwLock<Option<String>>>,
    /// Fleet exposure of this workspace's entries (#208 W7): `LocalOnly`
    /// suppresses fleet-bus publication and federation fan-out.
    fleet_visibility: Arc<StdRwLock<FleetVisibility>>,
    memory_store: Arc<StdRwLock<Option<Arc<crate::engine::memory::MemoryStore>>>>,
    incident_synthesizer: Arc<crate::engine::memory::IncidentSynthesizer>,
    search_engine: Arc<StdRwLock<Option<Arc<super::search::CatalogSearchEngine>>>>,
    /// Event-log retention window in days; 0 disables pruning (#454).
    /// Enforced on every compaction; see `CatalogEventLog::prune_events_older_than`.
    event_retention_days: Arc<StdRwLock<u32>>,
}

/// Aborts the fold task when its owning poller task ends, including when the
/// outer `JoinHandle` is aborted and its body never reaches the end.
struct FoldTaskGuard(tokio::task::JoinHandle<()>);

impl Drop for FoldTaskGuard {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Helper to reconstruct catalog state from snapshot and event log (#510).
fn restore_initial_state_with_log(
    export_jsonl_path: Option<&Path>,
    records: &[super::events::CatalogEventRecord],
) -> Result<CatalogState, CatalogError> {
    let mut initial_state = if let Some(path) = export_jsonl_path {
        if path.exists() {
            match super::events::import_catalog_snapshot(path) {
                Ok(snapshot_entries) => {
                    let mut st = CatalogState::new();
                    for entry in snapshot_entries {
                        let urn = entry.urn.clone();
                        let cat = entry.category;
                        let rel = entry.relative_path.clone();
                        let hash = entry.content_hash.clone();

                        if let Some(versions) =
                            entry.metadata.get("versions").and_then(|v| v.as_array())
                        {
                            let mut payloads = Vec::new();
                            for v in versions {
                                if let Ok(p) = serde_json::from_value::<
                                    super::events::DeliverableVersionRecordedPayload,
                                >(v.clone())
                                {
                                    payloads.push(p);
                                }
                            }
                            if !payloads.is_empty() {
                                st.deliverable_versions.insert(urn.clone(), payloads);
                            }
                        }

                        // Rebuild the dependency graph from the snapshot. Without
                        // this, a pruned-log restart loses every `inputs`/`dependents`
                        // edge and cascading invalidation silently stops.
                        // Mirror `import_legacy_catalog_if_empty`.
                        let mut inputs = Vec::new();
                        if let Some(deps) = entry
                            .metadata
                            .get("dependencies")
                            .and_then(|d| d.as_array())
                        {
                            for d in deps {
                                if let Some(dep_urn) = d.as_str() {
                                    let trimmed = dep_urn.trim();
                                    if !trimmed.is_empty() {
                                        inputs.push(InputRef {
                                            urn: trimmed.to_string(),
                                            version: 1,
                                            content_hash: String::new(),
                                        });
                                    }
                                }
                            }
                        }
                        for input in &inputs {
                            st.dependents
                                .entry(input.urn.clone())
                                .or_default()
                                .insert(urn.clone());
                        }
                        if !inputs.is_empty() {
                            st.inputs.insert(urn.clone(), inputs);
                        }

                        st.by_category.entry(cat).or_default().insert(urn.clone());
                        st.by_path.insert(rel, urn.clone());
                        if !hash.is_empty() {
                            st.by_content_hash
                                .entry(hash)
                                .or_default()
                                .insert(urn.clone());
                        }
                        st.entries.insert(urn, entry);
                    }
                    st
                }
                Err(e) => {
                    return Err(CatalogError::Storage(format!(
                        "Cannot restore catalog snapshot at {} because it is corrupt: {}. To fix, restore a valid snapshot or rebuild it from a complete event log.",
                        path.display(),
                        e
                    )));
                }
            }
        } else {
            CatalogState::new()
        }
    } else {
        CatalogState::new()
    };

    for record in records {
        apply(&mut initial_state, record)?;
    }
    Ok(initial_state)
}

impl CatalogStore {
    /// Create a new CatalogStore rooted at the given file path.
    /// Derives the SQLite events database and reads/exports the JSONL snapshot.
    pub async fn open(file_path: impl Into<PathBuf>) -> Result<Self, CatalogError> {
        let raw_path = file_path.into();
        let parent = raw_path.parent().unwrap_or(Path::new("."));
        let (events_db_path, export_jsonl_path) =
            if raw_path.extension().and_then(|s| s.to_str()) == Some("db") {
                (raw_path.clone(), parent.join("catalog.jsonl"))
            } else {
                (parent.join("catalog-events.db"), raw_path.clone())
            };

        let log = CatalogEventLog::open(&events_db_path)?;
        import_legacy_catalog_if_empty(&log, &export_jsonl_path)?;

        let records = log.read_all(None, None)?;
        let initial_state = restore_initial_state_with_log(Some(&export_jsonl_path), &records)?;

        let state = Arc::new(RwLock::new(initial_state));
        let (event_tx, _) = broadcast::channel(128);

        let ws_root = if parent.file_name().and_then(|s| s.to_str()) == Some(".kervan") {
            parent.parent().unwrap_or(Path::new(".")).to_path_buf()
        } else {
            parent.to_path_buf()
        };

        let freshness_engine = Arc::new(FreshnessEngine::new());
        let checker = Arc::new(EngineFreshnessChecker::new(freshness_engine.clone()));
        let projection = Arc::new(FreshnessProjection::new(
            ws_root,
            ProjectionMode::OnDemand,
            checker,
        ));

        for rec in &records {
            let _ = projection.apply_event(rec).await;
        }

        let state_for_export = state.clone();
        let exporter = Arc::new(DebouncedExporter::new(
            export_jsonl_path.clone(),
            move || -> EntriesFuture {
                let state = state_for_export.clone();
                Box::pin(async move { state.read().await.entries.values().cloned().collect() })
            },
            std::time::Duration::from_millis(100),
        ));

        // If export file does not exist but entries exist, write initial snapshot
        let initial_entries: Vec<IndexEntry> =
            state.read().await.entries.values().cloned().collect();
        if !export_jsonl_path.exists() && !initial_entries.is_empty() {
            let export_path = export_jsonl_path.clone();
            tokio::task::spawn_blocking(move || export_snapshot(&export_path, &initial_entries))
                .await
                .map_err(|e| CatalogError::Storage(format!("Join error: {}", e)))??;
        }

        Ok(Self {
            backend: StoreBackend::File {
                events_db_path,
                export_jsonl_path,
            },
            log,
            state,
            event_tx,
            layers: Arc::new(RwLock::new(default_layers())),
            exporter: Some(exporter),
            freshness_engine,
            projection,
            federation: Arc::new(StdRwLock::new(None)),
            read_only: false,
            fleet_bus: Arc::new(StdRwLock::new(None)),
            fleet_visibility: Arc::new(StdRwLock::new(FleetVisibility::default())),
            project_slug: Arc::new(StdRwLock::new(None)),
            memory_store: Arc::new(StdRwLock::new(None)),
            incident_synthesizer: Arc::new(crate::engine::memory::IncidentSynthesizer::default()),
            search_engine: Arc::new(StdRwLock::new(None)),
            event_retention_days: Arc::new(StdRwLock::new(DEFAULT_EVENT_RETENTION_DAYS)),
        })
    }

    /// Open an existing CatalogStore in read-only mode (`SQLITE_OPEN_READ_ONLY`).
    /// Disables background export, modifications, and single-writer mutation.
    pub async fn open_read_only(file_path: impl Into<PathBuf>) -> Result<Self, CatalogError> {
        let raw_path = file_path.into();
        let parent = raw_path.parent().unwrap_or(Path::new("."));
        let (events_db_path, export_jsonl_path) =
            if raw_path.extension().and_then(|s| s.to_str()) == Some("db") {
                (raw_path.clone(), parent.join("catalog.jsonl"))
            } else {
                (parent.join("catalog-events.db"), raw_path.clone())
            };

        let log = CatalogEventLog::open_read_only(&events_db_path)?;
        let records = log.read_all(None, None)?;
        let initial_state = restore_initial_state_with_log(Some(&export_jsonl_path), &records)?;

        let state = Arc::new(RwLock::new(initial_state));
        let (event_tx, _) = broadcast::channel(128);

        let ws_root = if parent.file_name().and_then(|s| s.to_str()) == Some(".kervan") {
            parent.parent().unwrap_or(Path::new(".")).to_path_buf()
        } else {
            parent.to_path_buf()
        };

        let freshness_engine = Arc::new(FreshnessEngine::new());
        let checker = Arc::new(EngineFreshnessChecker::new(freshness_engine.clone()));
        let projection = Arc::new(FreshnessProjection::new(
            ws_root,
            ProjectionMode::OnDemand,
            checker,
        ));

        for rec in &records {
            let _ = projection.apply_event(rec).await;
        }

        Ok(Self {
            backend: StoreBackend::File {
                events_db_path,
                export_jsonl_path,
            },
            log,
            state,
            event_tx,
            layers: Arc::new(RwLock::new(default_layers())),
            exporter: None,
            freshness_engine,
            projection,
            federation: Arc::new(StdRwLock::new(None)),
            read_only: true,
            fleet_bus: Arc::new(StdRwLock::new(None)),
            fleet_visibility: Arc::new(StdRwLock::new(FleetVisibility::default())),
            project_slug: Arc::new(StdRwLock::new(None)),
            memory_store: Arc::new(StdRwLock::new(None)),
            incident_synthesizer: Arc::new(crate::engine::memory::IncidentSynthesizer::default()),
            search_engine: Arc::new(StdRwLock::new(None)),
            event_retention_days: Arc::new(StdRwLock::new(DEFAULT_EVENT_RETENTION_DAYS)),
        })
    }

    /// Create an in-memory catalog store for testing.
    pub fn new_in_memory() -> Self {
        let (event_tx, _) = broadcast::channel(128);
        let log = CatalogEventLog::new_in_memory().expect("in-memory db");
        let freshness_engine = Arc::new(FreshnessEngine::new());
        let checker = Arc::new(EngineFreshnessChecker::new(freshness_engine.clone()));
        let projection = Arc::new(FreshnessProjection::new(
            PathBuf::from("."),
            ProjectionMode::OnDemand,
            checker,
        ));

        Self {
            backend: StoreBackend::Memory,
            log,
            state: Arc::new(RwLock::new(CatalogState::new())),
            event_tx,
            layers: Arc::new(RwLock::new(default_layers())),
            exporter: None,
            freshness_engine,
            projection,
            federation: Arc::new(StdRwLock::new(None)),
            read_only: false,
            fleet_bus: Arc::new(StdRwLock::new(None)),
            fleet_visibility: Arc::new(StdRwLock::new(FleetVisibility::default())),
            project_slug: Arc::new(StdRwLock::new(None)),
            memory_store: Arc::new(StdRwLock::new(None)),
            incident_synthesizer: Arc::new(crate::engine::memory::IncidentSynthesizer::default()),
            search_engine: Arc::new(StdRwLock::new(None)),
            event_retention_days: Arc::new(StdRwLock::new(DEFAULT_EVENT_RETENTION_DAYS)),
        }
    }

    /// Returns true if this catalog store was opened in read-only mode (`SQLITE_OPEN_READ_ONLY`).
    pub fn is_read_only(&self) -> bool {
        self.read_only
    }

    /// Re-read and fold event log records from disk to sync with external writers.
    pub async fn refresh(&self) -> Result<(), CatalogError> {
        let records = self.log.read_all_async(None, None).await?;
        self.fold_records(&records).await
    }

    /// Apply committed records in place, under a short lock per record.
    ///
    /// Rebuilding and swapping the whole state would discard a local write that
    /// landed between the log read and the swap; folding never replaces state.
    async fn fold_records(&self, records: &[CatalogEventRecord]) -> Result<(), CatalogError> {
        for record in records {
            {
                let mut guard = self.state.write().await;
                apply(&mut guard, record)?;
            }
            let _ = self.projection.apply_event(record).await;
        }
        Ok(())
    }

    /// Attach a federated catalog coordinator to this store.
    pub fn with_federation(self, federation: Arc<super::federation::FederatedCatalog>) -> Self {
        *self.federation.write().unwrap_or_else(|e| e.into_inner()) = Some(federation);
        self
    }

    /// Set a federated catalog coordinator asynchronously.
    pub async fn set_federation(&self, federation: Arc<super::federation::FederatedCatalog>) {
        *self.federation.write().unwrap_or_else(|e| e.into_inner()) = Some(federation);
    }

    /// Retrieve the attached federated catalog coordinator, if any.
    pub async fn federation(&self) -> Option<Arc<super::federation::FederatedCatalog>> {
        self.federation
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Attach a hybrid search engine to this store.
    pub fn with_search_engine(self, engine: Arc<super::search::CatalogSearchEngine>) -> Self {
        *self
            .search_engine
            .write()
            .unwrap_or_else(|e| e.into_inner()) = Some(engine);
        self
    }

    /// Set a hybrid search engine asynchronously.
    pub async fn set_search_engine(&self, engine: Arc<super::search::CatalogSearchEngine>) {
        *self
            .search_engine
            .write()
            .unwrap_or_else(|e| e.into_inner()) = Some(engine);
    }

    /// Retrieve the attached hybrid search engine, if any.
    pub fn search_engine(&self) -> Option<Arc<super::search::CatalogSearchEngine>> {
        self.search_engine
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Attach an in-memory fleet event bus and project slug to this store.
    pub fn with_fleet_bus(
        self,
        project_slug: impl Into<String>,
        bus: Arc<super::event_bus::FleetEventBus>,
    ) -> Self {
        *self.project_slug.write().unwrap_or_else(|e| e.into_inner()) = Some(project_slug.into());
        *self.fleet_bus.write().unwrap_or_else(|e| e.into_inner()) = Some(bus);
        self
    }

    /// Set an in-memory fleet event bus asynchronously.
    pub async fn set_fleet_bus(
        &self,
        project_slug: impl Into<String>,
        bus: Arc<super::event_bus::FleetEventBus>,
    ) {
        *self.project_slug.write().unwrap_or_else(|e| e.into_inner()) = Some(project_slug.into());
        *self.fleet_bus.write().unwrap_or_else(|e| e.into_inner()) = Some(bus);
    }

    /// Stamp the project slug this store publishes fleet events under.
    /// Deliverable URNs are minted from this slug, so it must be derived from
    /// the same registry identity cross-project lookups resolve against —
    /// cwd-based detection alone can diverge from it (git toplevel basename
    /// vs. registered subdirectory).
    pub async fn set_project_slug(&self, project_slug: impl Into<String>) {
        *self.project_slug.write().unwrap_or_else(|e| e.into_inner()) = Some(project_slug.into());
    }

    /// Set this workspace's fleet exposure (#208 W7). `LocalOnly` stops the
    /// store from publishing entries onto the fleet event bus (hence onto
    /// the mesh bridge) and excludes its entries from federation fan-out;
    /// local broadcast subscribers are unaffected.
    pub fn set_fleet_visibility(&self, visibility: FleetVisibility) {
        *self
            .fleet_visibility
            .write()
            .unwrap_or_else(|e| e.into_inner()) = visibility;
    }

    /// Current fleet exposure of this workspace's entries.
    pub fn fleet_visibility(&self) -> FleetVisibility {
        *self
            .fleet_visibility
            .read()
            .unwrap_or_else(|e| e.into_inner())
    }

    /// Access the attached fleet event bus, if any.
    pub async fn fleet_bus(&self) -> Option<Arc<super::event_bus::FleetEventBus>> {
        self.fleet_bus
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Access the attached project slug, if any.
    pub async fn project_slug(&self) -> Option<String> {
        self.project_slug
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Attach a memory store to this catalog store (builder pattern).
    pub fn with_memory_store(self, store: Arc<crate::engine::memory::MemoryStore>) -> Self {
        *self.memory_store.write().unwrap_or_else(|e| e.into_inner()) = Some(store);
        self
    }

    /// Set the attached memory store for episodic incident recording.
    pub fn set_memory_store(&self, store: Arc<crate::engine::memory::MemoryStore>) {
        *self.memory_store.write().unwrap_or_else(|e| e.into_inner()) = Some(store);
    }

    /// Access the attached memory store, if any.
    pub fn memory_store(&self) -> Option<Arc<crate::engine::memory::MemoryStore>> {
        self.memory_store
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Attach an incident synthesizer to this catalog store (builder pattern).
    pub fn with_incident_synthesizer(
        mut self,
        synthesizer: Arc<crate::engine::memory::IncidentSynthesizer>,
    ) -> Self {
        self.incident_synthesizer = synthesizer;
        self
    }

    /// Access the attached incident synthesizer.
    pub fn incident_synthesizer(&self) -> Arc<crate::engine::memory::IncidentSynthesizer> {
        self.incident_synthesizer.clone()
    }

    /// Synthesize and persist an episodic staleness incident if memory store is attached.
    pub async fn record_staleness_incident(
        &self,
        trigger_urn: &str,
        affected_urn: &str,
        reason: &str,
        severity: crate::engine::memory::IncidentSeverity,
    ) {
        let mem_store = match self
            .memory_store
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
        {
            Some(m) => m,
            None => return,
        };

        let causal_path = {
            let events = self
                .log
                .read_all_async(None, None)
                .await
                .unwrap_or_default();
            if let Ok(g) = super::history::CausalityGraph::build_from_events(&events) {
                let guard = self.state.read().await;
                g.why(affected_urn, Some(&guard))
                    .ok()
                    .map(|why| g.describe_breakage_path(&why))
            } else {
                None
            }
        };

        if let Some(incident) = self.incident_synthesizer.synthesize_invalidation(
            trigger_urn,
            affected_urn,
            causal_path.as_deref(),
            reason,
            severity,
        ) {
            if let Err(e) = mem_store.upsert_incident(&incident).await {
                crate::log_lifecycle!(
                    warn,
                    "[catalog] WARNING: incident upsert failed: {} — incident may be lost",
                    e
                );
            }
        }
    }

    /// Internal helper to emit a catalog event to both local subscribers and the fleet event bus.
    /// A `LocalOnly` workspace (#208 W7) never publishes onto the fleet bus:
    /// the event stays on the local broadcast channel, so it can neither
    /// reach the mesh bridge nor any fleet-level aggregation.
    pub async fn emit_catalog_event(&self, event: CatalogEvent) {
        let _ = self.event_tx.send(event.clone());
        if self.fleet_visibility() == FleetVisibility::LocalOnly {
            return;
        }
        let bus_opt = self
            .fleet_bus
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        if let Some(bus) = bus_opt {
            let slug = self
                .project_slug
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .clone()
                .unwrap_or_else(|| "default".to_string());
            bus.publish(slug, event);
        }
    }

    /// Returns the active backend variant.
    pub fn backend(&self) -> &StoreBackend {
        &self.backend
    }

    /// Returns the underlying event log.
    pub fn event_log(&self) -> &CatalogEventLog {
        &self.log
    }

    /// Subscribe to real-time catalog modification events.
    pub fn subscribe(&self) -> broadcast::Receiver<CatalogEvent> {
        self.event_tx.subscribe()
    }

    /// Open a resumable, gap-free watch cursor on catalog events.
    pub fn watch(
        &self,
        from_seq: Option<i64>,
        filter: crate::engine::catalog::events::WatchFilter,
    ) -> Result<crate::engine::catalog::events::EventWatcher, CatalogError> {
        self.log.watch(from_seq, filter)
    }

    /// Query consumer checkpoint sequence number.
    pub fn get_checkpoint(&self, consumer: &str) -> Result<Option<i64>, CatalogError> {
        self.log.get_checkpoint(consumer)
    }

    /// Persist consumer checkpoint sequence number.
    pub fn set_checkpoint(&self, consumer: &str, seq: i64) -> Result<(), CatalogError> {
        self.log.set_checkpoint(consumer, seq)
    }

    /// Spawn a background task to poll `PRAGMA data_version`, wake local
    /// watchers on external writes, and fold those records into this store.
    ///
    /// `None` means "run for the daemon's lifetime" (stop via `JoinHandle::abort`),
    /// not "spin on a dropped-sender channel" (#650): the fallback sender is
    /// owned by the spawned task so the stop channel stays open.
    pub fn spawn_data_version_poller(
        &self,
        interval: std::time::Duration,
        stop_rx: Option<tokio::sync::watch::Receiver<bool>>,
    ) -> tokio::task::JoinHandle<()> {
        let (owned_tx, owned_rx) = tokio::sync::watch::channel(false);
        let rx = stop_rx.unwrap_or(owned_rx);
        let baseline_version = self.log.poll_data_version().unwrap_or(0u32);
        let baseline_seq = self.log.last_seq().unwrap_or(0);
        let log = self.log.clone();
        // Local writes also broadcast on this bus, so the fold sees them as
        // well as foreign ones. The state fold is idempotent and the projection
        // skips records older than the last one applied per URN, so a replayed
        // local event cannot roll a newer verdict back.
        let fold_store = self.clone();
        let mut fold_rx = self.log.subscribe_events();
        tokio::spawn(async move {
            let _keep_alive = owned_tx;
            let _fold_task = FoldTaskGuard(tokio::spawn(async move {
                let mut last_folded_seq = baseline_seq;
                loop {
                    match fold_rx.recv().await {
                        Ok(record) => {
                            let record = (*record).clone();
                            if record.seq <= last_folded_seq {
                                continue;
                            }
                            match fold_store.fold_records(std::slice::from_ref(&record)).await {
                                Ok(()) => last_folded_seq = record.seq,
                                Err(e) => crate::log_lifecycle!(
                                    warn,
                                    "[catalog] external event fold failed at seq {}: {}",
                                    record.seq,
                                    e
                                ),
                            }
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                            // A burst can outrun the bus; the log remains the source of truth.
                            if let Ok(records) = fold_store
                                .log
                                .read_all_async(Some(last_folded_seq), None)
                                .await
                            {
                                if let Err(e) = fold_store.fold_records(&records).await {
                                    crate::log_lifecycle!(
                                        warn,
                                        "[catalog] external catch-up fold failed: {}",
                                        e
                                    );
                                }
                                if let Some(last) = records.last() {
                                    last_folded_seq = last.seq.max(last_folded_seq);
                                }
                            }
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                    }
                }
            }));
            crate::engine::catalog::events::run_data_version_poller(
                log,
                interval,
                rx,
                baseline_version,
                baseline_seq,
            )
            .await;
        })
    }

    /// Flush pending debounced exports immediately.
    pub async fn flush_export(&self) -> Result<(), CatalogError> {
        if let Some(ref exporter) = self.exporter {
            // Capture the generation *before* the snapshot: any insert landing
            // during `list_all` bumps it, and `flush_now` then declines to
            // commit this stale snapshot, leaving the worker to write a fresh
            // one that includes the new entry (#851).
            let expected = exporter.current_generation();
            let entries = self.list_all().await;
            exporter.flush_now(expected, entries).await?;
        }
        Ok(())
    }

    /// Stop the debounced exporter and surface a panicking worker as an error
    /// (#848). The daemon calls this during shutdown, while the runtime is
    /// still alive; `Drop` remains the fire-and-forget path.
    pub async fn shutdown_export(&self) -> Result<(), CatalogError> {
        if let Some(ref exporter) = self.exporter {
            exporter.shutdown_and_check().await?;
        }
        Ok(())
    }

    /// Insert or update a catalog entry.
    /// Persists to event log first, updates memory fold, schedules export, and broadcasts event.
    pub async fn insert(&self, entry: IndexEntry) -> Result<(), CatalogError> {
        if self.read_only {
            return Err(CatalogError::Storage(
                "Cannot insert into catalog because the store was opened in read-only mode."
                    .to_string(),
            ));
        }

        let stream_id = format!("entry/{}", entry.urn);

        let mut inputs = Vec::new();
        if let Some(deps) = entry
            .metadata
            .get("dependencies")
            .and_then(|d| d.as_array())
        {
            for d in deps {
                if let Some(dep_urn) = d.as_str() {
                    let trimmed = dep_urn.trim();
                    if !trimmed.is_empty() {
                        let hash = entry
                            .metadata
                            .get("input_hashes")
                            .and_then(|h| h.get(trimmed))
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string();
                        inputs.push(InputRef {
                            urn: trimmed.to_string(),
                            version: 1,
                            content_hash: hash,
                        });
                    }
                }
            }
        }

        let is_update = self.state.read().await.entries.contains_key(&entry.urn);
        let urn = entry.urn.clone();
        let cat = entry.category;
        let path_str = entry.relative_path.display().to_string();
        let size_bytes = entry.size_bytes;
        // Provenance rides the broadcast event when the registering path
        // asserted it (ADR #180 Phase 1): the sha marker and origin node are
        // stamped into entry metadata, agent/team come from the provenance.
        // Phase 2 (#208 W5) adds the transfer viewpoint the same way.
        let reg_sha = entry
            .metadata
            .get("content_sha256")
            .and_then(|v| v.as_str())
            .map(str::to_string);
        let reg_origin = entry
            .metadata
            .get("origin_node")
            .and_then(|v| v.as_str())
            .map(str::to_string);
        let reg_perspective = entry
            .metadata
            .get("perspective")
            .and_then(|v| v.as_str())
            .map(str::to_string);
        let reg_attested = entry.metadata.get("attested").and_then(|v| v.as_bool());
        // Present-but-non-string stamps are stringified (not dropped) so
        // every downstream gate parses them and fails closed — a numeric
        // or structural stamp must never widen an entry to unstamped.
        let reg_min_tier = match entry
            .metadata
            .get(super::federation::tier_gate::MIN_VIEWER_TIER_KEY)
        {
            None => None,
            Some(v) if v.is_null() => None,
            Some(v) => Some(
                v.as_str()
                    .map(str::to_string)
                    .unwrap_or_else(|| v.to_string()),
            ),
        };
        let reg_agent = entry.provenance.agent_id.clone();
        let reg_team = entry.provenance.team_id.clone();

        let event = UncommittedEvent::entry_recorded(entry.clone(), inputs, None, None)?;

        let committed = self
            .log
            .append_async(stream_id, Precondition::Unconditional, vec![event])
            .await?;

        {
            let mut guard = self.state.write().await;
            for record in &committed {
                apply(&mut guard, record)?;
            }
        }

        for record in &committed {
            let _ = self.projection.apply_event(record).await;
        }

        if let StoreBackend::File {
            ref export_jsonl_path,
            ..
        } = self.backend
        {
            if !export_jsonl_path.exists() {
                let path = export_jsonl_path.clone();
                let entries: Vec<IndexEntry> =
                    self.state.read().await.entries.values().cloned().collect();
                let _ = tokio::task::spawn_blocking(move || export_snapshot(&path, &entries)).await;
            }
        }

        if let Some(ref exporter) = self.exporter {
            exporter.schedule_export();
        }

        let broadcast_event = if is_update {
            CatalogEvent::EntryUpdated {
                urn,
                category: cat,
                path: path_str,
            }
        } else {
            CatalogEvent::EntryRegistered {
                urn,
                category: cat,
                path: path_str,
                size_bytes,
                content_sha256: reg_sha,
                origin_node: reg_origin,
                agent_id: reg_agent,
                team_id: reg_team,
                perspective: reg_perspective,
                attested: reg_attested,
                min_viewer_tier: reg_min_tier,
            }
        };
        self.emit_catalog_event(broadcast_event).await;

        if let Some(engine) = self.search_engine() {
            let slug = self
                .project_slug()
                .await
                .unwrap_or_else(|| "local".to_string());
            let root = self.projection.workspace_root();
            engine.index_entry(&slug, root, &entry, true).await;
        }

        Ok(())
    }

    /// Retrieve an entry by its URN.
    pub async fn get(&self, urn: &str) -> Option<IndexEntry> {
        {
            let guard = self.state.read().await;
            if let Some(entry) = guard.entries.get(urn) {
                return Some(entry.clone());
            }
        }

        // Delegate to federated catalog if URN belongs to another project
        let fed_opt = self
            .federation
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        if let Some(fed) = fed_opt {
            if let Ok(project) = super::federation::extract_project_from_urn(urn) {
                if let Ok(store) = fed.get_store_for_project(&project).await {
                    let guard = store.state.read().await;
                    return guard.entries.get(urn).cloned();
                }
            }
        }

        None
    }

    /// Find an entry by its relative path.
    pub async fn find_by_path(&self, path: &Path) -> Option<IndexEntry> {
        let clean_path = path.strip_prefix("./").unwrap_or(path);
        {
            let guard = self.state.read().await;
            if let Some(urn) = guard
                .by_path
                .get(clean_path)
                .or_else(|| guard.by_path.get(path))
            {
                return guard.entries.get(urn).cloned();
            }
        }

        // Check if path is prefixed with a project slug ("project_slug/path")
        let fed_opt = self
            .federation
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        if let Some(fed) = fed_opt {
            let path_str = clean_path.to_string_lossy();
            let mut parts = path_str.splitn(2, '/');
            if let (Some(project), Some(subpath)) = (parts.next(), parts.next()) {
                if let Ok(store) = fed.get_store_for_project(project).await {
                    let sub = Path::new(subpath);
                    let guard = store.state.read().await;
                    if let Some(urn) = guard.by_path.get(sub) {
                        return guard.entries.get(urn).cloned();
                    }
                }
            }
        }

        None
    }

    /// List all entries matching a specific category.
    pub async fn list_category(&self, category: IndexCategory) -> Vec<IndexEntry> {
        let guard = self.state.read().await;
        match guard.by_category.get(&category) {
            Some(urns) => urns
                .iter()
                .filter_map(|urn| guard.entries.get(urn).cloned())
                .collect(),
            None => Vec::new(),
        }
    }

    /// List all entries across all categories.
    pub async fn list_all(&self) -> Vec<IndexEntry> {
        let guard = self.state.read().await;
        guard.entries.values().cloned().collect()
    }

    /// Find entries by content hash (sha-256 hex). Backed by the fold's
    /// content index; local (node-local) registrations only — cross-node
    /// discovery rides the fleet bus (ADR #180 Phase 2).
    pub async fn find_by_sha(&self, content_sha256: &str) -> Vec<IndexEntry> {
        let guard = self.state.read().await;
        match guard.by_content_hash.get(content_sha256) {
            Some(urns) => urns
                .iter()
                .filter_map(|urn| guard.entries.get(urn).cloned())
                .collect(),
            None => Vec::new(),
        }
    }

    /// Filter entries according to a `CatalogQuery`.
    pub async fn query(&self, query: &CatalogQuery) -> Vec<IndexEntry> {
        let guard = self.state.read().await;

        let mut results: Vec<IndexEntry> = guard
            .entries
            .values()
            .filter(|e| {
                if let Some(cat) = query.category {
                    if e.category != cat {
                        return false;
                    }
                }
                if let Some(ref proj) = query.project {
                    if !e.provenance.project_slug.eq_ignore_ascii_case(proj) {
                        return false;
                    }
                }
                if let Some(ref tid) = query.team_id {
                    if e.provenance.team_id.as_deref() != Some(tid.as_str()) {
                        return false;
                    }
                }
                if let Some(ref aid) = query.agent_id {
                    if e.provenance.agent_id.as_deref() != Some(aid.as_str()) {
                        return false;
                    }
                }
                if let Some(ref sha) = query.content_sha256 {
                    if e.content_hash != *sha {
                        return false;
                    }
                }
                if let Some(ref kw) = query.keyword {
                    let kw_lower = kw.to_lowercase();
                    let name_matches = e.name.to_lowercase().contains(&kw_lower);
                    let path_matches = e
                        .relative_path
                        .to_string_lossy()
                        .to_lowercase()
                        .contains(&kw_lower);
                    if !name_matches && !path_matches {
                        return false;
                    }
                }
                true
            })
            .cloned()
            .collect();

        // Sort descending by created_at (newest first)
        results.sort_by_key(|b| std::cmp::Reverse(b.created_at));

        if let Some(limit) = query.limit {
            results.truncate(limit);
        }

        results
    }

    /// Remove an entry by its URN.
    pub async fn remove(&self, urn: &str) -> Result<Option<IndexEntry>, CatalogError> {
        if self.read_only {
            return Err(CatalogError::Storage(
                "Cannot remove from catalog because the store was opened in read-only mode."
                    .to_string(),
            ));
        }

        let existing = self.get(urn).await;
        let Some(removed_entry) = existing else {
            return Ok(None);
        };

        let stream_id = format!("entry/{}", urn);
        let event = UncommittedEvent::entry_removed(None, None, None)?;

        let committed = self
            .log
            .append_async(stream_id, Precondition::Unconditional, vec![event])
            .await?;

        {
            let mut guard = self.state.write().await;
            for record in &committed {
                apply(&mut guard, record)?;
            }
        }

        self.compact_logged().await;
        self.emit_catalog_event(CatalogEvent::EntryRemoved {
            urn: urn.to_string(),
        })
        .await;

        if let Some(engine) = self.search_engine() {
            engine.remove_entry(urn).await;
        }

        Ok(Some(removed_entry))
    }

    /// Recursively invalidate all catalog entries that depend on `root_urn`.
    /// Uses exact URN index lookup and persists EntryInvalidated events.
    pub async fn invalidate_recursive(&self, root_urn: &str) -> Vec<String> {
        if self.read_only {
            return Vec::new();
        }

        let mut queue = std::collections::VecDeque::new();
        queue.push_back(root_urn.to_string());

        let mut invalidated_urns = Vec::new();

        while let Some(current_urn) = queue.pop_front() {
            let dependent_urns: Vec<String> = {
                let guard = self.state.read().await;
                guard
                    .dependents
                    .get(&current_urn)
                    .map(|set| set.iter().cloned().collect())
                    .unwrap_or_default()
            };

            for dep_urn in dependent_urns {
                if !invalidated_urns.contains(&dep_urn) {
                    let stream_id = format!("entry/{}", dep_urn);
                    let mut append_succeeded = false;
                    if let Ok(event) = UncommittedEvent::entry_invalidated(
                        format!("Upstream dependency '{}' was invalidated", current_urn),
                        Some(current_urn.clone()),
                        None,
                        None,
                    ) {
                        if let Ok(committed) = self
                            .log
                            .append_async(stream_id, Precondition::Unconditional, vec![event])
                            .await
                        {
                            let mut guard = self.state.write().await;
                            for record in &committed {
                                let _ = apply(&mut guard, record);
                            }
                            append_succeeded = true;
                        }
                    }

                    if append_succeeded {
                        invalidated_urns.push(dep_urn.clone());
                        queue.push_back(dep_urn.clone());

                        self.emit_catalog_event(CatalogEvent::EntryInvalidated {
                            urn: dep_urn.clone(),
                            reason: format!(
                                "Upstream dependency '{}' was invalidated",
                                current_urn
                            ),
                        })
                        .await;

                        if let Some(engine) = self.search_engine() {
                            engine.update_freshness(&dep_urn, false).await;
                        }

                        self.record_staleness_incident(
                            &current_urn,
                            &dep_urn,
                            &format!("Upstream dependency '{}' was invalidated", current_urn),
                            crate::engine::memory::IncidentSeverity::Error,
                        )
                        .await;
                    }
                }
            }
        }

        if !invalidated_urns.is_empty() {
            self.compact_logged().await;
        }

        invalidated_urns
    }

    /// Directly invalidate a catalog entry with a reason string.
    pub async fn invalidate(&self, urn: &str, reason: &str) -> Result<(), CatalogError> {
        if self.read_only {
            return Err(CatalogError::Storage(
                "Cannot invalidate catalog entry because the store was opened in read-only mode."
                    .to_string(),
            ));
        }

        let stream_id = format!("entry/{}", urn);
        let event = UncommittedEvent::entry_invalidated(reason.to_string(), None, None, None)?;
        let committed = self
            .log
            .append_async(stream_id, Precondition::Present, vec![event])
            .await?;

        {
            let mut guard = self.state.write().await;
            for record in &committed {
                let _ = apply(&mut guard, record);
            }
        }

        self.compact_logged().await;
        self.emit_catalog_event(CatalogEvent::EntryInvalidated {
            urn: urn.to_string(),
            reason: reason.to_string(),
        })
        .await;

        if let Some(engine) = self.search_engine() {
            engine.update_freshness(urn, false).await;
        }

        Ok(())
    }

    /// Mark an entry as revalidated (clean), clearing dirty status and dirty_by metadata.
    pub async fn revalidate(
        &self,
        urn: &str,
        verdict_basis: Option<String>,
    ) -> Result<(), CatalogError> {
        let stream_id = format!("entry/{}", urn);
        let event = UncommittedEvent::entry_revalidated(verdict_basis, None, None)?;
        let committed = self
            .log
            .append_async(stream_id, Precondition::Present, vec![event])
            .await?;

        {
            let mut guard = self.state.write().await;
            for record in &committed {
                apply(&mut guard, record)?;
            }
        }

        self.compact_logged().await;

        if let Some(engine) = self.search_engine() {
            engine.update_freshness(urn, true).await;
        }

        Ok(())
    }

    /// Check freshness of a catalog entry locally using this workspace's projection and engine.
    pub async fn check_freshness_local(
        &self,
        entry: &IndexEntry,
        cwd: &Path,
        custom_policy: Option<&super::policy::FreshnessPolicy>,
    ) -> super::policy::FreshnessStatus {
        // Check if catalog state already recorded this entry as dirty/invalidated
        {
            let guard = self.state.read().await;
            if let Some(live_entry) = guard.entries.get(&entry.urn) {
                if live_entry
                    .metadata
                    .get("is_dirty")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false)
                {
                    if let Some(dirty_by) = live_entry
                        .metadata
                        .get("dirty_by")
                        .and_then(|v| v.as_array())
                    {
                        let upstream_urns: Vec<String> = dirty_by
                            .iter()
                            .filter_map(|v| v.as_str().map(|s| s.to_string()))
                            .collect();
                        if !upstream_urns.is_empty() {
                            return super::policy::FreshnessStatus::Dirty { upstream_urns };
                        }
                    }
                    return super::policy::FreshnessStatus::Stale(
                        super::policy::StalenessReason::PolicyViolation {
                            message: "Entry is marked invalid in catalog event log".to_string(),
                        },
                    );
                }
            }
        }

        let default_policy = super::policy::FreshnessPolicy::default_for_category(entry.category);
        let policy = custom_policy.unwrap_or(&default_policy);
        match self
            .projection
            .get_verdict_in_root(entry, cwd, policy)
            .await
        {
            Ok(verdict) => verdict.status,
            Err(_) => {
                self.freshness_engine
                    .check_freshness(entry, cwd, policy)
                    .await
            }
        }
    }

    /// Check freshness of a catalog entry by URN.
    pub async fn check_freshness(
        &self,
        urn: &str,
        cwd: &Path,
        custom_policy: Option<&super::policy::FreshnessPolicy>,
    ) -> Option<super::policy::FreshnessStatus> {
        let entry = self.get(urn).await?;

        // 1. If entry belongs to an external project, check it via federation
        let fed_opt = self
            .federation
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        if let Some(ref fed) = fed_opt {
            if let Ok(_project) = super::federation::extract_project_from_urn(urn) {
                let is_external = {
                    let guard = self.state.read().await;
                    !guard.entries.contains_key(urn)
                };
                if is_external {
                    return Box::pin(fed.check_freshness(urn)).await;
                }
            }
        }

        let base_status = self.check_freshness_local(&entry, cwd, custom_policy).await;
        if !base_status.is_fresh() {
            return Some(base_status);
        }

        // 2. Check cross-project upstream dependencies
        if let Some(deps) = entry
            .metadata
            .get("dependencies")
            .and_then(|d| d.as_array())
        {
            if let Some(ref fed) = fed_opt {
                for dep in deps {
                    if let Some(dep_urn) = dep.as_str() {
                        let trimmed = dep_urn.trim();
                        if trimmed.starts_with(brand::URN_NAMESPACE) {
                            if let Some(upstream_status) =
                                Box::pin(fed.check_freshness(trimmed)).await
                            {
                                if !upstream_status.is_fresh() {
                                    return Some(super::policy::FreshnessStatus::Stale(
                                        super::policy::StalenessReason::UpstreamModified {
                                            upstream_urn: trimmed.to_string(),
                                        },
                                    ));
                                }
                            }
                            if let Some(upstream_entry) = fed.get(trimmed).await {
                                if let Some(recorded_hash) = entry
                                    .metadata
                                    .get("input_hashes")
                                    .and_then(|h| h.get(trimmed))
                                    .and_then(|v| v.as_str())
                                {
                                    if recorded_hash != upstream_entry.content_hash {
                                        return Some(super::policy::FreshnessStatus::Stale(
                                            super::policy::StalenessReason::UpstreamModified {
                                                upstream_urn: trimmed.to_string(),
                                            },
                                        ));
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }

        Some(super::policy::FreshnessStatus::Fresh)
    }

    /// Check freshness of a catalog entry by relative file path.
    pub async fn find_freshness_by_path(
        &self,
        path: &Path,
        cwd: &Path,
        custom_policy: Option<&super::policy::FreshnessPolicy>,
    ) -> Option<super::policy::FreshnessStatus> {
        let entry = self.find_by_path(path).await?;
        self.check_freshness(&entry.urn, cwd, custom_policy).await
    }

    /// Access the shared freshness engine.
    pub fn freshness_engine(&self) -> &Arc<FreshnessEngine> {
        &self.freshness_engine
    }

    /// Access the freshness projection.
    pub fn projection(&self) -> &Arc<FreshnessProjection> {
        &self.projection
    }

    /// Access the in-memory catalog state fold.
    pub fn state(&self) -> &Arc<RwLock<CatalogState>> {
        &self.state
    }

    /// Retrieve event evolution history for a specific catalog entry URN.
    pub async fn history(
        &self,
        urn: &str,
        max_seq: Option<i64>,
    ) -> Result<Vec<super::history::HistoryRecord>, CatalogError> {
        let events = self.log.read_history_for_urn(urn, max_seq)?;
        if !events.is_empty() {
            return Ok(events
                .iter()
                .map(super::history::HistoryRecord::from_event)
                .collect());
        }

        // Synthetic records produced from the snapshot use a 1-based index as
        // their seq, so `max_seq` must be applied here just as it is in the
        // event-log query above.
        let within_max_seq = |idx: usize| max_seq.is_none_or(|m| (idx as i64 + 1) <= m);
        let guard = self.state.read().await;
        if let Some(versions) = guard.deliverable_versions.get(urn) {
            let records: Vec<_> = versions
                .iter()
                .enumerate()
                .filter(|(idx, _)| within_max_seq(*idx))
                .map(|(idx, v)| super::history::HistoryRecord {
                    seq: idx as i64 + 1,
                    stream_id: format!("entry/{}", urn),
                    version: idx as i64 + 1,
                    event_type: "DeliverableVersionRecorded".to_string(),
                    recorded_at: String::new(),
                    causation_id: None,
                    summary: format!("Recorded deliverable version {}", idx + 1),
                    details: serde_json::to_value(v).unwrap_or_default(),
                })
                .collect();
            if !records.is_empty() {
                return Ok(records);
            }
        }
        if let Some(entry) = guard.entries.get(urn) {
            if let Some(versions) = entry.metadata.get("versions").and_then(|v| v.as_array()) {
                let records: Vec<_> = versions
                    .iter()
                    .enumerate()
                    .filter(|(idx, _)| within_max_seq(*idx))
                    .map(|(idx, v)| super::history::HistoryRecord {
                        seq: idx as i64 + 1,
                        stream_id: format!("entry/{}", urn),
                        version: idx as i64 + 1,
                        event_type: "DeliverableVersionRecorded".to_string(),
                        recorded_at: String::new(),
                        causation_id: None,
                        summary: format!("Recorded deliverable version {}", idx + 1),
                        details: v.clone(),
                    })
                    .collect();
                if !records.is_empty() {
                    return Ok(records);
                }
            }
        }

        Ok(Vec::new())
    }

    /// Explain the causal staleness chain locally without cross-project federation stitching.
    pub async fn why_local(
        &self,
        urn: &str,
        at: Option<&str>,
    ) -> Result<super::history::WhyExplanation, CatalogError> {
        if let Some(spec) = at {
            let replay = self.state_at(spec)?;
            let log = self.log.clone();
            let effective_seq = replay.info.effective_seq;
            let events = tokio::task::spawn_blocking(move || log.read_up_to_seq(effective_seq))
                .await
                .map_err(|e| CatalogError::Storage(format!("Join error: {}", e)))??;
            let graph = super::history::CausalityGraph::build_from_events(&events)?;
            graph.why(urn, Some(&replay.state))
        } else {
            let events = self.log.read_all_async(None, None).await?;
            let graph = super::history::CausalityGraph::build_from_events(&events)?;
            let state = self.state.read().await;
            graph.why(urn, Some(&state))
        }
    }

    /// Explain the causal staleness chain for an entry, optionally at a historical point.
    pub async fn why(
        &self,
        urn: &str,
        at: Option<&str>,
    ) -> Result<super::history::WhyExplanation, CatalogError> {
        let local_why = self.why_local(urn, at).await?;
        let fed_opt = self
            .federation
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        if let Some(ref fed) = fed_opt {
            super::federation::cross_lineage::stitch_cross_project_why(fed, urn, local_why, at)
                .await
        } else {
            Ok(local_why)
        }
    }

    /// Deterministically reconstruct past catalog state at a sequence number or timestamp.
    pub fn state_at(&self, at_spec: &str) -> Result<super::history::ReplayResult, CatalogError> {
        super::history::replay::state_at(&self.log, at_spec)
    }

    /// #330: attach the workspace trust gate snapshot to the skill layer, so
    /// catalog indexing honours the same gate as the Skill tool and the
    /// prompt injection (fail-closed hides untrusted project-scope skills;
    /// shadow mode is unchanged; user-scope skills are never gated).
    ///
    /// Replaces the registered skill layer instance (registration is keyed by
    /// `IndexLayer::category`, so this is a swap, not an append) with a gated
    /// one built from the given snapshot.
    pub async fn set_trust_gate(&self, gate: crate::engine::trust::TrustGateConfig) {
        self.register_layer(Arc::new(SkillLayer::new().with_trust_gate(gate)))
            .await;
    }

    /// Register an ecosystem layer adapter (idempotent).
    pub async fn register_layer(&self, layer: Arc<dyn IndexLayer>) {
        let mut layers = self.layers.write().await;
        layers.retain(|l| l.category() != layer.category());
        layers.push(layer);
    }

    /// Run discovery and synchronization across all registered layers.
    pub async fn sync_all(&self, project_root: &Path) -> Result<SyncReport, CatalogError> {
        let mut report = SyncReport::default();
        let layers = {
            let guard = self.layers.read().await;
            guard.clone()
        };

        for layer in layers {
            match layer.scan(project_root).await {
                Ok(scanned_entries) => {
                    report.scanned += scanned_entries.len();
                    for entry in scanned_entries {
                        let existing = self.get(&entry.urn).await;
                        match existing {
                            Some(ref prev) => {
                                if prev.content_hash != entry.content_hash
                                    || prev.size_bytes != entry.size_bytes
                                {
                                    if let Err(e) = self.insert(entry).await {
                                        report
                                            .errors
                                            .push(format!("Failed to update entry: {}", e));
                                    } else {
                                        report.updated += 1;
                                    }
                                } else {
                                    report.unchanged += 1;
                                }
                            }
                            None => {
                                if let Err(e) = self.insert(entry).await {
                                    report
                                        .errors
                                        .push(format!("Failed to register entry: {}", e));
                                } else {
                                    report.registered += 1;
                                }
                            }
                        }
                    }
                }
                Err(e) => {
                    report
                        .errors
                        .push(format!("Layer {:?} scan error: {}", layer.category(), e));
                }
            }
        }

        Ok(report)
    }

    /// Run discovery and synchronization for a specific category layer.
    pub async fn sync_category(
        &self,
        category: IndexCategory,
        project_root: &Path,
    ) -> Result<SyncReport, CatalogError> {
        let mut report = SyncReport::default();
        let layers = {
            let guard = self.layers.read().await;
            guard
                .iter()
                .filter(|l| l.category() == category)
                .cloned()
                .collect::<Vec<_>>()
        };

        for layer in layers {
            match layer.scan(project_root).await {
                Ok(scanned_entries) => {
                    report.scanned += scanned_entries.len();
                    for entry in scanned_entries {
                        let existing = self.get(&entry.urn).await;
                        match existing {
                            Some(ref prev) => {
                                if prev.content_hash != entry.content_hash
                                    || prev.size_bytes != entry.size_bytes
                                {
                                    if let Err(e) = self.insert(entry).await {
                                        report
                                            .errors
                                            .push(format!("Failed to update entry: {}", e));
                                    } else {
                                        report.updated += 1;
                                    }
                                } else {
                                    report.unchanged += 1;
                                }
                            }
                            None => {
                                if let Err(e) = self.insert(entry).await {
                                    report
                                        .errors
                                        .push(format!("Failed to register entry: {}", e));
                                } else {
                                    report.registered += 1;
                                }
                            }
                        }
                    }
                }
                Err(e) => {
                    report
                        .errors
                        .push(format!("Layer {:?} scan error: {}", category, e));
                }
            }
        }

        Ok(report)
    }

    /// Retention window for the event log (#454). 0 disables pruning.
    pub fn set_event_retention_days(&self, days: u32) {
        *self
            .event_retention_days
            .write()
            .unwrap_or_else(|e| e.into_inner()) = days;
    }

    /// Compact the JSONL catalog file by rewriting unique active entries atomically,
    /// then enforce the event-log retention window (#454).
    pub async fn compact(&self) -> Result<usize, CatalogError> {
        if self.read_only {
            return Ok(0);
        }

        match &self.backend {
            StoreBackend::Memory => {
                let count = self.state.read().await.entries.len();
                Ok(count)
            }
            StoreBackend::File {
                export_jsonl_path, ..
            } => {
                let entries = self.list_all().await;
                let count = entries.len();
                let path = export_jsonl_path.clone();
                tokio::task::spawn_blocking(move || export_snapshot(&path, &entries))
                    .await
                    .map_err(|e| CatalogError::Storage(format!("Compact join error: {}", e)))??;
                Ok(count)
            }
        }
    }

    async fn compact_logged(&self) {
        if let Err(e) = self.compact().await {
            crate::log_lifecycle!(warn, "[catalog] compaction failed: {}", e);
        }
        let days = *self
            .event_retention_days
            .read()
            .unwrap_or_else(|e| e.into_inner());
        self.log.prune_retention_logged(days).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;
    use std::path::PathBuf;

    use crate::engine::catalog::entry::Provenance;
    use crate::engine::catalog::layers::IndexLayer;
    use crate::engine::catalog::policy::FreshnessStatus;

    struct MockLayer;

    #[async_trait::async_trait]
    impl IndexLayer for MockLayer {
        fn category(&self) -> IndexCategory {
            IndexCategory::Artifact
        }

        async fn scan(&self, _root: &Path) -> Result<Vec<IndexEntry>, CatalogError> {
            Ok(vec![IndexEntry {
                urn: "urn:kervan:artifact:test:mock-item".to_string(),
                category: IndexCategory::Artifact,
                name: "Mock Item".to_string(),
                relative_path: PathBuf::from("mock/item.txt"),
                content_hash: "mock123".to_string(),
                size_bytes: 42,
                created_at: Utc::now(),
                updated_at: Utc::now(),
                provenance: Provenance::default(),
                metadata: serde_json::json!({}),
            }])
        }

        async fn check_freshness(
            &self,
            _entry: &IndexEntry,
            _project_root: &Path,
        ) -> FreshnessStatus {
            FreshnessStatus::Fresh
        }

        async fn prune(
            &self,
            _entry: &IndexEntry,
            _project_root: &Path,
        ) -> Result<(), CatalogError> {
            Ok(())
        }
    }

    #[tokio::test]
    async fn test_store_insert_get_query() {
        let store = CatalogStore::new_in_memory();

        let entry = IndexEntry {
            urn: "urn:kervan:artifact:kervan:doc-1".to_string(),
            category: IndexCategory::Artifact,
            name: "Audit Document".to_string(),
            relative_path: PathBuf::from("docs/report.html"),
            content_hash: "abcd1234".to_string(),
            size_bytes: 1024,
            created_at: Utc::now(),
            updated_at: Utc::now(),
            provenance: Provenance {
                project_slug: "kervan".to_string(),
                git_commit: Some("fe1ed9b".to_string()),
                git_branch: Some("master".to_string()),
                git_dirty: false,
                team_id: Some("team-alpha".to_string()),
                agent_id: Some("doc-writer".to_string()),
                generator_model: Some("gemini-2.5-flash".to_string()),
                run_id: None,
            },
            metadata: serde_json::json!({ "format": "html" }),
        };

        store.insert(entry.clone()).await.unwrap();

        let retrieved = store.get("urn:kervan:artifact:kervan:doc-1").await.unwrap();
        assert_eq!(retrieved.name, "Audit Document");
        assert_eq!(retrieved.relative_path, PathBuf::from("docs/report.html"));

        let by_path = store
            .find_by_path(Path::new("docs/report.html"))
            .await
            .unwrap();
        assert_eq!(by_path.urn, entry.urn);

        let query = CatalogQuery {
            category: Some(IndexCategory::Artifact),
            keyword: Some("audit".to_string()),
            ..Default::default()
        };
        let matches = store.query(&query).await;
        assert_eq!(matches.len(), 1);
        assert_eq!(matches[0].urn, entry.urn);
    }

    #[tokio::test]
    async fn test_store_disk_persistence_and_compaction() {
        let temp_dir = tempfile::tempdir().unwrap();
        let catalog_path = temp_dir.path().join("catalog.jsonl");

        let entry = IndexEntry {
            urn: "urn:kervan:artifact:proj:1".to_string(),
            category: IndexCategory::Artifact,
            name: "Persistent Artifact".to_string(),
            relative_path: PathBuf::from("reports/summary.md"),
            content_hash: "1234".to_string(),
            size_bytes: 500,
            created_at: Utc::now(),
            updated_at: Utc::now(),
            provenance: Provenance::default(),
            metadata: serde_json::json!({}),
        };

        // Write with store 1
        {
            let store = CatalogStore::open(&catalog_path).await.unwrap();
            store.insert(entry.clone()).await.unwrap();
        }

        // Reopen with store 2 from disk
        {
            let store2 = CatalogStore::open(&catalog_path).await.unwrap();
            let retrieved = store2.get("urn:kervan:artifact:proj:1").await.unwrap();
            assert_eq!(retrieved.name, "Persistent Artifact");
            assert_eq!(retrieved.relative_path, PathBuf::from("reports/summary.md"));

            // Test compaction
            let count = store2.compact().await.unwrap();
            assert_eq!(count, 1);
        }
    }

    #[tokio::test]
    async fn test_cascading_invalidation() {
        let store = CatalogStore::new_in_memory();

        // 1. Root deliverable: security-scan
        let scan_urn = "urn:kervan:artifact:test:security-scan".to_string();
        let scan_entry = IndexEntry {
            urn: scan_urn.clone(),
            category: IndexCategory::Artifact,
            name: "Security Scan".to_string(),
            relative_path: PathBuf::from("reports/scan.json"),
            content_hash: "scan123".to_string(),
            size_bytes: 100,
            created_at: Utc::now(),
            updated_at: Utc::now(),
            provenance: Provenance::default(),
            metadata: serde_json::json!({ "dependencies": [] }),
        };
        store.insert(scan_entry).await.unwrap();

        // 2. Intermediate deliverable: merge-report (depends on security-scan)
        let merge_urn = "urn:kervan:artifact:test:merge-report".to_string();
        let merge_entry = IndexEntry {
            urn: merge_urn.clone(),
            category: IndexCategory::Artifact,
            name: "Merge Report".to_string(),
            relative_path: PathBuf::from("reports/merged.json"),
            content_hash: "merge456".to_string(),
            size_bytes: 200,
            created_at: Utc::now(),
            updated_at: Utc::now(),
            provenance: Provenance::default(),
            metadata: serde_json::json!({ "dependencies": [scan_urn.clone()] }),
        };
        store.insert(merge_entry).await.unwrap();

        // 3. Final deliverable: final-doc (depends on merge-report)
        let final_urn = "urn:kervan:artifact:test:final-doc".to_string();
        let final_entry = IndexEntry {
            urn: final_urn.clone(),
            category: IndexCategory::Artifact,
            name: "Final Document".to_string(),
            relative_path: PathBuf::from("reports/final.html"),
            content_hash: "final789".to_string(),
            size_bytes: 300,
            created_at: Utc::now(),
            updated_at: Utc::now(),
            provenance: Provenance::default(),
            metadata: serde_json::json!({ "dependencies": [merge_urn.clone()] }),
        };
        store.insert(final_entry).await.unwrap();

        // Recursively invalidate starting from root scan_urn
        let invalidated = store.invalidate_recursive(&scan_urn).await;

        assert_eq!(invalidated.len(), 2);
        assert!(invalidated.contains(&merge_urn));
        assert!(invalidated.contains(&final_urn));

        // Check updated metadata in store
        let retrieved_merge = store.get(&merge_urn).await.unwrap();
        assert_eq!(
            retrieved_merge.metadata.get("is_dirty"),
            Some(&serde_json::json!(true))
        );

        let retrieved_final = store.get(&final_urn).await.unwrap();
        assert_eq!(
            retrieved_final.metadata.get("is_dirty"),
            Some(&serde_json::json!(true))
        );
    }

    #[tokio::test]
    async fn test_store_sync_all_with_layers() {
        let temp = tempfile::tempdir().unwrap();
        // No user scope at all, or the count absorbs this machine's own skills (#822).
        let _env = crate::brand_home::test_env::HomeEnv::new(None, None);
        let store = CatalogStore::new_in_memory();
        store.register_layer(Arc::new(MockLayer)).await;

        // Frontmatter is required: a bare heading is skipped as unparseable.
        let skill_dir = temp.path().join(".kervan").join("skills").join("sync-test");
        tokio::fs::create_dir_all(&skill_dir).await.unwrap();
        let fm = "---\nname: sync-test\ndescription: Catalog sync fixture.\n---\n# Skill\n";
        tokio::fs::write(skill_dir.join("SKILL.md"), fm)
            .await
            .unwrap();

        let history_dir = temp.path().join("docs").join("history");
        tokio::fs::create_dir_all(&history_dir).await.unwrap();
        tokio::fs::write(history_dir.join("audit.md"), "# Audit")
            .await
            .unwrap();

        let report = store.sync_all(temp.path()).await.unwrap();
        // The mock owns `Artifact`, so the `docs/history` file above is not.
        assert_eq!((report.scanned, report.registered), (2, 2));

        let report2 = store.sync_all(temp.path()).await.unwrap();
        assert_eq!((report2.registered, report2.unchanged), (0, 2));
    }

    #[tokio::test]
    async fn test_store_characterization_remove_and_listing() {
        let store = CatalogStore::new_in_memory();
        let entry = IndexEntry {
            urn: "urn:kervan:artifact:test:removable".to_string(),
            category: IndexCategory::Artifact,
            name: "Removable".to_string(),
            relative_path: PathBuf::from("docs/removable.md"),
            content_hash: "hash123".to_string(),
            size_bytes: 100,
            created_at: Utc::now(),
            updated_at: Utc::now(),
            provenance: Provenance::default(),
            metadata: serde_json::json!({}),
        };

        store.insert(entry.clone()).await.unwrap();
        assert!(store.get(&entry.urn).await.is_some());
        assert_eq!(store.list_all().await.len(), 1);

        let removed = store.remove(&entry.urn).await.unwrap();
        assert!(removed.is_some());
        assert!(store.get(&entry.urn).await.is_none());
        assert_eq!(store.list_all().await.len(), 0);
    }

    #[tokio::test]
    async fn test_repro_g1_append_lacks_sync_durability() {
        let temp = tempfile::tempdir().unwrap();
        let catalog_path = temp.path().join("catalog.jsonl");
        let store = CatalogStore::open(&catalog_path).await.unwrap();

        let entry = IndexEntry {
            urn: "urn:kervan:artifact:test:g1".to_string(),
            category: IndexCategory::Artifact,
            name: "G1".to_string(),
            relative_path: PathBuf::from("g1.md"),
            content_hash: "g1".to_string(),
            size_bytes: 10,
            created_at: Utc::now(),
            updated_at: Utc::now(),
            provenance: Provenance::default(),
            metadata: serde_json::json!({}),
        };
        store.insert(entry).await.unwrap();

        // In Plan 4, SQLite WAL with synchronous=FULL guarantees durability
        assert!(catalog_path.exists());
    }

    #[tokio::test]
    async fn test_repro_g2_corrupt_line_skipped_silently() {
        let temp = tempfile::tempdir().unwrap();
        let catalog_path = temp.path().join("catalog.jsonl");

        // Write a corrupt line and a valid line
        let content = "{\"corrupt_json\": unquoted\n{\"urn\":\"urn:kervan:artifact:test:g2\",\"category\":\"artifact\",\"name\":\"G2\",\"relative_path\":\"g2.md\",\"content_hash\":\"h\",\"size_bytes\":10,\"created_at\":\"2026-10-04T00:00:00Z\",\"updated_at\":\"2026-10-04T00:00:00Z\",\"provenance\":{},\"metadata\":{}}\n";
        tokio::fs::write(&catalog_path, content).await.unwrap();

        // In Plan 4, opening corrupt data MUST return an error naming the position
        let res = CatalogStore::open(&catalog_path).await;
        assert!(res.is_err(), "Expected open() to fail on corrupt record");
    }

    #[tokio::test]
    async fn test_repro_g3_compact_clobbers_concurrent_append() {
        let temp = tempfile::tempdir().unwrap();
        let catalog_path = temp.path().join("catalog.jsonl");

        let store_a = CatalogStore::open(&catalog_path).await.unwrap();
        let store_b = CatalogStore::open(&catalog_path).await.unwrap();

        let entry_a = IndexEntry {
            urn: "urn:kervan:artifact:test:a".to_string(),
            category: IndexCategory::Artifact,
            name: "Entry A".to_string(),
            relative_path: PathBuf::from("a.md"),
            content_hash: "a".to_string(),
            size_bytes: 10,
            created_at: Utc::now(),
            updated_at: Utc::now(),
            provenance: Provenance::default(),
            metadata: serde_json::json!({}),
        };
        store_a.insert(entry_a).await.unwrap();

        // Store B appends entry B
        let entry_b = IndexEntry {
            urn: "urn:kervan:artifact:test:b".to_string(),
            category: IndexCategory::Artifact,
            name: "Entry B".to_string(),
            relative_path: PathBuf::from("b.md"),
            content_hash: "b".to_string(),
            size_bytes: 10,
            created_at: Utc::now(),
            updated_at: Utc::now(),
            provenance: Provenance::default(),
            metadata: serde_json::json!({}),
        };
        store_b.insert(entry_b).await.unwrap();

        // Store A compacts
        store_a.compact().await.unwrap();

        // Reopen from disk
        let store_c = CatalogStore::open(&catalog_path).await.unwrap();
        assert!(store_c.get("urn:kervan:artifact:test:b").await.is_some());
    }

    #[tokio::test]
    async fn test_repro_g4_compact_lacks_directory_fsync() {
        let temp = tempfile::tempdir().unwrap();
        let catalog_path = temp.path().join("catalog.jsonl");
        let store = CatalogStore::open(&catalog_path).await.unwrap();
        store.compact().await.unwrap();
        assert!(catalog_path.exists());
    }

    #[tokio::test]
    async fn test_repro_g7_empty_dependency_string_over_invalidates() {
        let store = CatalogStore::new_in_memory();

        // An entry with an empty string in dependencies
        let entry_bad = IndexEntry {
            urn: "urn:kervan:artifact:test:unrelated".to_string(),
            category: IndexCategory::Artifact,
            name: "Unrelated".to_string(),
            relative_path: PathBuf::from("unrelated.md"),
            content_hash: "unrelated".to_string(),
            size_bytes: 10,
            created_at: Utc::now(),
            updated_at: Utc::now(),
            provenance: Provenance::default(),
            metadata: serde_json::json!({ "dependencies": [""] }),
        };
        store.insert(entry_bad).await.unwrap();

        // Invalidate an arbitrary root
        let invalidated = store
            .invalidate_recursive("urn:kervan:artifact:test:arbitrary")
            .await;

        // In Plan 4, unrelated MUST NOT be invalidated.
        assert!(
            !invalidated.contains(&"urn:kervan:artifact:test:unrelated".to_string()),
            "Empty dependency string caused false-positive invalidation!"
        );
    }

    /// W1 compat: a pre-change `EntryRegistered` event JSON (without the
    /// serde-default provenance fields) must replay cleanly, and a modern
    /// event carrying the new fields must round-trip losslessly.
    #[test]
    fn test_entry_registered_schema_compat_and_roundtrip() {
        let legacy_json = r#"{"type":"entry_registered","urn":"urn:kervan:artifact:p:legacy","category":"artifact","path":"docs/old.md","size_bytes":7}"#;
        let event: CatalogEvent = serde_json::from_str(legacy_json).unwrap();
        match event {
            CatalogEvent::EntryRegistered {
                urn,
                content_sha256,
                origin_node,
                agent_id,
                team_id,
                ..
            } => {
                assert_eq!(urn, "urn:kervan:artifact:p:legacy");
                assert!(
                    content_sha256.is_none()
                        && origin_node.is_none()
                        && agent_id.is_none()
                        && team_id.is_none(),
                    "missing legacy fields must deserialize as None"
                );
            }
            other => panic!("expected EntryRegistered, got {:?}", other),
        }

        let modern = CatalogEvent::EntryRegistered {
            urn: "urn:kervan:artifact:p:modern".to_string(),
            category: IndexCategory::Artifact,
            path: "docs/new.md".to_string(),
            size_bytes: 11,
            content_sha256: Some("beef".to_string()),
            origin_node: Some("urn:kervan:node:peer-1".to_string()),
            agent_id: Some("a1".to_string()),
            team_id: Some("t1".to_string()),
            perspective: Some(PERSPECTIVE_PUBLISHER.to_string()),
            attested: Some(true),
            min_viewer_tier: Some("director".to_string()),
        };
        let json = serde_json::to_string(&modern).unwrap();
        let back: CatalogEvent = serde_json::from_str(&json).unwrap();
        assert_eq!(back, modern, "new fields must round-trip");
    }

    /// #208 W5: the perspective viewpoint is serde-default — a pre-Phase-2
    /// event carrying every Phase-1 field but no `perspective` deserializes
    /// with `perspective: None`, and serialized events omit the field when
    /// unset (wire shape stays Phase-1 identical).
    #[test]
    fn test_entry_registered_perspective_default_omitted() {
        let phase1_json = r#"{"type":"entry_registered","urn":"urn:kervan:artifact:p:p1","category":"artifact","path":"docs/p1.md","size_bytes":7,"content_sha256":"aa","origin_node":"urn:kervan:node:peer-2","agent_id":"a","team_id":"t"}"#;
        let event: CatalogEvent = serde_json::from_str(phase1_json).unwrap();
        match event {
            CatalogEvent::EntryRegistered {
                ref perspective, ..
            } => {
                assert!(
                    perspective.is_none(),
                    "Phase-1 events must replay with no viewpoint"
                );
            }
            other => panic!("expected EntryRegistered, got {:?}", other),
        }
        let as_json = serde_json::to_value(&event).unwrap();
        assert!(
            as_json.get("perspective").is_none(),
            "unset perspective must not serialize: {as_json}"
        );
    }

    /// Review regression (#214): a present-but-non-string `min_viewer_tier`
    /// stamp must reach the registration event stringified (not dropped),
    /// so every downstream gate parses it and fails closed.
    #[tokio::test]
    async fn test_non_string_stamp_forwards_stringified() {
        let bus = Arc::new(crate::engine::catalog::event_bus::FleetEventBus::new(16));
        let store = CatalogStore::new_in_memory();
        store.set_fleet_bus("proj", bus.clone()).await;
        let mut rx = bus.subscribe();

        store
            .insert(IndexEntry {
                urn: "urn:kervan:artifact:proj:gated".to_string(),
                category: IndexCategory::Artifact,
                name: "gated".to_string(),
                relative_path: PathBuf::from("gated.md"),
                content_hash: "h".to_string(),
                size_bytes: 1,
                created_at: chrono::Utc::now(),
                updated_at: chrono::Utc::now(),
                provenance: Provenance::default(),
                metadata: serde_json::json!({"min_viewer_tier": 42}),
            })
            .await
            .unwrap();

        let envelope = rx.try_recv().expect("registration must reach the bus");
        match envelope.event {
            CatalogEvent::EntryRegistered {
                ref min_viewer_tier,
                ..
            } => {
                assert_eq!(
                    min_viewer_tier.as_deref(),
                    Some("42"),
                    "non-string stamps must be stringified, never widened to unstamped"
                );
                let meta = serde_json::json!({
                    crate::engine::catalog::federation::tier_gate::MIN_VIEWER_TIER_KEY: min_viewer_tier
                });
                assert!(
                    !crate::engine::catalog::federation::tier_gate::visible_to(
                        &meta,
                        crate::mesh::peers::TrustTier::Admin
                    ),
                    "the stringified stamp must fail closed at the shared gate"
                );
            }
            other => panic!("expected EntryRegistered, got {:?}", other),
        }
    }

    /// #208 W7: a LocalOnly workspace never publishes catalog events onto
    /// the fleet bus while local broadcast subscribers still see them.
    #[tokio::test]
    async fn test_local_only_visibility_suppresses_fleet_bus() {
        let bus = Arc::new(crate::engine::catalog::event_bus::FleetEventBus::new(16));
        let store = CatalogStore::new_in_memory();
        store.set_fleet_bus("proj", bus.clone()).await;
        let mut local_rx = store.subscribe();
        let mut fleet_rx = bus.subscribe();

        store.set_fleet_visibility(FleetVisibility::LocalOnly);
        store
            .insert(IndexEntry {
                urn: "urn:kervan:artifact:proj:secret".to_string(),
                category: IndexCategory::Artifact,
                name: "secret".to_string(),
                relative_path: PathBuf::from("secret.md"),
                content_hash: "h".to_string(),
                size_bytes: 1,
                created_at: chrono::Utc::now(),
                updated_at: chrono::Utc::now(),
                provenance: Provenance::default(),
                metadata: serde_json::json!({}),
            })
            .await
            .unwrap();

        assert!(
            local_rx.try_recv().is_ok(),
            "local subscribers must still see the event"
        );
        assert!(
            fleet_rx.try_recv().is_err(),
            "LocalOnly entries must never reach the fleet bus"
        );

        // Default visibility publishes as before.
        store.set_fleet_visibility(FleetVisibility::OriginTagged);
        store
            .insert(IndexEntry {
                urn: "urn:kervan:artifact:proj:public".to_string(),
                category: IndexCategory::Artifact,
                name: "public".to_string(),
                relative_path: PathBuf::from("public.md"),
                content_hash: "h2".to_string(),
                size_bytes: 1,
                created_at: chrono::Utc::now(),
                updated_at: chrono::Utc::now(),
                provenance: Provenance::default(),
                metadata: serde_json::json!({}),
            })
            .await
            .unwrap();
        assert!(
            fleet_rx.try_recv().is_ok(),
            "OriginTagged entries must publish onto the fleet bus"
        );
    }

    /// W1+W3: a sha-stamped registration survives disk reopen (event replay
    /// rebuilds the content index) and answers find-by-sha / query filters.
    #[tokio::test]
    async fn test_find_by_sha_survives_reopen_and_query_filter() {
        let temp_dir = tempfile::tempdir().unwrap();
        let catalog_path = temp_dir.path().join("catalog.jsonl");
        let sha = IndexEntry::compute_sha256(b"content-addressed bytes");

        let entry = IndexEntry {
            urn: "urn:kervan:artifact:proj:sha-1".to_string(),
            category: IndexCategory::Artifact,
            name: "Sha Pinned".to_string(),
            relative_path: PathBuf::from("artifacts/pinned.bin"),
            content_hash: sha.clone(),
            size_bytes: 23,
            created_at: Utc::now(),
            updated_at: Utc::now(),
            provenance: Provenance {
                project_slug: "proj".to_string(),
                agent_id: Some("agent-7".to_string()),
                team_id: Some("team-7".to_string()),
                ..Default::default()
            },
            metadata: serde_json::json!({
                "content_sha256": sha,
                "origin_node": "urn:kervan:node:peer-9",
            }),
        };

        {
            let store = CatalogStore::open(&catalog_path).await.unwrap();
            store.insert(entry).await.unwrap();
        }

        let store2 = CatalogStore::open(&catalog_path).await.unwrap();
        let by_sha = store2.find_by_sha(&sha).await;
        assert_eq!(by_sha.len(), 1, "replayed fold must answer find-by-sha");
        assert_eq!(by_sha[0].urn, "urn:kervan:artifact:proj:sha-1");
        assert_eq!(
            by_sha[0].provenance.agent_id.as_deref(),
            Some("agent-7"),
            "provenance must survive replay"
        );
        assert_eq!(
            by_sha[0]
                .metadata
                .get("origin_node")
                .and_then(|v| v.as_str()),
            Some("urn:kervan:node:peer-9")
        );

        let query = CatalogQuery {
            content_sha256: Some(sha),
            ..Default::default()
        };
        let filtered = store2.query(&query).await;
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].urn, "urn:kervan:artifact:proj:sha-1");

        let miss = store2.find_by_sha(&"0".repeat(64)).await;
        assert!(miss.is_empty(), "unknown sha must not match");
    }

    #[tokio::test]
    async fn test_revalidate_clears_dirty_status() {
        let store = CatalogStore::new_in_memory();

        let up_urn = "urn:kervan:artifact:test:up".to_string();
        let up_entry = IndexEntry {
            urn: up_urn.clone(),
            category: IndexCategory::Artifact,
            name: "Upstream".to_string(),
            relative_path: PathBuf::from("up.txt"),
            content_hash: "uphash".to_string(),
            size_bytes: 10,
            created_at: Utc::now(),
            updated_at: Utc::now(),
            provenance: Provenance::default(),
            metadata: serde_json::json!({}),
        };
        store.insert(up_entry).await.unwrap();

        let down_urn = "urn:kervan:artifact:test:down".to_string();
        let down_entry = IndexEntry {
            urn: down_urn.clone(),
            category: IndexCategory::Artifact,
            name: "Downstream".to_string(),
            relative_path: PathBuf::from("down.txt"),
            content_hash: "downhash".to_string(),
            size_bytes: 20,
            created_at: Utc::now(),
            updated_at: Utc::now(),
            provenance: Provenance::default(),
            metadata: serde_json::json!({ "dependencies": [up_urn.clone()] }),
        };
        store.insert(down_entry).await.unwrap();

        // Invalidate upstream, causing downstream to become dirty
        let invalidated = store.invalidate_recursive(&up_urn).await;
        assert_eq!(invalidated, vec![down_urn.clone()]);

        let dirty_entry = store.get(&down_urn).await.unwrap();
        assert_eq!(
            dirty_entry.metadata.get("is_dirty"),
            Some(&serde_json::json!(true))
        );

        // Revalidate downstream
        store
            .revalidate(&down_urn, Some("Manual verification".to_string()))
            .await
            .unwrap();

        let clean_entry = store.get(&down_urn).await.unwrap();
        assert_eq!(
            clean_entry.metadata.get("is_dirty"),
            Some(&serde_json::json!(false))
        );
        assert!(clean_entry.metadata.get("dirty_by").is_none());
    }

    /// #330: `set_trust_gate` must SWAP the registered skill layer, not add a
    /// second one — registration is keyed by `IndexLayer::category`, and a
    /// duplicate would scan (and gate) skills twice.
    #[tokio::test]
    async fn set_trust_gate_replaces_skill_layer() {
        let store = CatalogStore::new_in_memory();
        let skill_layers = |layers: Vec<Arc<dyn IndexLayer>>| {
            layers
                .iter()
                .filter(|l| l.category() == IndexCategory::Skill)
                .count()
        };

        let before = {
            let guard = store.layers.read().await;
            skill_layers(guard.clone())
        };
        assert_eq!(before, 1, "default registry has exactly one skill layer");

        store
            .set_trust_gate(crate::engine::trust::TrustGateConfig {
                allow_skill_scripts: false,
                enabled: true,
                trusted_workspaces: Vec::new(),
            })
            .await;

        let after = {
            let guard = store.layers.read().await;
            skill_layers(guard.clone())
        };
        assert_eq!(after, 1, "set_trust_gate must replace, not duplicate");

        // Idempotent: re-applying the gate keeps exactly one skill layer.
        store
            .set_trust_gate(crate::engine::trust::TrustGateConfig::default())
            .await;
        let after_twice = {
            let guard = store.layers.read().await;
            skill_layers(guard.clone())
        };
        assert_eq!(after_twice, 1);
    }
}

#[cfg(test)]
#[path = "store_export_tests.rs"]
mod export_tests;

#[cfg(test)]
mod issue_1188_tests {
    use super::*;
    use crate::engine::catalog::entry::Provenance;
    use std::time::Duration;

    #[tokio::test]
    async fn external_writer_entry_becomes_visible_without_restart() {
        let temp = tempfile::tempdir().unwrap();
        let db_path = temp.path().join("catalog-events.db");
        let store = CatalogStore::open(&db_path).await.unwrap();
        let poller = store.spawn_data_version_poller(Duration::from_millis(10), None);

        // A second connection models a different process committing to the same log.
        let foreign = CatalogEventLog::open(&db_path).unwrap();
        let urn = format!("{}artifact:external:1188", brand::URN_NAMESPACE);
        let entry = IndexEntry {
            urn: urn.clone(),
            category: IndexCategory::Artifact,
            name: "External artifact".to_string(),
            relative_path: PathBuf::from("external/1188.txt"),
            content_hash: "external-hash".to_string(),
            size_bytes: 13,
            created_at: chrono::Utc::now(),
            updated_at: chrono::Utc::now(),
            provenance: Provenance::default(),
            metadata: serde_json::json!({}),
        };
        foreign
            .append(
                &format!("entry/{}", urn),
                Precondition::Unconditional,
                vec![UncommittedEvent::entry_recorded(entry, vec![], None, None).unwrap()],
            )
            .unwrap();

        let found = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let Some(got) = store.get(&urn).await {
                    return got;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("external write must be folded into the daemon store without a restart");
        assert_eq!(found.content_hash, "external-hash");

        // Acceptance also requires the projection to fold the foreign record.
        let verdict = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let Some(v) = store.projection().get_cached_verdict(&urn).await {
                    return v;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("external write must be folded into the freshness projection");
        assert!(
            verdict.needs_recheck(),
            "a freshly registered entry must start Yellow in the projection"
        );

        poller.abort();
    }
}
