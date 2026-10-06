//! Project resolver for federated multi-project catalog.
//! Maps project slugs and URNs to workspace paths and catalog stores.

use std::path::{Path, PathBuf};

use crate::engine::catalog::entry::IndexEntry;
use crate::engine::catalog::CatalogError;
use crate::engine::projects::ProjectEntry;

/// Extract the project slug from a canonical URN (`urn:baoclaw:<category>:<project>:<id>`).
pub fn extract_project_from_urn(urn: &str) -> Result<String, CatalogError> {
    let (_, project, _) = IndexEntry::parse_urn(urn)?;
    Ok(project)
}

/// Resolve the project slug and resource ID from a canonical URN (`urn:baoclaw:<category>:<project>:<id>`).
pub fn resolve_project_and_id(urn: &str) -> Result<(String, String), CatalogError> {
    let (_, project, id) = IndexEntry::parse_urn(urn)?;
    Ok((project, id))
}

/// Find a project entry in the fleet registry by slug, id, directory name, or description.
pub fn find_project_by_slug<'a>(
    projects: &'a [ProjectEntry],
    slug: &str,
) -> Option<&'a ProjectEntry> {
    let trimmed = slug.trim();
    if trimmed.is_empty() {
        return None;
    }

    // 1. Exact ID match
    if let Some(entry) = projects.iter().find(|p| p.id == trimmed) {
        return Some(entry);
    }

    // 2. Directory basename match (e.g. "shared-lib" matches ".../shared-lib")
    if let Some(entry) = projects.iter().find(|p| {
        Path::new(&p.cwd)
            .file_name()
            .and_then(|n| n.to_str())
            .map(|n| n.eq_ignore_ascii_case(trimmed))
            .unwrap_or(false)
    }) {
        return Some(entry);
    }

    // 3. ID prefix match
    if let Some(entry) = projects.iter().find(|p| p.id.starts_with(trimmed)) {
        return Some(entry);
    }

    // 4. Case-insensitive description match
    if let Some(entry) = projects
        .iter()
        .find(|p| p.description.eq_ignore_ascii_case(trimmed))
    {
        return Some(entry);
    }

    None
}

/// Discover the catalog store path (.baoclaw/catalog-events.db or .baoclaw/catalog.jsonl)
/// for a project workspace directory.
pub fn locate_catalog_db(project_cwd: &Path) -> Option<PathBuf> {
    let baoclaw_dir = project_cwd.join(".baoclaw");
    let events_db = baoclaw_dir.join("catalog-events.db");
    if events_db.exists() {
        return Some(events_db);
    }
    let catalog_jsonl = baoclaw_dir.join("catalog.jsonl");
    if catalog_jsonl.exists() {
        return Some(catalog_jsonl);
    }
    // Return events_db path even if not yet created so store can initialize or report
    Some(events_db)
}
