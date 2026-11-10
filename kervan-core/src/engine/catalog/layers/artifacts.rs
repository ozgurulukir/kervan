use async_trait::async_trait;
use chrono::Utc;
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use tokio::fs;

use super::super::entry::{IndexCategory, IndexEntry, Provenance};
use super::super::freshness::FreshnessEngine;
use super::super::naming::{ArtifactRetention, NamingTemplateEngine};
use super::super::policy::{FreshnessPolicy, FreshnessStatus};
use super::super::CatalogError;
use super::IndexLayer;

/// Ecosystem adapter for managing deliverable artifacts, audit reports,
/// generated plans, and symlink pointers.
pub struct ArtifactLayer {
    retention: ArtifactRetention,
}

impl Default for ArtifactLayer {
    fn default() -> Self {
        Self::new()
    }
}

impl ArtifactLayer {
    pub fn new() -> Self {
        Self {
            retention: ArtifactRetention::default(),
        }
    }

    pub fn with_retention(retention: ArtifactRetention) -> Self {
        Self { retention }
    }
}

#[async_trait]
impl IndexLayer for ArtifactLayer {
    fn category(&self) -> IndexCategory {
        IndexCategory::Artifact
    }

    async fn scan(&self, project_root: &Path) -> Result<Vec<IndexEntry>, CatalogError> {
        let mut entries = Vec::new();
        let candidate_dirs = [
            project_root.join("docs").join("history"),
            project_root.join(".kervan").join("history"),
            project_root.join("artifacts"),
        ];

        let project_slug = NamingTemplateEngine::detect_project_slug(project_root).await;

        for dir in candidate_dirs {
            if !dir.exists() {
                continue;
            }

            let mut dir_reader = match fs::read_dir(&dir).await {
                Ok(r) => r,
                Err(_) => continue,
            };

            while let Ok(Some(entry)) = dir_reader.next_entry().await {
                let path = entry.path();
                let file_type = match entry.file_type().await {
                    Ok(ft) => ft,
                    Err(_) => continue,
                };

                // Skip directories, keep files and symlinks
                if file_type.is_dir() {
                    continue;
                }

                let filename = path
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .to_string();
                // Exclude hidden files or non-content files
                if filename.starts_with('.') {
                    continue;
                }

                let content = match fs::read(&path).await {
                    Ok(bytes) => bytes,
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

                let relative_path = path
                    .strip_prefix(project_root)
                    .unwrap_or(&path)
                    .to_path_buf();
                let resource_id = path
                    .file_stem()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .to_string();

                let urn =
                    IndexEntry::build_urn(IndexCategory::Artifact, &project_slug, &resource_id);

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

                let ext = path
                    .extension()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .to_string();

                let metadata = serde_json::json!({
                    "extension": ext,
                    "is_symlink": file_type.is_symlink(),
                });

                let entry = IndexEntry {
                    urn,
                    category: IndexCategory::Artifact,
                    name: filename,
                    relative_path,
                    content_hash,
                    size_bytes,
                    created_at: Utc::now(),
                    updated_at: Utc::now(),
                    provenance,
                    metadata,
                };

                entries.push(entry);
            }
        }

        Ok(entries)
    }

    async fn check_freshness(&self, entry: &IndexEntry, project_root: &Path) -> FreshnessStatus {
        let engine = FreshnessEngine::new();
        let policy = FreshnessPolicy::default_for_category(IndexCategory::Artifact);
        engine.check_freshness(entry, project_root, &policy).await
    }

    async fn prune(&self, entry: &IndexEntry, project_root: &Path) -> Result<(), CatalogError> {
        let full_path = project_root.join(&entry.relative_path);
        if full_path.exists() || full_path.is_symlink() {
            fs::remove_file(&full_path)
                .await
                .map_err(CatalogError::Io)?;
        }
        Ok(())
    }
}

impl ArtifactLayer {
    /// Prune older historical runs in directory according to retention limits.
    /// Returns the number of files deleted.
    pub async fn prune_directory(&self, dir: &Path) -> Result<usize, CatalogError> {
        if !dir.exists() {
            return Ok(0);
        }

        let mut historical_files: Vec<PathBuf> = Vec::new();
        let mut symlinks: Vec<PathBuf> = Vec::new();
        let mut dir_reader = fs::read_dir(dir).await.map_err(CatalogError::Io)?;

        while let Ok(Some(entry)) = dir_reader.next_entry().await {
            let path = entry.path();
            if let Ok(ft) = entry.file_type().await {
                if ft.is_symlink() || path.to_string_lossy().contains(".latest") {
                    symlinks.push(path);
                } else if ft.is_file() {
                    historical_files.push(path);
                }
            }
        }

        // Sort descending by modified time (newest first)
        historical_files.sort_by(|a, b| {
            let mtime_a = a.metadata().and_then(|m| m.modified()).ok();
            let mtime_b = b.metadata().and_then(|m| m.modified()).ok();
            mtime_b.cmp(&mtime_a)
        });

        let mut deleted = 0;

        // 1. Keep last N historical runs
        let mut to_delete = std::collections::HashSet::new();
        if historical_files.len() > self.retention.keep_last {
            for file in &historical_files[self.retention.keep_last..] {
                to_delete.insert(file.clone());
            }
        }

        // 2. Enforce max_age_days cutoff if specified
        if let Some(max_days) = self.retention.max_age_days {
            let cutoff = std::time::SystemTime::now()
                .checked_sub(std::time::Duration::from_secs(max_days as u64 * 86400));
            if let Some(cutoff_time) = cutoff {
                for file in &historical_files {
                    if let Ok(meta) = file.metadata() {
                        if let Ok(mtime) = meta.modified() {
                            if mtime < cutoff_time {
                                to_delete.insert(file.clone());
                            }
                        }
                    }
                }
            }
        }

        for file in to_delete {
            if fs::remove_file(&file).await.is_ok() {
                deleted += 1;
            }
        }

        // 3. Clean up broken / dangling symlinks
        for file in symlinks {
            if let Ok(target) = fs::read_link(&file).await {
                let resolved = if target.is_relative() {
                    file.parent().unwrap_or(Path::new("")).join(target)
                } else {
                    target
                };
                if !resolved.exists() && fs::remove_file(&file).await.is_ok() {
                    deleted += 1;
                }
            }
        }

        Ok(deleted)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[tokio::test]
    async fn test_artifact_layer_scan_and_prune() {
        let temp = tempdir().unwrap();
        let history_dir = temp.path().join("docs").join("history");
        fs::create_dir_all(&history_dir).await.unwrap();

        let file1 = history_dir.join("report_1.md");
        let file2 = history_dir.join("report_2.md");
        fs::write(&file1, "# Report 1").await.unwrap();
        fs::write(&file2, "# Report 2").await.unwrap();

        let layer = ArtifactLayer::new();
        let entries = layer.scan(temp.path()).await.unwrap();
        assert_eq!(entries.len(), 2);
        assert!(entries.iter().any(|e| e.name == "report_1.md"));

        let pruned = layer.prune_directory(&history_dir).await.unwrap();
        // Since default retention is 10 and we have 2 files, 0 pruned
        assert_eq!(pruned, 0);

        let small_retention = ArtifactLayer::with_retention(ArtifactRetention {
            keep_last: 1,
            max_age_days: None,
        });
        let pruned_small = small_retention.prune_directory(&history_dir).await.unwrap();
        assert_eq!(pruned_small, 1);
    }

    #[tokio::test]
    async fn test_artifact_layer_dangling_symlink_prune() {
        let temp = tempdir().unwrap();
        let history_dir = temp.path().join("docs").join("history");
        fs::create_dir_all(&history_dir).await.unwrap();

        let dangling = history_dir.join("audit.latest.md");
        #[cfg(unix)]
        let target = history_dir.join("nonexistent_run.md");
        #[cfg(unix)]
        std::os::unix::fs::symlink(&target, &dangling).unwrap();

        #[cfg(unix)]
        let layer = ArtifactLayer::new();
        #[cfg(unix)]
        let pruned = layer.prune_directory(&history_dir).await.unwrap();
        #[cfg(unix)]
        assert_eq!(pruned, 1);
        assert!(!dangling.exists());
    }
}
