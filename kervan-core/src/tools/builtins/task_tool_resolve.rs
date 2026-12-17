//! Task lookup by id/description (#1194): lifted out of `task_tool.rs` so the
//! containment work keeps the file-length ratchet.

use crate::engine::task_manager::{BackgroundTask, TaskManager};

/// Resolve a task by exact ID, stripped prefix (`task-`, `task_`, `#`),
/// case-insensitive ID, prefix (>= 4 chars), or unique task description.
pub(crate) async fn resolve_task(
    task_manager: &TaskManager,
    query: &str,
) -> Result<BackgroundTask, String> {
    let query_trimmed = query.trim().trim_start_matches('#');
    let query_lower = query_trimmed.to_ascii_lowercase();
    let clean = if query_lower.starts_with("task-") || query_lower.starts_with("task_") {
        &query_trimmed[5..]
    } else {
        query_trimmed
    };
    let tasks = task_manager.list_tasks().await;

    // 1. Exact match by ID
    if let Some(t) = tasks.iter().find(|t| t.id == clean) {
        return Ok(t.clone());
    }
    // 2. Case-insensitive ID match
    if let Some(t) = tasks.iter().find(|t| t.id.eq_ignore_ascii_case(clean)) {
        return Ok(t.clone());
    }
    // 3. Prefix match by ID (if query is at least 4 characters)
    if clean.len() >= 4 {
        let prefix_matches: Vec<_> = tasks
            .iter()
            .filter(|t| {
                t.id.to_ascii_lowercase()
                    .starts_with(&clean.to_ascii_lowercase())
            })
            .collect();
        if prefix_matches.len() == 1 {
            return Ok(prefix_matches[0].clone());
        } else if prefix_matches.len() > 1 {
            return Err(format!(
                "Ambiguous task ID prefix '{}' matches multiple tasks: {}",
                clean,
                prefix_matches
                    .iter()
                    .map(|t| t.id.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
    }
    // 4. Exact/case-insensitive match by task description
    let desc_matches: Vec<_> = tasks
        .iter()
        .filter(|t| t.description.eq_ignore_ascii_case(query.trim()))
        .collect();
    if desc_matches.len() == 1 {
        return Ok(desc_matches[0].clone());
    } else if desc_matches.len() > 1 {
        return Err(format!(
            "Ambiguous task description '{}' matches multiple tasks: {}",
            query,
            desc_matches
                .iter()
                .map(|t| format!("{} ({})", t.description, t.id))
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }

    Err(format!(
            "No background task found with ID or description '{}'. Use TaskTool(operation: 'list') to view active tasks.",
            query
        ))
}
