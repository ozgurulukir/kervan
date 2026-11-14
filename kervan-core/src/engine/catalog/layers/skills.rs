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
use crate::discovery::skills::discover_skills_gated;
use crate::engine::trust::TrustGateConfig;

/// Ecosystem adapter for skill definition files (`SKILL.md` or `skill.md`).
pub struct SkillLayer {
    /// Snapshot of the workspace trust gate (#330). `None` = no gate snapshot
    /// available: the layer indexes every discovered skill, exactly as the
    /// pre-#330 behavior. `Some(gate)` = project-scope skills of an untrusted
    /// workspace are hidden when `gate.enabled` (fail-closed) and merely
    /// audited in shadow mode; user-scope skills are never gated. This must be
    /// the SAME snapshot the Skill tool and the prompt injection receive, so
    /// the guide's "hide filtered skills entirely" rule holds across surfaces.
    trust: Option<TrustGateConfig>,
}

impl Default for SkillLayer {
    fn default() -> Self {
        Self::new()
    }
}

impl SkillLayer {
    pub fn new() -> Self {
        Self { trust: None }
    }

    /// Attach the workspace trust gate snapshot (#330). Mirrors
    /// `SkillTool::with_trust_gate` so both skill surfaces are gated from one
    /// config read at startup.
    pub fn with_trust_gate(mut self, gate: TrustGateConfig) -> Self {
        self.trust = Some(gate);
        self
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

        // Discover skills via standard discovery engine, gated on the same
        // workspace trust snapshot the Skill tool and prompt injection use
        // (#330): fail-closed hides untrusted project-scope skills from the
        // catalog entirely; shadow mode is unchanged; user-scope skills are
        // never gated.
        let discovered = discover_skills_gated(project_root, self.trust.as_ref()).await;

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
    use crate::engine::trust::{build_entry, TrustGrantVia, TrustScope};
    use tempfile::tempdir;

    /// Unique per-test skill name, so assertions never depend on how many
    /// skills the machine's real user-scope roots contribute (`scan` uses the
    /// real home through `discover_skills`). One shared name is fine: the
    /// tests differ only by gate, and a given `__list__`-style count would be
    /// environment-coupled anyway.
    const GATED_FIXTURE: &str = "gated-fixture-330";

    /// Create `<project>/.kervan/skills/gated-fixture-330/SKILL.md` with
    /// parseable frontmatter (#323 requires it for the directory format).
    async fn write_gated_fixture(project_root: &Path) {
        let dir = project_root
            .join(".kervan")
            .join("skills")
            .join(GATED_FIXTURE);
        fs::create_dir_all(&dir).await.unwrap();
        fs::write(
            dir.join("SKILL.md"),
            "---\ndescription: Fixture pinning the catalog skill layer to the workspace trust gate (#330).\n---\n\n# Gated Fixture 330\n\nTrust-gate fixture body.\n",
        )
        .await
        .unwrap();
    }

    fn indexed(entries: &[IndexEntry], name: &str) -> bool {
        entries.iter().any(|e| e.name == name)
    }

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

    /// #330 (a): fail-closed. With the gate enabled and an empty registry the
    /// workspace is untrusted, so its project-scope skills must be absent from
    /// the catalog — not merely audited (the pre-#330 layer indexed them).
    #[tokio::test]
    async fn enabled_gate_hides_untrusted_project_skill() {
        let temp = tempdir().unwrap();
        write_gated_fixture(temp.path()).await;

        let gate = TrustGateConfig {
            allow_skill_scripts: false,
            enabled: true,
            trusted_workspaces: Vec::new(),
        };
        let entries = SkillLayer::new()
            .with_trust_gate(gate)
            .scan(temp.path())
            .await
            .unwrap();

        assert!(
            !indexed(&entries, GATED_FIXTURE),
            "fail-closed gate must hide an untrusted workspace's project skill from the catalog"
        );
    }

    /// #330 (b): the same fixture appears once the workspace is trusted — the
    /// gate hides unattested workspaces, it does not disable the layer. The
    /// registry entry is built with `build_entry` so its canonical-sha binding
    /// matches what `lookup` computes (git-toplevel anchored).
    #[tokio::test]
    async fn enabled_gate_keeps_trusted_project_skill() {
        let temp = tempdir().unwrap();
        write_gated_fixture(temp.path()).await;

        let gate = TrustGateConfig {
            allow_skill_scripts: false,
            enabled: true,
            trusted_workspaces: vec![build_entry(
                temp.path(),
                TrustScope::ReadOnly,
                TrustGrantVia::Config,
            )],
        };
        let entries = SkillLayer::new()
            .with_trust_gate(gate)
            .scan(temp.path())
            .await
            .unwrap();

        assert!(
            indexed(&entries, GATED_FIXTURE),
            "a trusted workspace's project skill must stay indexed"
        );
    }

    /// #330 (c): shadow mode (`enabled: false`, the default) is zero-delta for
    /// visibility — an untrusted workspace's project skills stay indexed and
    /// only leave an audit record upstream.
    #[tokio::test]
    async fn shadow_gate_keeps_untrusted_project_skill_visible() {
        let temp = tempdir().unwrap();
        write_gated_fixture(temp.path()).await;

        let gate = TrustGateConfig {
            allow_skill_scripts: false,
            enabled: false,
            trusted_workspaces: Vec::new(),
        };
        let entries = SkillLayer::new()
            .with_trust_gate(gate)
            .scan(temp.path())
            .await
            .unwrap();

        assert!(
            indexed(&entries, GATED_FIXTURE),
            "shadow mode must not change catalog visibility"
        );
    }
}
