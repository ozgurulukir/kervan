use async_trait::async_trait;
use chrono::Utc;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use tokio::fs;

use super::super::entry::{IndexCategory, IndexEntry, Provenance};
use super::super::naming::NamingTemplateEngine;
use super::super::policy::{FreshnessStatus, StalenessReason};
use super::super::CatalogError;
use super::IndexLayer;

/// Ecosystem adapter for long-term memory records (`memory.jsonl`)
/// and persistent knowledge stores.
pub struct MemoryLayer {
    /// Explicit state root (`$KERVAN_HOME`, else `~/.kervan`); `None` resolves
    /// it from the environment on every scan.
    state_root: Option<PathBuf>,
}

impl Default for MemoryLayer {
    fn default() -> Self {
        Self::new()
    }
}

impl MemoryLayer {
    pub fn new() -> Self {
        Self { state_root: None }
    }

    /// Bind the layer to an explicit state root — the same value
    /// [`crate::brand::home_opt`] returns, so an injected root and the resolved
    /// default mean one thing (#669).
    pub fn with_state_root(root: PathBuf) -> Self {
        Self {
            state_root: Some(root),
        }
    }
}

#[async_trait]
impl IndexLayer for MemoryLayer {
    fn category(&self) -> IndexCategory {
        IndexCategory::Memory
    }

    async fn scan(&self, project_root: &Path) -> Result<Vec<IndexEntry>, CatalogError> {
        let mut entries = Vec::new();
        let project_slug = NamingTemplateEngine::detect_project_slug(project_root).await;

        let state_root = self.state_root.clone().or_else(crate::brand::home_opt);
        let targets = [
            (
                "project-memory",
                project_root.join(".kervan").join("memory.jsonl"),
                "project",
            ),
            (
                "global-memory",
                state_root
                    .map(|root| root.join("memory.jsonl"))
                    .unwrap_or_default(),
                "global",
            ),
        ];

        for (id, path, scope) in targets {
            if path.as_os_str().is_empty() || !path.exists() {
                continue;
            }

            let content = match fs::read(&path).await {
                Ok(b) => b,
                Err(_) => continue,
            };

            let mut hasher = Sha256::new();
            hasher.update(&content);
            let content_hash = hasher
                .finalize()
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect();
            let size_bytes = content.len() as u64;

            // Parse lines to tally categories and active entries
            let content_str = String::from_utf8_lossy(&content);
            let mut entry_count = 0usize;
            let mut archived_count = 0usize;
            let mut category_counts: HashMap<String, usize> = HashMap::new();

            for line in content_str.lines() {
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                if let Ok(v) = serde_json::from_str::<serde_json::Value>(trimmed) {
                    entry_count += 1;
                    if v.get("archived").and_then(|a| a.as_bool()) == Some(true) {
                        archived_count += 1;
                    }
                    if let Some(cat) = v.get("category").and_then(|c| c.as_str()) {
                        *category_counts.entry(cat.to_string()).or_default() += 1;
                    }
                }
            }

            let relative_path = path
                .strip_prefix(project_root)
                .map(|p| p.to_path_buf())
                .unwrap_or_else(|_| path.clone());

            let urn = IndexEntry::build_urn(IndexCategory::Memory, &project_slug, id);

            let provenance = Provenance {
                project_slug: project_slug.clone(),
                ..Default::default()
            };

            let metadata = serde_json::json!({
                "scope": scope,
                "entry_count": entry_count,
                "archived_count": archived_count,
                "category_counts": category_counts,
            });

            entries.push(IndexEntry {
                urn,
                category: IndexCategory::Memory,
                name: format!("{}:store", scope),
                relative_path,
                content_hash,
                size_bytes,
                created_at: Utc::now(),
                updated_at: Utc::now(),
                provenance,
                metadata,
            });
        }

        Ok(entries)
    }

    async fn check_freshness(&self, entry: &IndexEntry, project_root: &Path) -> FreshnessStatus {
        let full_path = if entry.relative_path.is_absolute() {
            entry.relative_path.clone()
        } else {
            project_root.join(&entry.relative_path)
        };

        if !full_path.exists() {
            return FreshnessStatus::Missing;
        }

        let content = match fs::read(&full_path).await {
            Ok(b) => b,
            Err(_) => return FreshnessStatus::Missing,
        };

        let mut hasher = Sha256::new();
        hasher.update(&content);
        let actual_hash = hasher
            .finalize()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();

        if actual_hash != entry.content_hash {
            FreshnessStatus::Stale(StalenessReason::ContentMismatch {
                expected_hash: entry.content_hash.clone(),
                actual_hash,
            })
        } else {
            FreshnessStatus::Fresh
        }
    }

    async fn prune(&self, _entry: &IndexEntry, _project_root: &Path) -> Result<(), CatalogError> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[tokio::test]
    async fn test_memory_layer_scan_and_freshness() {
        let temp = tempdir().unwrap();
        let memory_file = temp.path().join(".kervan").join("memory.jsonl");
        fs::create_dir_all(memory_file.parent().unwrap())
            .await
            .unwrap();

        let line1 = r#"{"id":"m1","content":"User prefers concise answers","category":"preference","created_at":"2026-09-12T00:00:00Z","source":"chat","importance":0.8}"#;
        let line2 = r#"{"id":"m2","content":"Project uses Rust 2021","category":"fact","created_at":"2026-09-12T00:00:00Z","source":"chat","importance":0.9}"#;
        fs::write(&memory_file, format!("{}\n{}\n", line1, line2))
            .await
            .unwrap();

        let temp_home = tempdir().unwrap();
        let global_mem = temp_home.path().join("memory.jsonl");
        fs::create_dir_all(global_mem.parent().unwrap())
            .await
            .unwrap();
        fs::write(&global_mem, format!("{}\n", line1))
            .await
            .unwrap();

        let layer = MemoryLayer::with_state_root(temp_home.path().to_path_buf());
        let entries = layer.scan(temp.path()).await.unwrap();
        assert_eq!(entries.len(), 2);
        let proj_entry = entries.iter().find(|e| e.name == "project:store").unwrap();
        assert_eq!(proj_entry.category, IndexCategory::Memory);
        assert_eq!(
            proj_entry
                .metadata
                .get("entry_count")
                .and_then(|c| c.as_u64()),
            Some(2)
        );

        let global_entry = entries.iter().find(|e| e.name == "global:store").unwrap();
        assert_eq!(
            global_entry
                .metadata
                .get("entry_count")
                .and_then(|c| c.as_u64()),
            Some(1)
        );

        let status = layer.check_freshness(proj_entry, temp.path()).await;
        assert_eq!(status, FreshnessStatus::Fresh);
    }
}
