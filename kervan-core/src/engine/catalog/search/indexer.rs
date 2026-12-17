//! Document ingestion and bounded excerpt extraction for catalog deliverables.
//!
//! Enforces strict relative-path boundary validation against workspace roots
//! and caps excerpts to `max_doc_bytes` (default 64KB).

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::fs::File;
use std::io::Read;
use std::path::Path;

use crate::engine::catalog::entry::IndexEntry;
use crate::fs_atomic;

/// Ingestion representation of a catalog deliverable.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SearchDocument {
    pub doc_id: String,
    pub project_slug: String,
    pub urn: String,
    pub category: String,
    pub name: String,
    pub path: String,
    pub description: Option<String>,
    pub excerpt: Option<String>,
    pub updated_at: DateTime<Utc>,
    pub is_fresh: bool,
}

impl SearchDocument {
    /// Composite text containing all searchable textual tokens.
    pub fn to_search_text(&self) -> String {
        let mut parts = vec![
            self.urn.as_str(),
            self.name.as_str(),
            self.category.as_str(),
            self.path.as_str(),
        ];
        if let Some(desc) = &self.description {
            parts.push(desc.as_str());
        }
        if let Some(exc) = &self.excerpt {
            parts.push(exc.as_str());
        }
        parts.join(" ")
    }
}

/// Safely extract an excerpt from a deliverable file up to `max_bytes`.
///
/// Strictly guards against directory traversal: relative paths containing
/// parent components (`..`) or absolute paths are rejected.
pub fn extract_excerpt(workspace_root: &Path, rel_path: &str, max_bytes: usize) -> Option<String> {
    let clean = rel_path
        .trim()
        .strip_prefix("./")
        .unwrap_or(rel_path.trim());
    let path_buf = Path::new(clean);

    // Validate in-tree relative boundary
    if fs_atomic::validate_in_tree_rel(path_buf).is_err() {
        return None;
    }

    let root = std::fs::canonicalize(workspace_root).ok()?;
    let full_path = root.join(path_buf);
    // Lexical validation is not enough: an in-tree symlink may escape the
    // workspace. Canonicalize before opening and re-check containment (#1187).
    let canonical = std::fs::canonicalize(&full_path).ok()?;
    if !canonical.starts_with(&root) || !canonical.is_file() {
        return None;
    }

    let mut file = match File::open(&canonical) {
        Ok(f) => f,
        Err(_) => return None,
    };

    let mut buffer = vec![0u8; max_bytes];
    let n = match file.read(&mut buffer) {
        Ok(n) => n,
        Err(_) => return None,
    };

    if n == 0 {
        return None;
    }

    buffer.truncate(n);
    Some(String::from_utf8_lossy(&buffer).to_string())
}

/// Build a `SearchDocument` from a catalog entry and workspace root.
pub fn build_document(
    project_slug: &str,
    workspace_root: &Path,
    entry: &IndexEntry,
    is_fresh: bool,
    max_doc_bytes: usize,
) -> SearchDocument {
    let rel_path_str = entry.relative_path.to_string_lossy().to_string();
    let excerpt = extract_excerpt(workspace_root, &rel_path_str, max_doc_bytes);
    let name = if !entry.name.is_empty() {
        entry.name.clone()
    } else {
        rel_path_str
            .trim_end_matches(['/', '\\'])
            .rsplit(['/', '\\'])
            .next()
            .filter(|s| !s.is_empty())
            .unwrap_or(&rel_path_str)
            .to_string()
    };

    let description = entry
        .metadata
        .get("description")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());

    SearchDocument {
        doc_id: entry.urn.clone(),
        project_slug: project_slug.to_string(),
        urn: entry.urn.clone(),
        category: entry.category.to_string(),
        name,
        path: rel_path_str,
        description,
        excerpt,
        updated_at: entry.updated_at,
        is_fresh,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::catalog::entry::{IndexCategory, Provenance};
    use serde_json::json;
    use std::fs;
    use std::path::PathBuf;
    use tempfile::tempdir;

    #[test]
    fn test_extract_excerpt_safely_reads_file() {
        let temp = tempdir().unwrap();
        let file_path = temp.path().join("spec.md");
        fs::write(&file_path, "RFC 42: Protocol specification and details").unwrap();

        let excerpt = extract_excerpt(temp.path(), "spec.md", 1024);
        assert_eq!(
            excerpt,
            Some("RFC 42: Protocol specification and details".to_string())
        );
    }

    #[test]
    fn test_extract_excerpt_rejects_parent_traversal() {
        let temp = tempdir().unwrap();
        let sub = temp.path().join("sub");
        fs::create_dir_all(&sub).unwrap();

        let file_path = temp.path().join("secret.txt");
        fs::write(&file_path, "secret content").unwrap();

        // Attempt traversal
        let excerpt = extract_excerpt(&sub, "../secret.txt", 1024);
        assert!(excerpt.is_none(), "parent directory traversal must fail");
    }

    #[test]
    fn test_build_document() {
        let temp = tempdir().unwrap();
        let file_path = temp.path().join("jwt.rs");
        fs::write(&file_path, "pub fn verify_jwt() {}").unwrap();

        let entry = IndexEntry {
            urn: "urn:kervan:artifact:auth:jwt.rs".to_string(),
            category: IndexCategory::Artifact,
            name: "jwt_auth".to_string(),
            relative_path: PathBuf::from("jwt.rs"),
            content_hash: "abc123".to_string(),
            size_bytes: 22,
            created_at: Utc::now(),
            updated_at: Utc::now(),
            provenance: Provenance::default(),
            metadata: json!({ "description": "Verifies token signatures" }),
        };

        let doc = build_document("auth-service", temp.path(), &entry, true, 64 * 1024);
        assert_eq!(doc.project_slug, "auth-service");
        assert_eq!(doc.urn, "urn:kervan:artifact:auth:jwt.rs");
        assert!(doc.to_search_text().contains("verify_jwt"));
        assert!(doc.to_search_text().contains("Verifies token signatures"));
    }

    #[test]
    fn test_build_document_windows_backslash_fallback_name() {
        let temp = tempdir().unwrap();
        let entry = IndexEntry {
            urn: "urn:kervan:artifact:docs:design.md".to_string(),
            category: IndexCategory::Artifact,
            name: String::new(),
            relative_path: PathBuf::from(r"docs\specs\design.md\"),
            content_hash: "def456".to_string(),
            size_bytes: 0,
            created_at: Utc::now(),
            updated_at: Utc::now(),
            provenance: Provenance::default(),
            metadata: json!({}),
        };

        let doc = build_document("docs-svc", temp.path(), &entry, true, 64 * 1024);
        assert_eq!(doc.name, "design.md");
    }
}
