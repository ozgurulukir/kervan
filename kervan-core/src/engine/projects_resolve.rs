//! Shared project query resolution (#1437).
//!
//! One algorithm serves `ProjectTool`, IPC (`projectsStatus`, `projectsSwitch`,
//! `projectsRemove`), `TeamTool`, and the federated catalog. Every matching
//! stage fails closed on ambiguity with the candidate ids listed, so no query
//! can silently select a different project on another surface.

use super::ProjectEntry;

/// Display order shared by `list`, 1-based index resolution, and removal.
pub(super) fn ordered_entries(entries: &[ProjectEntry]) -> Vec<ProjectEntry> {
    let mut ordered = entries.to_vec();
    ordered.sort_by(|a, b| {
        b.last_accessed
            .cmp(&a.last_accessed)
            .then_with(|| b.created_at.cmp(&a.created_at))
            .then_with(|| a.id.cmp(&b.id))
    });
    ordered
}

/// Error naming every candidate id for an ambiguous match.
pub(super) fn ambiguous_error(kind: &str, query: &str, matches: &[&ProjectEntry]) -> String {
    let ids: Vec<&str> = matches.iter().map(|e| e.id.as_str()).collect();
    format!(
        "Ambiguous project {} '{}', matches {} projects: {}",
        kind,
        query,
        matches.len(),
        ids.join(", ")
    )
}

/// Whether a `find_project` error is an ambiguity failure. Surfaces that have
/// a legacy unregistered-directory fallback must not take it on ambiguity,
/// which would silently select a workspace outside the candidate set (#1437).
pub fn is_ambiguous_error(err: &str) -> bool {
    err.starts_with("Ambiguous project ")
}

/// Resolve a flexible query:
/// 1. Exact ID (wins over prefix, so an id that is another id's prefix is unambiguous)
/// 2. Unique ID prefix (ambiguity fails closed with candidate ids)
/// 3. Exact CWD match
/// 4. Directory basename (case-insensitive)
/// 5. Exact description, then case-insensitive description substring
/// 6. Canonical path match on disk
/// 7. 1-based display index from `ordered_entries`
/// 8. Unique `cwd_identity_hash` prefix (or full `<hash>-surface` session id)
pub(super) fn resolve_project_query(
    entries: &[ProjectEntry],
    query: &str,
) -> Result<ProjectEntry, String> {
    let trimmed = query.trim();
    let trimmed = if trimmed.len() > 1 {
        trimmed.trim_end_matches('/')
    } else {
        trimmed
    };
    if trimmed.is_empty() {
        return Err("Project query cannot be empty".to_string());
    }
    if entries.is_empty() {
        return Err("No projects registered in the workspace registry".to_string());
    }

    // 1. Exact id wins over prefix matching.
    if let Some(entry) = entries.iter().find(|e| e.id == trimmed) {
        return Ok(entry.clone());
    }

    // 2. Unique id prefix; >1 fails closed instead of falling through.
    let id_matches: Vec<&ProjectEntry> = entries
        .iter()
        .filter(|e| e.id.starts_with(trimmed))
        .collect();
    match id_matches.as_slice() {
        [only] => return Ok((*only).clone()),
        [] => {}
        many => return Err(ambiguous_error("id prefix", trimmed, many)),
    }

    // 3. Exact CWD match.
    if let Some(entry) = entries.iter().find(|e| e.cwd == trimmed) {
        return Ok(entry.clone());
    }

    // 4. Directory basename (e.g. "backend" matches ".../backend").
    let basename_matches: Vec<&ProjectEntry> = entries
        .iter()
        .filter(|e| {
            std::path::Path::new(&e.cwd)
                .file_name()
                .and_then(|n| n.to_str())
                .map(|n| n.eq_ignore_ascii_case(trimmed))
                .unwrap_or(false)
        })
        .collect();
    match basename_matches.as_slice() {
        [only] => return Ok((*only).clone()),
        [] => {}
        many => return Err(ambiguous_error("name", trimmed, many)),
    }

    // 5. Description: exact wins over substring; ambiguity fails closed.
    let desc_exact: Vec<&ProjectEntry> = entries
        .iter()
        .filter(|e| e.description.eq_ignore_ascii_case(trimmed))
        .collect();
    match desc_exact.as_slice() {
        [only] => return Ok((*only).clone()),
        [] => {}
        many => return Err(ambiguous_error("description", trimmed, many)),
    }

    let lowered = trimmed.to_lowercase();
    let desc_contains: Vec<&ProjectEntry> = entries
        .iter()
        .filter(|e| e.description.to_lowercase().contains(&lowered))
        .collect();
    match desc_contains.as_slice() {
        [only] => return Ok((*only).clone()),
        [] => {}
        many => return Err(ambiguous_error("description", trimmed, many)),
    }

    // 6. Canonical path match on disk.
    if let Ok(canon) = std::fs::canonicalize(trimmed) {
        let canon_str = canon.to_string_lossy();
        let canon_matches: Vec<&ProjectEntry> = entries
            .iter()
            .filter(|e| e.cwd == canon_str.as_ref())
            .collect();
        match canon_matches.as_slice() {
            [only] => return Ok((*only).clone()),
            [] => {}
            many => return Err(ambiguous_error("canonical path", trimmed, many)),
        }
    }

    // 7. 1-based display index, matching `/projects list` and `projectsRemove`.
    if let Ok(idx) = trimmed.parse::<usize>() {
        let ordered = ordered_entries(entries);
        if idx >= 1 && idx <= ordered.len() {
            return Ok(ordered[idx - 1].clone());
        }
    }

    // 8. cwd identity hash prefix (also accepts a full `<hash>-surface` id).
    let prefix_hash = trimmed.split_once('-').map(|(h, _)| h).unwrap_or(trimmed);
    if !prefix_hash.is_empty() {
        let hash_matches: Vec<&ProjectEntry> = entries
            .iter()
            .filter(|e| {
                let hash = crate::engine::transcript::cwd_identity_hash(&e.cwd);
                hash.starts_with(prefix_hash) || prefix_hash.starts_with(&hash)
            })
            .collect();
        match hash_matches.as_slice() {
            [only] => return Ok((*only).clone()),
            [] => {}
            many => return Err(ambiguous_error("cwd hash", trimmed, many)),
        }
    }

    Err(format!("No registered project matching '{}'", trimmed))
}

#[cfg(test)]
#[path = "projects_resolve_tests.rs"]
mod tests;
