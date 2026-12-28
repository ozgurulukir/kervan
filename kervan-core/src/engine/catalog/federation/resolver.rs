//! Project resolver for federated multi-project catalog.
//! Maps project slugs and URNs to workspace paths and catalog stores.

use std::path::{Path, PathBuf};

use crate::engine::catalog::entry::IndexEntry;
use crate::engine::catalog::CatalogError;

/// Extract the project slug from a canonical URN (`urn:kervan:<category>:<project>:<id>`).
pub fn extract_project_from_urn(urn: &str) -> Result<String, CatalogError> {
    let (_, project, _) = IndexEntry::parse_urn(urn)?;
    Ok(project)
}

/// Resolve the project slug and resource ID from a canonical URN (`urn:kervan:<category>:<project>:<id>`).
pub fn resolve_project_and_id(urn: &str) -> Result<(String, String), CatalogError> {
    let (_, project, id) = IndexEntry::parse_urn(urn)?;
    Ok((project, id))
}

/// Discover the catalog store path (.kervan/catalog-events.db or .kervan/catalog.jsonl)
/// for a project workspace directory.
pub fn locate_catalog_db(project_cwd: &Path) -> Option<PathBuf> {
    let kervan_dir = project_cwd.join(".kervan");
    let events_db = kervan_dir.join("catalog-events.db");
    if events_db.exists() {
        return Some(events_db);
    }
    let catalog_jsonl = kervan_dir.join("catalog.jsonl");
    if catalog_jsonl.exists() {
        return Some(catalog_jsonl);
    }
    None
}
