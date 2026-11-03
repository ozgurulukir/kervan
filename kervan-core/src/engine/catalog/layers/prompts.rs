use async_trait::async_trait;
use chrono::Utc;
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use tokio::fs;

use super::super::entry::{IndexCategory, IndexEntry, Provenance};
use super::super::naming::NamingTemplateEngine;
use super::super::policy::{FreshnessStatus, StalenessReason};
use super::super::CatalogError;
use super::IndexLayer;

/// Ecosystem adapter for multi-agent DAG workflow templates and prompt definitions.
pub struct PromptDagLayer;

impl Default for PromptDagLayer {
    fn default() -> Self {
        Self::new()
    }
}

impl PromptDagLayer {
    pub fn new() -> Self {
        Self
    }
}

#[derive(serde::Deserialize)]
struct DagEntryJson {
    intent: String,
    dag_file: String,
    display_name: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    trigger_phrases: Vec<String>,
    #[serde(default)]
    keywords: Vec<String>,
    #[serde(default)]
    expected_duration: String,
    #[serde(default)]
    estimated_cost: String,
}

#[async_trait]
impl IndexLayer for PromptDagLayer {
    fn category(&self) -> IndexCategory {
        IndexCategory::Prompt
    }

    async fn scan(&self, project_root: &Path) -> Result<Vec<IndexEntry>, CatalogError> {
        let mut entries: Vec<IndexEntry> = Vec::new();
        let project_slug = NamingTemplateEngine::detect_project_slug(project_root).await;

        // Candidate registry paths within project_root
        let registry_candidates = [
            project_root.join(".kervan/dags/registry.json"),
            project_root.join(".kervan/fixtures/dag_registry.json"),
            project_root.join("fixtures/dag_registry.json"),
            project_root.join("tests/fixtures/dag_registry.json"),
            project_root.join("kervan-core/tests/fixtures/dag_registry.json"),
        ];

        for reg_path in registry_candidates {
            if !reg_path.exists() {
                continue;
            }

            let reg_content = match fs::read_to_string(&reg_path).await {
                Ok(c) => c,
                Err(_) => continue,
            };

            let parsed: Vec<DagEntryJson> = match serde_json::from_str(&reg_content) {
                Ok(p) => p,
                Err(_) => continue,
            };

            for dag in parsed {
                // Check if the dag_file exists in project_root or as a sibling of reg_path
                let dag_path = if project_root.join(&dag.dag_file).exists() {
                    project_root.join(&dag.dag_file)
                } else if reg_path
                    .parent()
                    .map(|p| p.join(&dag.dag_file).exists())
                    .unwrap_or(false)
                {
                    reg_path.parent().unwrap().join(&dag.dag_file)
                } else {
                    project_root.join(&dag.dag_file)
                };
                let (content_hash, size_bytes, relative_path) = if dag_path.exists() {
                    let bytes = fs::read(&dag_path).await.unwrap_or_default();
                    let mut hasher = Sha256::new();
                    hasher.update(&bytes);
                    (
                        hasher
                            .finalize()
                            .iter()
                            .map(|b| format!("{b:02x}"))
                            .collect::<String>(),
                        bytes.len() as u64,
                        dag_path
                            .strip_prefix(project_root)
                            .unwrap_or(&dag_path)
                            .to_path_buf(),
                    )
                } else {
                    let mut hasher = Sha256::new();
                    hasher.update(dag.intent.as_bytes());
                    hasher.update(dag.dag_file.as_bytes());
                    (
                        hasher
                            .finalize()
                            .iter()
                            .map(|b| format!("{b:02x}"))
                            .collect::<String>(),
                        0u64,
                        PathBuf::from(&dag.dag_file),
                    )
                };

                let urn = IndexEntry::build_urn(IndexCategory::Prompt, &project_slug, &dag.intent);
                if entries.iter().any(|e| e.urn == urn) {
                    continue;
                }

                let provenance = Provenance {
                    project_slug: project_slug.clone(),
                    git_commit: None,
                    git_branch: None,
                    git_dirty: false,
                    team_id: None,
                    agent_id: None,
                    generator_model: None,
                    run_id: None,
                };

                let metadata = serde_json::json!({
                    "intent": dag.intent,
                    "dag_file": dag.dag_file,
                    "display_name": dag.display_name,
                    "description": dag.description,
                    "trigger_phrases": dag.trigger_phrases,
                    "keywords": dag.keywords,
                    "expected_duration": dag.expected_duration,
                    "estimated_cost": dag.estimated_cost,
                });

                entries.push(IndexEntry {
                    urn,
                    category: IndexCategory::Prompt,
                    name: dag.display_name,
                    relative_path,
                    content_hash,
                    size_bytes,
                    created_at: Utc::now(),
                    updated_at: Utc::now(),
                    provenance,
                    metadata,
                });
            }
        }

        // Also scan custom DAG files in .kervan/dags/*.json or dags/*.json
        let dag_dirs = [
            project_root.join(".kervan").join("dags"),
            project_root.join("dags"),
        ];

        for d in dag_dirs {
            if !d.exists() {
                continue;
            }
            if let Ok(mut reader) = fs::read_dir(&d).await {
                while let Ok(Some(entry)) = reader.next_entry().await {
                    let path = entry.path();
                    if path.extension().and_then(|e| e.to_str()) == Some("json")
                        && path.file_name().and_then(|n| n.to_str()) != Some("registry.json")
                    {
                        let filename = path
                            .file_name()
                            .unwrap_or_default()
                            .to_string_lossy()
                            .to_string();
                        let stem = path
                            .file_stem()
                            .unwrap_or_default()
                            .to_string_lossy()
                            .to_string();

                        // Avoid duplicate URNs
                        let urn =
                            IndexEntry::build_urn(IndexCategory::Prompt, &project_slug, &stem);
                        if entries.iter().any(|e| e.urn == urn) {
                            continue;
                        }

                        let bytes = fs::read(&path).await.unwrap_or_default();
                        let mut hasher = Sha256::new();
                        hasher.update(&bytes);
                        let content_hash = hasher
                            .finalize()
                            .iter()
                            .map(|b| format!("{b:02x}"))
                            .collect();
                        let size_bytes = bytes.len() as u64;

                        let relative_path = path
                            .strip_prefix(project_root)
                            .unwrap_or(&path)
                            .to_path_buf();

                        entries.push(IndexEntry {
                            urn,
                            category: IndexCategory::Prompt,
                            name: filename,
                            relative_path,
                            content_hash,
                            size_bytes,
                            created_at: Utc::now(),
                            updated_at: Utc::now(),
                            provenance: Provenance {
                                project_slug: project_slug.clone(),
                                ..Default::default()
                            },
                            metadata: serde_json::json!({ "type": "standalone_dag" }),
                        });
                    }
                }
            }
        }

        Ok(entries)
    }

    async fn check_freshness(&self, entry: &IndexEntry, project_root: &Path) -> FreshnessStatus {
        let full_path = project_root.join(&entry.relative_path);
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
    async fn test_prompt_layer_scan() {
        let temp = tempdir().unwrap();
        let fixtures_dir = temp.path().join("tests").join("fixtures");
        fs::create_dir_all(&fixtures_dir).await.unwrap();

        let registry_json = r#"[
            {
                "intent": "code_review",
                "dag_file": "dags/review.json",
                "display_name": "Code Review Workflow",
                "description": "Automated code review",
                "trigger_phrases": ["review", "audit"],
                "keywords": ["code", "review"],
                "expected_duration": "30s",
                "estimated_cost": "$0.02"
            }
        ]"#;
        fs::write(fixtures_dir.join("dag_registry.json"), registry_json)
            .await
            .unwrap();

        let layer = PromptDagLayer::new();
        let entries = layer.scan(temp.path()).await.unwrap();
        assert_eq!(entries.len(), 1);
        let entry = &entries[0];
        assert_eq!(entry.category, IndexCategory::Prompt);
        assert_eq!(entry.name, "Code Review Workflow");
        assert!(entry.metadata.get("estimated_cost").is_some());
    }
}
