use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use super::entry::IndexCategory;

/// Comprehensive freshness classification for a catalog entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", content = "details", rename_all = "snake_case")]
pub enum FreshnessStatus {
    /// Asset is up-to-date with underlying source code, inputs, and environment.
    Fresh,
    /// Asset is stale due to git changes, modified working tree, or mtime mismatch.
    Stale(StalenessReason),
    /// Asset exceeded its maximum configured time-to-live.
    Expired { elapsed_secs: u64, ttl_secs: u64 },
    /// Asset's upstream DAG dependencies have changed or are invalid.
    Dirty { upstream_urns: Vec<String> },
    /// Physical file is missing from expected disk location.
    Missing,
}

impl FreshnessStatus {
    pub fn is_fresh(&self) -> bool {
        matches!(self, FreshnessStatus::Fresh)
    }
}

/// The specific cause explaining why an entry is stale.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "reason", rename_all = "snake_case")]
pub enum StalenessReason {
    GitDelta {
        base_sha: String,
        head_sha: String,
        affected_files: Vec<String>,
    },
    WorkingTreeDirty {
        modified_files: Vec<String>,
    },
    MtimeOutdated {
        source_file: String,
        source_mtime: DateTime<Utc>,
        artifact_created: DateTime<Utc>,
    },
    ContentMismatch {
        expected_hash: String,
        actual_hash: String,
    },
    UpstreamModified {
        upstream_urn: String,
    },
    PolicyViolation {
        message: String,
    },
}

/// Rules governing when a catalog entry transitions from Fresh to Stale/Expired.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FreshnessPolicy {
    /// Glob patterns of source files that invalidate this item if modified (e.g. `["src/**", "Cargo.lock"]`).
    pub scope_paths: Vec<String>,
    /// Maximum time-to-live in seconds before requiring a refresh.
    pub ttl_secs: Option<u64>,
    /// Whether Git branch divergence triggers invalidation.
    pub invalidate_on_branch_change: bool,
    /// Whether uncommitted working tree edits trigger invalidation.
    pub check_working_tree: bool,
}

impl Default for FreshnessPolicy {
    fn default() -> Self {
        Self {
            scope_paths: vec![
                "src/**".to_string(),
                "Cargo.toml".to_string(),
                "Cargo.lock".to_string(),
            ],
            ttl_secs: Some(7 * 24 * 3600), // 7 days
            invalidate_on_branch_change: true,
            check_working_tree: true,
        }
    }
}

impl FreshnessPolicy {
    /// Construct default policy tailored for each category.
    pub fn default_for_category(category: IndexCategory) -> Self {
        match category {
            IndexCategory::Artifact => Self {
                scope_paths: vec![
                    "src/**".to_string(),
                    "Cargo.toml".to_string(),
                    "Cargo.lock".to_string(),
                    "package.json".to_string(),
                ],
                ttl_secs: Some(7 * 24 * 3600), // 7 days
                invalidate_on_branch_change: true,
                check_working_tree: true,
            },
            IndexCategory::Skill => Self {
                scope_paths: vec!["**/SKILL.md".to_string(), "skills/**".to_string()],
                ttl_secs: None,
                invalidate_on_branch_change: false,
                check_working_tree: true,
            },
            IndexCategory::Prompt => Self {
                scope_paths: vec![
                    "tests/fixtures/**/*.json".to_string(),
                    "dags/**/*.json".to_string(),
                ],
                ttl_secs: None,
                invalidate_on_branch_change: false,
                check_working_tree: true,
            },
            IndexCategory::Plugin => Self {
                scope_paths: vec![],
                ttl_secs: None,
                invalidate_on_branch_change: false,
                check_working_tree: false,
            },
            IndexCategory::Memory => Self {
                scope_paths: vec![],
                ttl_secs: Some(30 * 24 * 3600), // 30 days
                invalidate_on_branch_change: false,
                check_working_tree: false,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_freshness_status_serialization() {
        let status = FreshnessStatus::Stale(StalenessReason::GitDelta {
            base_sha: "abcd123".to_string(),
            head_sha: "ef01234".to_string(),
            affected_files: vec!["src/main.rs".to_string()],
        });

        let json = serde_json::to_string(&status).unwrap();
        assert!(json.contains("\"status\":\"stale\""));
        assert!(json.contains("\"reason\":\"git_delta\""));

        let deserialized: FreshnessStatus = serde_json::from_str(&json).unwrap();
        assert_eq!(status, deserialized);
        assert!(!status.is_fresh());
        assert!(FreshnessStatus::Fresh.is_fresh());
    }

    #[test]
    fn test_category_policies() {
        let artifact_policy = FreshnessPolicy::default_for_category(IndexCategory::Artifact);
        assert!(artifact_policy.invalidate_on_branch_change);
        assert_eq!(artifact_policy.ttl_secs, Some(7 * 24 * 3600));

        let skill_policy = FreshnessPolicy::default_for_category(IndexCategory::Skill);
        assert!(!skill_policy.invalidate_on_branch_change);
        assert!(skill_policy
            .scope_paths
            .contains(&"**/SKILL.md".to_string()));
    }
}
