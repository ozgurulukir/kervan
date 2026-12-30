//! Fleet status report types and human-readable rendering.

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
