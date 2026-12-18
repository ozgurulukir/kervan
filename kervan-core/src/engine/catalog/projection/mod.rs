//! Reactive Freshness Projection with Salsa-inspired Red-Green recomputation.
//!
//! Maintains an O(1) in-memory freshness projection over the catalog dependency graph,
//! halving token and compute costs via early cutoff and memoized single-flight rechecks.

pub mod checker;
pub mod graph;
pub mod reconciliation;
pub mod ttl;
pub mod verdict;
pub mod watcher;

use chrono::Utc;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{broadcast, Mutex, RwLock};

use crate::engine::catalog::entry::IndexEntry;
use crate::engine::catalog::events::{CatalogEventRecord, InputRef};
use crate::engine::catalog::policy::{FreshnessPolicy, FreshnessStatus};
use crate::engine::catalog::CatalogError;

pub use checker::{
    CountingFreshnessChecker, EngineFreshnessChecker, FreshnessChecker, MockFreshnessChecker,
};
pub use graph::DependencyGraph;
pub use reconciliation::{run_reconciliation_sweep, spawn_reconciliation_sweeper};
pub use ttl::TtlManager;
pub use verdict::{ProjectionMode, Verdict, VerdictKind};
pub use watcher::{extract_static_prefix, CatalogWatcher, WatcherEvent, DEFAULT_DEBOUNCE_MS};

/// Continuously updated in-memory freshness projection.
pub struct FreshnessProjection {
    workspace_root: PathBuf,
    mode: ProjectionMode,
    graph: Arc<RwLock<DependencyGraph>>,
    verdicts: Arc<RwLock<HashMap<String, Verdict>>>,
    generations: Arc<RwLock<HashMap<String, u64>>>,
    checker: Arc<dyn FreshnessChecker>,
    max_verdict_age: Duration,
    in_flight: Arc<Mutex<HashMap<String, Arc<broadcast::Sender<Verdict>>>>>,
    watcher: Arc<RwLock<Option<CatalogWatcher>>>,
    ttl_manager: Arc<TtlManager>,
    /// URNs with a live TTL registration. A recheck must not re-arm a deadline
    /// that is already counting down; the expiry callback clears the URN so the
    /// next fresh recheck registers again (issue #454 finding 1, item 2).
    ttl_active: Arc<RwLock<HashSet<String>>>,
    urn_to_path: Arc<RwLock<HashMap<String, PathBuf>>>,
    /// Highest event seq applied per URN. The event bus also carries local
    /// writes, so without this an older folded revalidation could overwrite a
    /// newer verdict for the same entry.
    applied_seq: Arc<RwLock<HashMap<String, i64>>>,

    // Observability metrics (Plan 5 Section 11)
    pub early_cutoff_halts: Arc<AtomicUsize>,
    pub single_flight_hits: Arc<AtomicUsize>,
    pub rechecks: Arc<AtomicUsize>,
    pub overflows: Arc<AtomicUsize>,
    pub drift_detections: Arc<AtomicUsize>,
}

impl FreshnessProjection {
    /// Create a new freshness projection.
    pub fn new(
        workspace_root: PathBuf,
        mode: ProjectionMode,
        checker: Arc<dyn FreshnessChecker>,
    ) -> Self {
        Self::with_max_age(workspace_root, mode, checker, Duration::from_secs(60))
    }

    /// Create with a custom maximum verdict age for `if_stale` gating.
    pub fn with_max_age(
        workspace_root: PathBuf,
        mode: ProjectionMode,
        checker: Arc<dyn FreshnessChecker>,
        max_verdict_age: Duration,
    ) -> Self {
        let verdicts: Arc<RwLock<HashMap<String, Verdict>>> = Arc::new(RwLock::new(HashMap::new()));
        let generations: Arc<RwLock<HashMap<String, u64>>> = Arc::new(RwLock::new(HashMap::new()));

        let ttl_active: Arc<RwLock<HashSet<String>>> = Arc::new(RwLock::new(HashSet::new()));
        let verdicts_ttl = verdicts.clone();
        let gens_ttl = generations.clone();
        let active_ttl_cb = ttl_active.clone();
        let ttl_manager = Arc::new(TtlManager::spawn(move |urn| {
            let v = verdicts_ttl.clone();
            let g = gens_ttl.clone();
            let active = active_ttl_cb.clone();
            tokio::spawn(async move {
                active.write().await.remove(&urn);
                let mut map = v.write().await;
                if let Some(entry) = map.get_mut(&urn) {
                    entry.kind = VerdictKind::Yellow;
                }
                let mut gens = g.write().await;
                let c = gens.entry(urn).or_insert(0);
                *c += 1;
            });
        }));

        Self {
            workspace_root,
            mode,
            graph: Arc::new(RwLock::new(DependencyGraph::new())),
            verdicts,
            generations,
            checker,
            max_verdict_age,
            in_flight: Arc::new(Mutex::new(HashMap::new())),
            watcher: Arc::new(RwLock::new(None)),
            ttl_manager,
            ttl_active,
            urn_to_path: Arc::new(RwLock::new(HashMap::new())),
            applied_seq: Arc::new(RwLock::new(HashMap::new())),
            early_cutoff_halts: Arc::new(AtomicUsize::new(0)),
            single_flight_hits: Arc::new(AtomicUsize::new(0)),
            rechecks: Arc::new(AtomicUsize::new(0)),
            overflows: Arc::new(AtomicUsize::new(0)),
            drift_detections: Arc::new(AtomicUsize::new(0)),
        }
    }

    pub fn workspace_root(&self) -> &Path {
        &self.workspace_root
    }

    pub fn mode(&self) -> ProjectionMode {
        self.mode
    }

    pub fn graph(&self) -> &Arc<RwLock<DependencyGraph>> {
        &self.graph
    }

    pub async fn get_cached_verdict(&self, urn: &str) -> Option<Verdict> {
        let map = self.verdicts.read().await;
        map.get(urn).cloned()
    }

    /// Get current verdict for an entry, using the fast warm path if valid.
    pub async fn get_verdict(
        &self,
        entry: &IndexEntry,
        policy: &FreshnessPolicy,
    ) -> Result<Verdict, CatalogError> {
        let ws = self.workspace_root.clone();
        self.get_verdict_in_root(entry, &ws, policy).await
    }

    /// Query or recompute verdict using a specific workspace root for file access.
    pub async fn get_verdict_in_root(
        &self,
        entry: &IndexEntry,
        workspace_root: &Path,
        policy: &FreshnessPolicy,
    ) -> Result<Verdict, CatalogError> {
        // Fast path: check current in-memory verdict
        {
            let map = self.verdicts.read().await;
            if let Some(v) = map.get(&entry.urn) {
                let age = Utc::now()
                    .signed_duration_since(v.evaluated_at)
                    .to_std()
                    .unwrap_or(Duration::from_secs(0));
                // A verdict cached for a different hash/root/policy describes
                // different bytes or different rules; it must be recomputed.
                let inputs_match = v.content_hash == entry.content_hash
                    && v.workspace_root == workspace_root
                    && v.policy == *policy;

                if inputs_match
                    && age <= self.max_verdict_age
                    && (v.kind == VerdictKind::Green || v.kind == VerdictKind::Red)
                {
                    return Ok(v.clone());
                }
            }
        }

        // Slow path: single-flight recheck
        self.recheck_single_flight(entry, workspace_root, policy)
            .await
    }

    /// Single-flight recheck coordination across concurrent requests.
    async fn recheck_single_flight(
        &self,
        entry: &IndexEntry,
        workspace_root: &Path,
        policy: &FreshnessPolicy,
    ) -> Result<Verdict, CatalogError> {
        let urn = entry.urn.clone();

        let mut rx = {
            let mut map = self.in_flight.lock().await;
            if let Some(sender) = map.get(&urn) {
                self.single_flight_hits.fetch_add(1, Ordering::SeqCst);
                sender.subscribe()
            } else {
                let (sender, rx) = broadcast::channel(1);
                map.insert(urn.clone(), Arc::new(sender));
                drop(map);

                let this = self.clone_projection();
                let entry_clone = entry.clone();
                let policy_clone = policy.clone();
                let urn_clone = urn.clone();
                let ws_root = workspace_root.to_path_buf();

                tokio::spawn(async move {
                    let verdict = this
                        .execute_recheck(&entry_clone, &ws_root, &policy_clone)
                        .await;
                    let mut map = this.in_flight.lock().await;
                    if let Some(sender) = map.remove(&urn_clone) {
                        let _ = sender.send(verdict);
                    }
                });

                rx
            }
        };

        match rx.recv().await {
            Ok(verdict) => Ok(verdict),
            Err(_) => {
                let map = self.verdicts.read().await;
                if let Some(v) = map.get(&entry.urn) {
                    Ok(v.clone())
                } else {
                    Ok(self.execute_recheck(entry, workspace_root, policy).await)
                }
            }
        }
    }

    /// Internal execution with Salsa early cutoff, generation guard, and TTL registration.
    async fn execute_recheck(
        &self,
        entry: &IndexEntry,
        workspace_root: &Path,
        policy: &FreshnessPolicy,
    ) -> Verdict {
        self.rechecks.fetch_add(1, Ordering::SeqCst);
        let start_gen = self.get_generation(&entry.urn).await;

        let status = self
            .checker
            .check_freshness(entry, workspace_root, policy)
            .await;

        let end_gen = self.get_generation(&entry.urn).await;
        let is_fresh = matches!(status, FreshnessStatus::Fresh);

        let kind = if is_fresh {
            VerdictKind::Green
        } else {
            VerdictKind::Red
        };

        let verdict = Verdict::new(kind, status.clone(), start_gen).with_inputs(
            &entry.content_hash,
            workspace_root,
            policy,
        );

        if start_gen != end_gen {
            return Verdict::new(VerdictKind::Yellow, status, end_gen).with_inputs(
                &entry.content_hash,
                workspace_root,
                policy,
            );
        }

        // Salsa early cutoff evaluation
        let mut downstream_to_invalidate = Vec::new();
        {
            let mut graph = self.graph.write().await;
            if is_fresh {
                let old_hash = graph.get_content_hash(&entry.urn).map(|s| s.to_string());
                match old_hash {
                    Some(old) if old == entry.content_hash => {
                        self.early_cutoff_halts.fetch_add(1, Ordering::SeqCst);
                    }
                    _ => {
                        // New bytes are a real change even when the verdict is
                        // Fresh: dependents verified against the old hash must
                        // be rechecked, not left Green on stale inputs.
                        downstream_to_invalidate = graph.downstream_closure(&entry.urn);
                        graph.set_content_hash(&entry.urn, &entry.content_hash);
                    }
                }
            } else {
                downstream_to_invalidate = graph.downstream_closure(&entry.urn);
            }
        }

        // Update entry's verdict in map
        {
            let mut verdicts = self.verdicts.write().await;
            verdicts.insert(entry.urn.clone(), verdict.clone());

            for dep_urn in &downstream_to_invalidate {
                if let Some(v) = verdicts.get_mut(dep_urn) {
                    v.kind = VerdictKind::Yellow;
                }
            }
        }
        self.increment_generations(&downstream_to_invalidate).await;

        self.urn_to_path
            .write()
            .await
            .insert(entry.urn.clone(), entry.relative_path.clone());

        if is_fresh {
            if let Some(ttl_secs) = policy.ttl_secs {
                // Only arm the TTL when none is live. A recheck that finds the
                // entry still fresh must not push out an existing deadline;
                // the expiry callback clears the URN so the next fresh recheck
                // re-arms it (issue #454 finding 1, item 2).
                if self.ttl_active.write().await.insert(entry.urn.clone()) {
                    self.ttl_manager
                        .register(&entry.urn, Duration::from_secs(ttl_secs));
                }
            }
        }

        verdict
    }

    pub async fn get_generation(&self, urn: &str) -> u64 {
        let gens = self.generations.read().await;
        gens.get(urn).copied().unwrap_or(0)
    }

    pub async fn increment_generation(&self, urn: &str) -> u64 {
        let mut gens = self.generations.write().await;
        let counter = gens.entry(urn.to_string()).or_insert(0);
        *counter += 1;
        *counter
    }

    pub async fn increment_generations<S: AsRef<str>>(&self, urns: &[S]) {
        if urns.is_empty() {
            return;
        }
        let mut gens = self.generations.write().await;
        for urn in urns {
            let counter = gens.entry(urn.as_ref().to_string()).or_insert(0);
            *counter += 1;
        }
    }

    pub async fn mark_needs_recheck(&self, urn: &str) {
        {
            let mut verdicts = self.verdicts.write().await;
            if let Some(v) = verdicts.get_mut(urn) {
                v.kind = VerdictKind::Yellow;
            }
        }
        self.increment_generation(urn).await;
    }

    pub async fn invalidate_source_path(&self, changed_path: &Path) {
        let mut direct_affected = Vec::new();

        {
            let paths = self.urn_to_path.read().await;
            for (urn, rel_path) in paths.iter() {
                if changed_path.ends_with(rel_path)
                    || rel_path.ends_with(changed_path)
                    || changed_path == rel_path
                {
                    direct_affected.push(urn.clone());
                }
            }
        }

        let mut all_affected = direct_affected.clone();
        {
            let graph = self.graph.read().await;
            for urn in &direct_affected {
                all_affected.extend(graph.downstream_closure(urn));
            }
        }

        {
            let mut verdicts = self.verdicts.write().await;
            for urn in &all_affected {
                if let Some(v) = verdicts.get_mut(urn) {
                    v.kind = VerdictKind::Yellow;
                }
            }
        }
        self.increment_generations(&all_affected).await;
    }

    pub async fn invalidate_git_state(&self) {
        let affected_urns: Vec<String> = {
            let mut verdicts = self.verdicts.write().await;
            let mut affected = Vec::new();
            for (urn, v) in verdicts.iter_mut() {
                if urn.contains(":artifact:") {
                    v.kind = VerdictKind::Yellow;
                    affected.push(urn.clone());
                }
            }
            affected
        };
        self.increment_generations(&affected_urns).await;
    }

    pub async fn invalidate_all(&self) {
        self.overflows.fetch_add(1, Ordering::SeqCst);
        let urns: Vec<String> = {
            let mut verdicts = self.verdicts.write().await;
            for v in verdicts.values_mut() {
                v.kind = VerdictKind::Yellow;
            }
            verdicts.keys().cloned().collect()
        };
        self.increment_generations(&urns).await;
    }

    pub async fn apply_event(&self, event: &CatalogEventRecord) -> Result<(), CatalogError> {
        // The notification bus carries local writes too. Remembering the last
        // applied seq per URN keeps a late-folded, older event from overwriting
        // a newer verdict for that same entry.
        let urn = serde_json::from_str::<serde_json::Value>(&event.payload)
            .ok()
            .and_then(|val| {
                val.get("entry")
                    .and_then(|e| e.get("urn"))
                    .and_then(|u| u.as_str())
                    .map(str::to_string)
                    .or_else(|| val.get("urn").and_then(|u| u.as_str()).map(str::to_string))
            })
            .or_else(|| event.stream_id.strip_prefix("entry/").map(str::to_string));
        if let Some(ref urn) = urn {
            let applied = self.applied_seq.read().await.get(urn).copied().unwrap_or(0);
            if event.seq <= applied {
                return Ok(());
            }
        }

        match event.event_type.as_str() {
            "EntryRecorded" | "catalog.entry_created" => {
                if let Ok(val) = serde_json::from_str::<serde_json::Value>(&event.payload) {
                    if let Some(entry_val) = val.get("entry") {
                        if let Ok(entry) = serde_json::from_value::<IndexEntry>(entry_val.clone()) {
                            let inputs: Vec<InputRef> = val
                                .get("inputs")
                                .and_then(|v| serde_json::from_value(v.clone()).ok())
                                .unwrap_or_default();

                            // Capture the hash change and its dependent closure
                            // under the graph lock, then release it before any
                            // other lock is taken.
                            let downstream = {
                                let mut graph = self.graph.write().await;
                                let changed = graph
                                    .get_content_hash(&entry.urn)
                                    .map(str::to_string)
                                    .as_deref()
                                    != Some(entry.content_hash.as_str());
                                let downstream = if changed {
                                    graph.downstream_closure(&entry.urn)
                                } else {
                                    Vec::new()
                                };
                                graph.update_entry(&entry.urn, &entry.content_hash, &inputs)?;
                                downstream
                            };

                            {
                                let mut paths = self.urn_to_path.write().await;
                                paths.insert(entry.urn.clone(), entry.relative_path.clone());
                            }

                            let gen = self.get_generation(&entry.urn).await;
                            {
                                let mut verdicts = self.verdicts.write().await;
                                verdicts.insert(
                                    entry.urn.clone(),
                                    Verdict::new(VerdictKind::Yellow, FreshnessStatus::Fresh, gen)
                                        .with_inputs(
                                            &entry.content_hash,
                                            &self.workspace_root,
                                            &FreshnessPolicy::default_for_category(entry.category),
                                        ),
                                );
                                // Dependents were verified against the old hash;
                                // leave them Green and they would never recheck.
                                for dep_urn in &downstream {
                                    if let Some(v) = verdicts.get_mut(dep_urn) {
                                        v.kind = VerdictKind::Yellow;
                                    }
                                }
                            }
                            self.increment_generations(&downstream).await;
                        }
                    }
                }
            }
            "EntryRemoved" | "catalog.entry_removed" => {
                if let Ok(val) = serde_json::from_str::<serde_json::Value>(&event.payload) {
                    let urn = val
                        .get("urn")
                        .and_then(|v| v.as_str())
                        .or_else(|| event.stream_id.strip_prefix("entry/"))
                        .unwrap_or("");
                    if !urn.is_empty() {
                        {
                            let mut graph = self.graph.write().await;
                            graph.remove_entry(urn);
                        }
                        self.urn_to_path.write().await.remove(urn);
                        self.verdicts.write().await.remove(urn);
                    }
                }
            }
            "EntryInvalidated" | "catalog.entry_invalidated" => {
                if let Ok(val) = serde_json::from_str::<serde_json::Value>(&event.payload) {
                    let urn = val
                        .get("urn")
                        .and_then(|v| v.as_str())
                        .or_else(|| event.stream_id.strip_prefix("entry/"))
                        .unwrap_or("");
                    if !urn.is_empty() {
                        let downstream = {
                            let graph = self.graph.read().await;
                            graph.downstream_closure(urn)
                        };
                        let mut all = vec![urn.to_string()];
                        all.extend(downstream);
                        {
                            let mut verdicts = self.verdicts.write().await;
                            for u in &all {
                                if let Some(v) = verdicts.get_mut(u) {
                                    v.kind = VerdictKind::Yellow;
                                }
                            }
                        }
                        self.increment_generations(&all).await;
                    }
                }
            }
            "EntryRevalidated" | "catalog.entry_revalidated" => {
                if let Ok(val) = serde_json::from_str::<serde_json::Value>(&event.payload) {
                    let urn = val
                        .get("urn")
                        .and_then(|v| v.as_str())
                        .or_else(|| event.stream_id.strip_prefix("entry/"))
                        .unwrap_or("");
                    if !urn.is_empty() {
                        let mut verdicts = self.verdicts.write().await;
                        if let Some(v) = verdicts.get_mut(urn) {
                            v.kind = VerdictKind::Green;
                        }
                    }
                }
            }
            _ => {}
        }

        if let Some(urn) = urn {
            self.applied_seq.write().await.insert(urn, event.seq);
        }
        Ok(())
    }

    pub async fn start_watcher(&self, scope_prefixes: Vec<PathBuf>) -> Result<(), CatalogError> {
        self.start_watcher_with_debounce(scope_prefixes, Duration::from_millis(DEFAULT_DEBOUNCE_MS))
            .await
    }

    pub async fn start_watcher_with_debounce(
        &self,
        scope_prefixes: Vec<PathBuf>,
        debounce: Duration,
    ) -> Result<(), CatalogError> {
        if self.mode != ProjectionMode::Reactive {
            return Ok(());
        }

        let this = self.clone_projection();
        let handle = tokio::runtime::Handle::current();
        let watcher = CatalogWatcher::start(
            self.workspace_root.clone(),
            scope_prefixes,
            debounce,
            move |evt| {
                let h = handle.clone();
                match evt {
                    WatcherEvent::PathsChanged(paths) => {
                        let t = this.clone_projection();
                        h.spawn(async move {
                            for p in paths {
                                t.invalidate_source_path(&p).await;
                            }
                        });
                    }
                    WatcherEvent::GitStateChanged => {
                        let t = this.clone_projection();
                        h.spawn(async move {
                            t.invalidate_git_state().await;
                        });
                    }
                    WatcherEvent::RescanNeeded => {
                        let t = this.clone_projection();
                        h.spawn(async move {
                            t.invalidate_all().await;
                        });
                    }
                }
            },
        )
        .map_err(|e| CatalogError::Storage(format!("Failed to start filesystem watcher: {}", e)))?;

        let mut lock = self.watcher.write().await;
        *lock = Some(watcher);
        Ok(())
    }

    pub async fn stop_watcher(&self) {
        let mut lock = self.watcher.write().await;
        if let Some(w) = lock.take() {
            w.stop();
        }
    }

    fn clone_projection(&self) -> Self {
        Self {
            workspace_root: self.workspace_root.clone(),
            mode: self.mode,
            graph: self.graph.clone(),
            verdicts: self.verdicts.clone(),
            generations: self.generations.clone(),
            checker: self.checker.clone(),
            max_verdict_age: self.max_verdict_age,
            in_flight: self.in_flight.clone(),
            watcher: self.watcher.clone(),
            ttl_manager: self.ttl_manager.clone(),
            ttl_active: self.ttl_active.clone(),
            urn_to_path: self.urn_to_path.clone(),
            applied_seq: self.applied_seq.clone(),
            early_cutoff_halts: self.early_cutoff_halts.clone(),
            single_flight_hits: self.single_flight_hits.clone(),
            rechecks: self.rechecks.clone(),
            overflows: self.overflows.clone(),
            drift_detections: self.drift_detections.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::catalog::entry::{IndexCategory, IndexEntry, Provenance};

    fn test_entry() -> IndexEntry {
        IndexEntry {
            urn: "urn:kervan:artifact:ttl:1".to_string(),
            category: IndexCategory::Artifact,
            name: "TTL entry".to_string(),
            relative_path: PathBuf::from("doc.html"),
            content_hash: "hash".to_string(),
            size_bytes: 4,
            created_at: Utc::now(),
            updated_at: Utc::now(),
            provenance: Provenance::default(),
            metadata: serde_json::json!({}),
        }
    }

    #[tokio::test]
    async fn recheck_does_not_re_register_a_live_ttl() {
        let temp = tempfile::tempdir().unwrap();
        let checker = Arc::new(MockFreshnessChecker::new()); // Fresh by default
        let projection =
            FreshnessProjection::new(temp.path().to_path_buf(), ProjectionMode::OnDemand, checker);
        let entry = test_entry();
        let policy = FreshnessPolicy {
            ttl_secs: Some(3600),
            ..FreshnessPolicy::default()
        };

        projection
            .execute_recheck(&entry, temp.path(), &policy)
            .await;
        assert_eq!(projection.ttl_manager.len().await, 1);

        // A second recheck of the still-fresh entry must not re-arm the TTL.
        projection
            .execute_recheck(&entry, temp.path(), &policy)
            .await;
        assert_eq!(
            projection.ttl_manager.len().await,
            1,
            "a recheck must not append another TTL entry"
        );
        assert!(projection.ttl_active.read().await.contains(&entry.urn));

        projection.ttl_manager.stop();
    }

    #[tokio::test]
    async fn issue_1188_verdict_cache_keys_inputs_and_hash_change_yellows_dependents() {
        let temp = tempfile::tempdir().unwrap();
        let projection = FreshnessProjection::new(
            temp.path().to_path_buf(),
            ProjectionMode::OnDemand,
            Arc::new(MockFreshnessChecker::new()),
        );
        let policy = FreshnessPolicy::default();
        let mut source = test_entry();
        source.content_hash = "h1".to_string();
        let mut dependent = test_entry();
        dependent.urn = "urn:kervan:artifact:ttl:dependent".to_string();
        dependent.content_hash = "d1".to_string();

        {
            let mut graph = projection.graph.write().await;
            graph.update_entry(&source.urn, "h1", &[]).unwrap();
            graph
                .update_entry(
                    &dependent.urn,
                    "d1",
                    &[InputRef {
                        urn: source.urn.clone(),
                        version: 1,
                        content_hash: "h1".to_string(),
                    }],
                )
                .unwrap();
        }
        assert_eq!(
            projection
                .execute_recheck(&dependent, temp.path(), &policy)
                .await
                .kind,
            VerdictKind::Green
        );
        assert_eq!(
            projection
                .execute_recheck(&source, temp.path(), &policy)
                .await
                .kind,
            VerdictKind::Green
        );

        let before = projection.rechecks.load(Ordering::SeqCst);
        let mut changed = source.clone();
        changed.content_hash = "h2".to_string();
        assert_eq!(
            projection
                .get_verdict(&changed, &policy)
                .await
                .unwrap()
                .kind,
            VerdictKind::Green
        );
        assert!(
            projection.rechecks.load(Ordering::SeqCst) > before,
            "a different content hash must miss the warm verdict path"
        );

        let dependent_verdict = projection.get_cached_verdict(&dependent.urn).await.unwrap();
        assert_eq!(
            dependent_verdict.kind,
            VerdictKind::Yellow,
            "dependents verified against the old hash must be invalidated"
        );
    }

    fn event_record(
        seq: i64,
        urn: &str,
        event_type: &str,
        payload: serde_json::Value,
    ) -> CatalogEventRecord {
        CatalogEventRecord {
            seq,
            stream_id: format!("entry/{}", urn),
            version: 1,
            event_type: event_type.to_string(),
            schema_ver: 1,
            payload: payload.to_string(),
            causation_id: None,
            correlation_id: None,
            recorded_at: Utc::now().to_rfc3339(),
        }
    }

    #[tokio::test]
    async fn issue_1188_stale_fold_event_skipped_only_for_its_own_urn() {
        let temp = tempfile::tempdir().unwrap();
        let projection = FreshnessProjection::new(
            temp.path().to_path_buf(),
            ProjectionMode::OnDemand,
            Arc::new(MockFreshnessChecker::new()),
        );
        let a = test_entry();
        let mut b = test_entry();
        b.urn = "urn:kervan:artifact:ttl:b".to_string();
        let mut c = test_entry();
        c.urn = "urn:kervan:artifact:ttl:c".to_string();

        for (seq, entry) in [(5, &a), (7, &c), (11, &b)] {
            projection
                .apply_event(&event_record(
                    seq,
                    &entry.urn,
                    "EntryRecorded",
                    serde_json::json!({ "entry": entry, "inputs": [] }),
                ))
                .await
                .unwrap();
        }

        // seq 6 is older than the log head but newer than A's last event: a
        // per-URN watermark applies it, a global watermark would drop it.
        projection
            .apply_event(&event_record(
                6,
                &a.urn,
                "EntryRevalidated",
                serde_json::json!({ "urn": a.urn }),
            ))
            .await
            .unwrap();
        assert!(projection
            .get_cached_verdict(&a.urn)
            .await
            .unwrap()
            .is_fresh());

        // seq 3 predates C's own registration, so it must not publish a Green.
        projection
            .apply_event(&event_record(
                3,
                &c.urn,
                "EntryRevalidated",
                serde_json::json!({ "urn": c.urn }),
            ))
            .await
            .unwrap();
        assert!(projection
            .get_cached_verdict(&c.urn)
            .await
            .unwrap()
            .needs_recheck());

        projection
            .apply_event(&event_record(
                12,
                &b.urn,
                "EntryRevalidated",
                serde_json::json!({ "urn": b.urn }),
            ))
            .await
            .unwrap();
        assert!(projection
            .get_cached_verdict(&b.urn)
            .await
            .unwrap()
            .is_fresh());
    }

    #[tokio::test]
    async fn issue_1188_external_entry_hash_change_yellows_dependents() {
        let temp = tempfile::tempdir().unwrap();
        let projection = FreshnessProjection::new(
            temp.path().to_path_buf(),
            ProjectionMode::OnDemand,
            Arc::new(MockFreshnessChecker::new()),
        );
        let policy = FreshnessPolicy::default();
        let mut source = test_entry();
        source.content_hash = "h1".to_string();
        let mut dependent = test_entry();
        dependent.urn = "urn:kervan:artifact:ttl:dependent".to_string();
        dependent.content_hash = "d1".to_string();

        {
            let mut graph = projection.graph.write().await;
            graph.update_entry(&source.urn, "h1", &[]).unwrap();
            graph
                .update_entry(
                    &dependent.urn,
                    "d1",
                    &[InputRef {
                        urn: source.urn.clone(),
                        version: 1,
                        content_hash: "h1".to_string(),
                    }],
                )
                .unwrap();
        }
        assert_eq!(
            projection
                .execute_recheck(&source, temp.path(), &policy)
                .await
                .kind,
            VerdictKind::Green
        );
        assert_eq!(
            projection
                .execute_recheck(&dependent, temp.path(), &policy)
                .await
                .kind,
            VerdictKind::Green
        );

        // A foreign process registered a new hash for the source; the poller
        // folds that record through apply_event, not execute_recheck.
        let mut changed = source.clone();
        changed.content_hash = "h2".to_string();
        let record = CatalogEventRecord {
            seq: 100,
            stream_id: format!("entry/{}", source.urn),
            version: 2,
            event_type: "EntryRecorded".to_string(),
            schema_ver: 1,
            payload: serde_json::json!({ "entry": changed, "inputs": [] }).to_string(),
            causation_id: None,
            correlation_id: None,
            recorded_at: Utc::now().to_rfc3339(),
        };
        projection.apply_event(&record).await.unwrap();

        assert_eq!(
            projection
                .get_cached_verdict(&source.urn)
                .await
                .unwrap()
                .kind,
            VerdictKind::Yellow
        );
        assert_eq!(
            projection
                .get_cached_verdict(&dependent.urn)
                .await
                .unwrap()
                .kind,
            VerdictKind::Yellow,
            "externally folded hash change must invalidate the dependent's cached verdict"
        );
    }
}
