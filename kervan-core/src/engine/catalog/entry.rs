use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fmt;
use std::path::PathBuf;
use std::str::FromStr;

use super::CatalogError;
use crate::brand;

/// Categories of items registered in the Kervan central catalog.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IndexCategory {
    Artifact,
    Skill,
    Prompt,
    Plugin,
    Memory,
}

impl fmt::Display for IndexCategory {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            IndexCategory::Artifact => write!(f, "artifact"),
            IndexCategory::Skill => write!(f, "skill"),
            IndexCategory::Prompt => write!(f, "prompt"),
            IndexCategory::Plugin => write!(f, "plugin"),
            IndexCategory::Memory => write!(f, "memory"),
        }
    }
}

impl FromStr for IndexCategory {
    type Err = CatalogError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.to_lowercase().as_str() {
            "artifact" | "artifacts" | "deliverable" | "deliverables" => {
                Ok(IndexCategory::Artifact)
            }
            "skill" | "skills" => Ok(IndexCategory::Skill),
            "prompt" | "prompts" | "dag" => Ok(IndexCategory::Prompt),
            "plugin" | "plugins" | "mcp" => Ok(IndexCategory::Plugin),
            "memory" => Ok(IndexCategory::Memory),
            other => Err(CatalogError::UnknownCategory(other.to_string())),
        }
    }
}

/// Generation and environment context for a catalog entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct Provenance {
    /// Canonical project identifier (e.g., git repo name or folder slug).
    pub project_slug: String,
    /// Git commit SHA at generation time, if available.
    pub git_commit: Option<String>,
    /// Active git branch at generation time, if available.
    pub git_branch: Option<String>,
    /// Whether there were uncommitted modifications in the working tree.
    #[serde(default)]
    pub git_dirty: bool,
    /// Identifier of the team run that generated this entry.
    pub team_id: Option<String>,
    /// Identifier of the specific sub-agent that produced this entry.
    pub agent_id: Option<String>,
    /// Model name used to generate the output (e.g. "gemini-2.5-flash").
    pub generator_model: Option<String>,
    /// Execution run or wave ID.
    pub run_id: Option<String>,
}

/// A single item tracked by the Kervan central catalog.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IndexEntry {
    /// Deterministic universal identifier: `urn:kervan:<category>:<project>:<id>`.
    pub urn: String,
    /// Subsystem category.
    pub category: IndexCategory,
    /// Human-readable title or label.
    pub name: String,
    /// Path relative to the project workspace root.
    pub relative_path: PathBuf,
    /// SHA-256 hexadecimal hash of the content.
    pub content_hash: String,
    /// File size in bytes.
    pub size_bytes: u64,
    /// Creation timestamp.
    pub created_at: DateTime<Utc>,
    /// Last update timestamp.
    pub updated_at: DateTime<Utc>,
    /// Originating context and environment.
    pub provenance: Provenance,
    /// Additional category-specific metadata.
    #[serde(default = "default_empty_json")]
    pub metadata: serde_json::Value,
}

fn default_empty_json() -> serde_json::Value {
    serde_json::Value::Object(serde_json::Map::new())
}

impl IndexEntry {
    /// Build a canonical URN following the `urn:kervan:<category>:<project>:<id>` format.
    pub fn build_urn(category: IndexCategory, project: &str, resource_id: &str) -> String {
        let clean_project = sanitize_urn_part(project);
        let clean_id = sanitize_urn_part(resource_id);
        format!(
            "{}{}:{}:{}",
            brand::URN_NAMESPACE,
            category,
            clean_project,
            clean_id
        )
    }

    /// Parse a canonical URN into its constituent components: (Category, ProjectSlug, ResourceId).
    pub fn parse_urn(urn: &str) -> Result<(IndexCategory, String, String), CatalogError> {
        let parts: Vec<&str> = urn.split(':').collect();
        if parts.len() < 5 || parts[0] != "urn" || parts[1] != brand::BRAND_NAME {
            return Err(CatalogError::InvalidUrn(format!(
                "Expected '{}<category>:<project>:<id>', got '{}'",
                brand::URN_NAMESPACE,
                urn
            )));
        }

        let category = IndexCategory::from_str(parts[2])?;
        let project = parts[3].to_string();
        let resource_id = parts[4..].join(":");

        if project.is_empty() || resource_id.is_empty() {
            return Err(CatalogError::InvalidUrn(format!(
                "Project or resource_id cannot be empty in URN '{}'",
                urn
            )));
        }

        Ok((category, project, resource_id))
    }

    /// Compute SHA-256 hexadecimal digest for raw content.
    pub fn compute_sha256(content: &[u8]) -> String {
        let mut hasher = Sha256::new();
        hasher.update(content);
        hasher
            .finalize()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect()
    }
}

/// Sanitize an arbitrary string so it is valid in a URN path segment.
fn sanitize_urn_part(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.' {
            out.push(c);
        } else if c == '/' || c == '\\' || c == ' ' {
            out.push('-');
        }
    }
    let trimmed = out.trim_matches('-');
    if trimmed.is_empty() {
        "default".to_string()
    } else {
        trimmed.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_category_parsing_and_display() {
        assert_eq!(
            IndexCategory::from_str("artifact").unwrap(),
            IndexCategory::Artifact
        );
        assert_eq!(
            IndexCategory::from_str("SKILL").unwrap(),
            IndexCategory::Skill
        );
        assert_eq!(
            IndexCategory::from_str("prompts").unwrap(),
            IndexCategory::Prompt
        );
        assert_eq!(
            IndexCategory::from_str("plugin").unwrap(),
            IndexCategory::Plugin
        );
        assert_eq!(
            IndexCategory::from_str("memory").unwrap(),
            IndexCategory::Memory
        );
        assert!(IndexCategory::from_str("unknown_cat").is_err());
        assert_eq!(IndexCategory::Artifact.to_string(), "artifact");
    }

    #[test]
    fn test_urn_building_and_parsing() {
        let urn = IndexEntry::build_urn(
            IndexCategory::Artifact,
            "kervan-personal",
            "fe1ed9b/final-doc.html",
        );
        assert_eq!(
            urn,
            "urn:kervan:artifact:kervan-personal:fe1ed9b-final-doc.html"
        );

        let (cat, project, res_id) = IndexEntry::parse_urn(&urn).unwrap();
        assert_eq!(cat, IndexCategory::Artifact);
        assert_eq!(project, "kervan-personal");
        assert_eq!(res_id, "fe1ed9b-final-doc.html");
    }

    #[test]
    fn test_parse_urn_invalid() {
        assert!(IndexEntry::parse_urn("not-a-urn").is_err());
        assert!(IndexEntry::parse_urn("urn:other:artifact:proj:id").is_err());
        assert!(IndexEntry::parse_urn("urn:kervan:unknown_category:proj:id").is_err());
        assert!(IndexEntry::parse_urn("urn:kervan:artifact::id").is_err());
    }

    #[test]
    fn test_compute_sha256() {
        let data = b"hello kervan";
        let hash = IndexEntry::compute_sha256(data);
        assert_eq!(hash.len(), 64);
        assert!(hash.chars().all(|c| c.is_ascii_hexdigit()));
        // Deterministic
        assert_eq!(hash, IndexEntry::compute_sha256(data));
    }
}
