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
use crate::discovery::skills::discover_skills;

/// Ecosystem adapter for skill definition files (`SKILL.md` or `skill.md`).
pub struct SkillLayer;

impl Default for SkillLayer {
    fn default() -> Self {
        Self::new()
    }
}

impl SkillLayer {
    pub fn new() -> Self {
        Self
    }
}

#[async_trait]
impl IndexLayer for SkillLayer {
    fn category(&self) -> IndexCategory {
        IndexCategory::Skill
    }

    async fn scan(&self, project_root: &Path) -> Result<Vec<IndexEntry>, CatalogError> {
        let mut entries = Vec::new();
        let project_slug = NamingTemplateEngine::detect_project_slug(project_root).await;

        // Discover skills via standard discovery engine
        let discovered = discover_skills(project_root).await;

        for skill in discovered {
            let skill_path = PathBuf::from(&skill.path);
            if !skill_path.exists() {
                continue;
            }

            let content = match fs::read(&skill_path).await {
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

            let relative_path = skill_path
                .strip_prefix(project_root)
                .map(|p| p.to_path_buf())
                .unwrap_or_else(|_| skill_path.clone());

            let urn = IndexEntry::build_urn(IndexCategory::Skill, &project_slug, &skill.name);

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
                "source": skill.source,
                "description": skill.description.unwrap_or_default(),
                "absolute_path": skill.path,
            });

            entries.push(IndexEntry {
                urn,
                category: IndexCategory::Skill,
                name: skill.name,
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
            Ok(bytes) => bytes,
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
        // Skills are source assets, not ephemeral runs, so prune is non-destructive
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[tokio::test]
    async fn test_skill_layer_scan_and_freshness() {
        let temp = tempdir().unwrap();
        let skills_dir = temp
            .path()
            .join(".kervan")
            .join("skills")
            .join("code-review");
        fs::create_dir_all(&skills_dir).await.unwrap();

        let skill_file = skills_dir.join("SKILL.md");
        fs::write(
            &skill_file,
            "---\ndescription: Performs automated code reviews.\n---\n\n# Code Review Skill\nPerforms automated code reviews.",
        )
        .await
        .unwrap();

        // #323 lenient validation: a directory-format skill without
        // parseable frontmatter is skipped by discovery, so it must not
        // surface as a catalog entry (pinning that rule at this layer).
        let frontmatterless_dir = temp
            .path()
            .join(".kervan")
            .join("skills")
            .join("no-frontmatter-fixture");
        fs::create_dir_all(&frontmatterless_dir).await.unwrap();
        fs::write(
            frontmatterless_dir.join("SKILL.md"),
            "# Frontmatterless Fixture\nNo frontmatter block here.",
        )
        .await
        .unwrap();

        let layer = SkillLayer::new();
        let entries = layer.scan(temp.path()).await.unwrap();
        let entry = entries
            .iter()
            .find(|e| e.name == "code-review")
            .expect("code-review skill should be discovered");
        assert_eq!(entry.category, IndexCategory::Skill);
        assert!(
            !entries.iter().any(|e| e.name == "no-frontmatter-fixture"),
            "frontmatter-less dir-format skill should be skipped, not indexed"
        );

        let status = layer.check_freshness(entry, temp.path()).await;
        assert_eq!(status, FreshnessStatus::Fresh);

        // Edit the file to cause a hash mismatch
        fs::write(&skill_file, "# Modified Code Review Skill")
            .await
            .unwrap();
        let stale_status = layer.check_freshness(entry, temp.path()).await;
        assert!(!stale_status.is_fresh());
    }
}
