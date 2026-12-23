//! Fleet-wide catalog status aggregation and reporting across all registered workspaces.

use chrono::Utc;
use serde::{Deserialize, Serialize};

/// Health and deliverable status for a single project in the fleet.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProjectFleetStatus {
    pub project_slug: String,
    pub project_id: String,
    pub cwd: String,
    pub description: String,
    pub artifact_count: usize,
    pub fresh_count: usize,
    pub stale_count: usize,
    pub stale_reasons: Vec<String>,
    pub last_updated: Option<String>,
}

/// Aggregated fleet status report across all projects.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct FleetStatusReport {
    pub projects: Vec<ProjectFleetStatus>,
    pub total_projects: usize,
    pub total_artifacts: usize,
    pub total_fresh: usize,
    pub total_stale: usize,
    /// Distinct logical artifacts in the fleet fold (#208 W5) — the
    /// sha-deduped count across publisher/landing viewpoints, so the same
    /// artifact transferred between nodes counts once. `serde(default)`
    /// keeps older daemon responses deserializable.
    #[serde(default)]
    pub total_logical_artifacts: usize,
    pub generated_at: String,
}

impl FleetStatusReport {
    pub fn new(projects: Vec<ProjectFleetStatus>) -> Self {
        let total_projects = projects.len();
        let total_artifacts = projects.iter().map(|p| p.artifact_count).sum();
        let total_fresh = projects.iter().map(|p| p.fresh_count).sum();
        let total_stale = projects.iter().map(|p| p.stale_count).sum();
        let generated_at = Utc::now().to_rfc3339();

        Self {
            projects,
            total_projects,
            total_artifacts,
            total_fresh,
            total_stale,
            total_logical_artifacts: 0,
            generated_at,
        }
    }

    /// Render human-readable ASCII table for CLI display (`kervan-team catalog fleet`).
    pub fn render_text(&self) -> String {
        let mut out = String::new();
        out.push_str("=== Kervan Fleet Catalog Status ===\n");
        out.push_str(&format!(
            "Projects: {} | Total Deliverables: {} | Fresh: {} | Stale: {} | Logical Artifacts (fleet fold): {}\n\n",
            self.total_projects,
            self.total_artifacts,
            self.total_fresh,
            self.total_stale,
            self.total_logical_artifacts
        ));

        if self.projects.is_empty() {
            out.push_str("No projects registered in fleet (~/.kervan/projects.json).\n");
            return out;
        }

        out.push_str(&format!(
            "{:<16} {:<8} {:<8} {:<8} {:<30}\n",
            "PROJECT", "TOTAL", "FRESH", "STALE", "PATH"
        ));
        out.push_str(&format!("{:-<76}\n", ""));

        for p in &self.projects {
            out.push_str(&format!(
                "{:<16} {:<8} {:<8} {:<8} {:<30}\n",
                p.project_slug, p.artifact_count, p.fresh_count, p.stale_count, p.cwd
            ));
            for reason in &p.stale_reasons {
                out.push_str(&format!("  ⚠ [stale] {}\n", reason));
            }
        }

        out
    }

    /// Render JSON format.
    pub fn render_json(&self) -> String {
        serde_json::to_string_pretty(self).unwrap_or_else(|_| "{}".to_string())
    }
}

use futures::stream::{self, StreamExt};
use std::path::PathBuf;

use crate::engine::catalog::policy::FreshnessStatus;
use crate::engine::catalog::store::FleetVisibility;
use crate::engine::catalog::CatalogError;

use super::FederatedCatalog;

/// Upper bound on concurrent cross-project catalog/memory I/O operations.
/// In `aggregate_fleet_status` this bound nests (8 projects × 8 freshness
/// checks each), so up to 64 freshness checks can run concurrently.
pub const FLEET_IO_CONCURRENCY: usize = 8;

/// Query and aggregate fleet-wide deliverable status across all registered projects.
pub async fn aggregate_fleet_status(
    coordinator: &FederatedCatalog,
) -> Result<FleetStatusReport, CatalogError> {
    let projects = coordinator.registry().list().await;

    let statuses = stream::iter(projects)
        .map(|proj| async move {
            let cwd_path = PathBuf::from(&proj.cwd);
            let slug = proj
                .cwd
                .trim_end_matches(['/', '\\'])
                .rsplit(['/', '\\'])
                .next()
                .filter(|s| !s.is_empty())
                .unwrap_or(&proj.id)
                .to_string();

            let store_res = if let (Some(local_slug), Some(local_store)) =
                (coordinator.local_slug(), coordinator.local_store())
            {
                if local_slug.eq_ignore_ascii_case(&slug)
                    || local_slug.eq_ignore_ascii_case(&proj.id)
                {
                    Ok(local_store.clone())
                } else {
                    coordinator.get_store_for_project(&proj.id).await
                }
            } else {
                coordinator.get_store_for_project(&proj.id).await
            };

            match store_res {
                Ok(store) => {
                    // #208 W7: a local-only workspace never leaks entries into
                    // fleet aggregates — it reports as fleet-absent.
                    if store.fleet_visibility() == FleetVisibility::LocalOnly {
                        return ProjectFleetStatus {
                            project_slug: slug,
                            project_id: proj.id,
                            cwd: proj.cwd,
                            description: proj.description,
                            artifact_count: 0,
                            fresh_count: 0,
                            stale_count: 0,
                            stale_reasons: vec!["Fleet visibility: local-only".to_string()],
                            last_updated: None,
                        };
                    }
                    let entries = store.list_all().await;
                    let artifact_count = entries.len();
                    let mut fresh_count = 0;
                    let mut stale_count = 0;
                    let mut stale_reasons = Vec::new();
                    let mut last_updated = None;

                    let checks = stream::iter(entries)
                        .map(|entry| {
                            let store = store.clone();
                            let cwd_path = cwd_path.clone();
                            async move {
                                let status =
                                    store.check_freshness_local(&entry, &cwd_path, None).await;
                                (entry, status)
                            }
                        })
                        .buffered(FLEET_IO_CONCURRENCY)
                        .collect::<Vec<_>>()
                        .await;

                    for (entry, status) in checks {
                        if last_updated.is_none()
                            || Some(entry.updated_at.to_rfc3339()) > last_updated
                        {
                            last_updated = Some(entry.updated_at.to_rfc3339());
                        }

                        if status.is_fresh() {
                            fresh_count += 1;
                        } else {
                            stale_count += 1;
                            match status {
                                FreshnessStatus::Stale(reason) => {
                                    stale_reasons.push(format!("{}: {:?}", entry.urn, reason));
                                }
                                FreshnessStatus::Expired {
                                    elapsed_secs,
                                    ttl_secs,
                                } => {
                                    stale_reasons.push(format!(
                                        "{}: expired ({}s > {}s)",
                                        entry.urn, elapsed_secs, ttl_secs
                                    ));
                                }
                                FreshnessStatus::Dirty { upstream_urns } => {
                                    stale_reasons.push(format!(
                                        "{}: dirty upstream ({})",
                                        entry.urn,
                                        upstream_urns.join(", ")
                                    ));
                                }
                                FreshnessStatus::Missing => {
                                    stale_reasons
                                        .push(format!("{}: file missing from disk", entry.urn));
                                }
                                FreshnessStatus::Fresh => {}
                            }
                        }
                    }

                    ProjectFleetStatus {
                        project_slug: slug,
                        project_id: proj.id,
                        cwd: proj.cwd,
                        description: proj.description,
                        artifact_count,
                        fresh_count,
                        stale_count,
                        stale_reasons,
                        last_updated,
                    }
                }
                Err(_) => ProjectFleetStatus {
                    project_slug: slug,
                    project_id: proj.id,
                    cwd: proj.cwd,
                    description: proj.description,
                    artifact_count: 0,
                    fresh_count: 0,
                    stale_count: 0,
                    stale_reasons: vec!["Catalog not initialized".to_string()],
                    last_updated: None,
                },
            }
        })
        .buffered(FLEET_IO_CONCURRENCY)
        .collect::<Vec<_>>()
        .await;

    let mut report = FleetStatusReport::new(statuses);
    // #208 W5: the fleet fold's sha-deduped artifact count rides the
    // report so operators see the fleet-wide logical total, not just the
    // per-workspace sums (which double-count transferred artifacts).
    report.total_logical_artifacts = coordinator.fleet_fold_len();
    Ok(report)
}
