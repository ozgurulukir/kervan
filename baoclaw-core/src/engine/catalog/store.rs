use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::io::AsyncWriteExt;
use tokio::sync::{broadcast, RwLock};

use super::entry::{IndexCategory, IndexEntry};
use super::layers::{default_layers, IndexLayer, SyncReport};
use super::CatalogError;

/// Real-time lifecycle events broadcast by the catalog.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum CatalogEvent {
    EntryRegistered {
        urn: String,
        category: IndexCategory,
        path: String,
        size_bytes: u64,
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

/// Query parameters for filtering catalog entries.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CatalogQuery {
    pub category: Option<IndexCategory>,
    pub project: Option<String>,
    pub keyword: Option<String>,
    pub team_id: Option<String>,
    pub agent_id: Option<String>,
    pub limit: Option<usize>,
}

/// Thread-safe, non-blocking asynchronous catalog storage.
#[derive(Clone)]
pub struct CatalogStore {
    file_path: PathBuf,
    entries: Arc<RwLock<HashMap<String, IndexEntry>>>,
    by_category: Arc<RwLock<HashMap<IndexCategory, HashSet<String>>>>,
    by_path: Arc<RwLock<HashMap<PathBuf, String>>>,
    event_tx: broadcast::Sender<CatalogEvent>,
    layers: Arc<RwLock<Vec<Arc<dyn IndexLayer>>>>,
}

impl CatalogStore {
    /// Create a new CatalogStore rooted at the given JSONL file path.
    /// Automatically loads existing entries from disk if the file exists.
    pub async fn open(file_path: impl Into<PathBuf>) -> Result<Self, CatalogError> {
        let file_path = file_path.into();
        let (event_tx, _) = broadcast::channel(128);

        let mut store = Self {
            file_path,
            entries: Arc::new(RwLock::new(HashMap::new())),
            by_category: Arc::new(RwLock::new(HashMap::new())),
            by_path: Arc::new(RwLock::new(HashMap::new())),
            event_tx,
            layers: Arc::new(RwLock::new(default_layers())),
        };

        store.load_from_disk().await?;
        Ok(store)
    }

    /// Create an in-memory catalog store for testing.
    pub fn new_in_memory() -> Self {
        let (event_tx, _) = broadcast::channel(128);
        Self {
            file_path: PathBuf::from("in_memory.jsonl"),
            entries: Arc::new(RwLock::new(HashMap::new())),
            by_category: Arc::new(RwLock::new(HashMap::new())),
            by_path: Arc::new(RwLock::new(HashMap::new())),
            event_tx,
            layers: Arc::new(RwLock::new(default_layers())),
        }
    }

    /// Subscribe to real-time catalog modification events.
    pub fn subscribe(&self) -> broadcast::Receiver<CatalogEvent> {
        self.event_tx.subscribe()
    }

    /// Read all entries from disk into the in-memory indices.
    async fn load_from_disk(&mut self) -> Result<(), CatalogError> {
        if !self.file_path.exists() {
            return Ok(());
        }

        let content = tokio::fs::read_to_string(&self.file_path)
            .await
            .map_err(CatalogError::Io)?;

        let mut entries = self.entries.write().await;
        let mut by_cat = self.by_category.write().await;
        let mut by_p = self.by_path.write().await;

        for line in content.lines() {
            let line = line.trim();
            if line.is_empty() {
                continue;
            }
            if let Ok(entry) = serde_json::from_str::<IndexEntry>(line) {
                let urn = entry.urn.clone();
                let cat = entry.category;
                let rel = entry.relative_path.clone();

                by_cat.entry(cat).or_default().insert(urn.clone());
                by_p.insert(rel, urn.clone());
                entries.insert(urn, entry);
            }
        }

        Ok(())
    }

    /// Insert or update a catalog entry.
    /// Persists to disk asynchronously and broadcasts a `CatalogEvent`.
    pub async fn insert(&self, entry: IndexEntry) -> Result<(), CatalogError> {
        let is_update;
        let urn = entry.urn.clone();
        let cat = entry.category;
        let path_str = entry.relative_path.display().to_string();
        let size_bytes = entry.size_bytes;

        {
            let mut entries = self.entries.write().await;
            let mut by_cat = self.by_category.write().await;
            let mut by_p = self.by_path.write().await;

            is_update = entries.contains_key(&urn);

            // If updating, clean up previous path mapping if it changed
            if let Some(prev) = entries.get(&urn) {
                if prev.relative_path != entry.relative_path {
                    by_p.remove(&prev.relative_path);
                }
            }

            by_cat.entry(cat).or_default().insert(urn.clone());
            by_p.insert(entry.relative_path.clone(), urn.clone());
            entries.insert(urn.clone(), entry.clone());
        }

        // Persist to disk
        self.append_entry_to_disk(&entry).await?;

        // Broadcast event
        let event = if is_update {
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
            }
        };
        let _ = self.event_tx.send(event);

        Ok(())
    }

    /// Retrieve an entry by its URN.
    pub async fn get(&self, urn: &str) -> Option<IndexEntry> {
        let entries = self.entries.read().await;
        entries.get(urn).cloned()
    }

    /// Find an entry by its relative path.
    pub async fn find_by_path(&self, path: &Path) -> Option<IndexEntry> {
        let by_p = self.by_path.read().await;
        let urn = by_p.get(path)?;
        let entries = self.entries.read().await;
        entries.get(urn).cloned()
    }

    /// List all entries matching a specific category.
    pub async fn list_category(&self, category: IndexCategory) -> Vec<IndexEntry> {
        let by_cat = self.by_category.read().await;
        let entries = self.entries.read().await;

        match by_cat.get(&category) {
            Some(urns) => urns
                .iter()
                .filter_map(|urn| entries.get(urn).cloned())
                .collect(),
            None => Vec::new(),
        }
    }

    /// List all entries across all categories.
    pub async fn list_all(&self) -> Vec<IndexEntry> {
        let entries = self.entries.read().await;
        entries.values().cloned().collect()
    }

    /// Filter entries according to a `CatalogQuery`.
    pub async fn query(&self, query: &CatalogQuery) -> Vec<IndexEntry> {
        let entries = self.entries.read().await;

        let mut results: Vec<IndexEntry> = entries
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
        let removed = {
            let mut entries = self.entries.write().await;
            let mut by_cat = self.by_category.write().await;
            let mut by_p = self.by_path.write().await;

            if let Some(entry) = entries.remove(urn) {
                if let Some(urn_set) = by_cat.get_mut(&entry.category) {
                    urn_set.remove(urn);
                }
                by_p.remove(&entry.relative_path);
                Some(entry)
            } else {
                None
            }
        };

        if removed.is_some() {
            let _ = self.compact().await;
            let _ = self.event_tx.send(CatalogEvent::EntryRemoved {
                urn: urn.to_string(),
            });
        }

        Ok(removed)
    }

    /// Recursively invalidate all catalog entries that depend on `root_urn`.
    /// Updates in-memory entries and broadcasts `CatalogEvent::EntryInvalidated`.
    pub async fn invalidate_recursive(&self, root_urn: &str) -> Vec<String> {
        let mut queue = std::collections::VecDeque::new();
        queue.push_back(root_urn.to_string());

        let mut invalidated_urns = Vec::new();

        while let Some(current_urn) = queue.pop_front() {
            let mut entries_guard = self.entries.write().await;
            let mut dependent_urns = Vec::new();

            for (urn, entry) in entries_guard.iter_mut() {
                if urn == &current_urn {
                    continue;
                }

                let is_dependent = entry
                    .metadata
                    .get("dependencies")
                    .and_then(|v| v.as_array())
                    .map(|deps| {
                        deps.iter().any(|d| {
                            d.as_str() == Some(&current_urn)
                                || current_urn.contains(d.as_str().unwrap_or(""))
                        })
                    })
                    .unwrap_or(false);

                if is_dependent {
                    // Flag entry as dirty in metadata
                    if let Some(obj) = entry.metadata.as_object_mut() {
                        let dirty_by_arr = obj
                            .entry("dirty_by".to_string())
                            .or_insert_with(|| serde_json::json!([]));
                        if let Some(arr) = dirty_by_arr.as_array_mut() {
                            let val = serde_json::json!(current_urn.clone());
                            if !arr.contains(&val) {
                                arr.push(val);
                            }
                        }
                        obj.insert("is_dirty".to_string(), serde_json::json!(true));
                    }
                    dependent_urns.push(urn.clone());
                }
            }

            drop(entries_guard);

            for dep_urn in dependent_urns {
                if !invalidated_urns.contains(&dep_urn) {
                    invalidated_urns.push(dep_urn.clone());
                    queue.push_back(dep_urn.clone());
                    let _ = self.event_tx.send(CatalogEvent::EntryInvalidated {
                        urn: dep_urn,
                        reason: format!("Upstream dependency '{}' was invalidated", current_urn),
                    });
                }
            }
        }

        if !invalidated_urns.is_empty() {
            let _ = self.compact().await;
        }

        invalidated_urns
    }

    /// Check freshness of a catalog entry by URN.
    pub async fn check_freshness(
        &self,
        urn: &str,
        cwd: &Path,
        custom_policy: Option<&super::policy::FreshnessPolicy>,
    ) -> Option<super::policy::FreshnessStatus> {
        let entry = self.get(urn).await?;
        let default_policy = super::policy::FreshnessPolicy::default_for_category(entry.category);
        let policy = custom_policy.unwrap_or(&default_policy);
        let engine = super::freshness::FreshnessEngine::new();
        Some(engine.check_freshness(&entry, cwd, policy).await)
    }

    /// Check freshness of a catalog entry by relative file path.
    pub async fn find_freshness_by_path(
        &self,
        path: &Path,
        cwd: &Path,
        custom_policy: Option<&super::policy::FreshnessPolicy>,
    ) -> Option<super::policy::FreshnessStatus> {
        let entry = self.find_by_path(path).await?;
        let default_policy = super::policy::FreshnessPolicy::default_for_category(entry.category);
        let policy = custom_policy.unwrap_or(&default_policy);
        let engine = super::freshness::FreshnessEngine::new();
        Some(engine.check_freshness(&entry, cwd, policy).await)
    }

    /// Register an ecosystem layer adapter (idempotent: replaces any existing layer for the same category).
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

    /// Append a single line to the JSONL persistence file.
    async fn append_entry_to_disk(&self, entry: &IndexEntry) -> Result<(), CatalogError> {
        // Skip disk write if using in-memory path
        if self.file_path == Path::new("in_memory.jsonl") {
            return Ok(());
        }

        if let Some(parent) = self.file_path.parent() {
            tokio::fs::create_dir_all(parent)
                .await
                .map_err(CatalogError::Io)?;
        }

        let line = serde_json::to_string(entry)
            .map_err(|e| CatalogError::Serialization(e.to_string()))?
            + "\n";

        let mut file = tokio::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.file_path)
            .await
            .map_err(CatalogError::Io)?;

        file.write_all(line.as_bytes())
            .await
            .map_err(CatalogError::Io)?;
        file.flush().await.map_err(CatalogError::Io)?;

        Ok(())
    }

    /// Compact the JSONL catalog file by rewriting unique active entries atomically.
    pub async fn compact(&self) -> Result<usize, CatalogError> {
        if self.file_path == Path::new("in_memory.jsonl") {
            let count = self.entries.read().await.len();
            return Ok(count);
        }

        let entries_snapshot = self.list_all().await;
        let tmp_path = self.file_path.with_extension("jsonl.tmp");

        if let Some(parent) = tmp_path.parent() {
            tokio::fs::create_dir_all(parent)
                .await
                .map_err(CatalogError::Io)?;
        }

        let mut tmp_file = tokio::fs::File::create(&tmp_path)
            .await
            .map_err(CatalogError::Io)?;

        for entry in &entries_snapshot {
            let line = serde_json::to_string(entry)
                .map_err(|e| CatalogError::Serialization(e.to_string()))?
                + "\n";
            tmp_file
                .write_all(line.as_bytes())
                .await
                .map_err(CatalogError::Io)?;
        }

        tmp_file.flush().await.map_err(CatalogError::Io)?;
        drop(tmp_file);

        tokio::fs::rename(&tmp_path, &self.file_path)
            .await
            .map_err(CatalogError::Io)?;

        Ok(entries_snapshot.len())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::catalog::Provenance;
    use chrono::Utc;

    #[tokio::test]
    async fn test_store_insert_get_and_query() {
        let store = CatalogStore::new_in_memory();

        let entry = IndexEntry {
            urn: "urn:baoclaw:artifact:baoclaw:doc-1".to_string(),
            category: IndexCategory::Artifact,
            name: "Audit Document".to_string(),
            relative_path: PathBuf::from("docs/report.html"),
            content_hash: "abcd1234".to_string(),
            size_bytes: 1024,
            created_at: Utc::now(),
            updated_at: Utc::now(),
            provenance: Provenance {
                project_slug: "baoclaw".to_string(),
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

        let retrieved = store
            .get("urn:baoclaw:artifact:baoclaw:doc-1")
            .await
            .unwrap();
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
            urn: "urn:baoclaw:artifact:proj:1".to_string(),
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
            let retrieved = store2.get("urn:baoclaw:artifact:proj:1").await.unwrap();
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
        let scan_urn = "urn:baoclaw:artifact:test:security-scan".to_string();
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
        let merge_urn = "urn:baoclaw:artifact:test:merge-report".to_string();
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
        let final_urn = "urn:baoclaw:artifact:test:final-doc".to_string();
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
        let store = CatalogStore::new_in_memory();

        // Create a test skill
        let skill_dir = temp
            .path()
            .join(".baoclaw")
            .join("skills")
            .join("sync-test");
        tokio::fs::create_dir_all(&skill_dir).await.unwrap();
        tokio::fs::write(skill_dir.join("SKILL.md"), "# Sync Test Skill")
            .await
            .unwrap();

        // Create a test artifact
        let history_dir = temp.path().join("docs").join("history");
        tokio::fs::create_dir_all(&history_dir).await.unwrap();
        tokio::fs::write(history_dir.join("audit.md"), "# Audit")
            .await
            .unwrap();

        let report = store.sync_all(temp.path()).await.unwrap();
        assert!(report.scanned >= 2);
        assert!(report.registered >= 2);

        // Second sync without modifications should be unchanged
        let report2 = store.sync_all(temp.path()).await.unwrap();
        assert_eq!(report2.registered, 0);
        assert!(report2.unchanged >= 2);
    }
}
