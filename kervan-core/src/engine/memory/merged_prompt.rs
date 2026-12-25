//! Merged global+project prompt memory (#1367).
//!
//! Decision (recorded here and in `docs/internals/memory.md`): when a
//! session cwd resolves to a project store, the prompt fragment MERGES
//! the global and project stores instead of replacing global with
//! project. Layout: the global fragment renders exactly as before
//! (header meter, `##` category groups, omitted note, endpoint repeat
//! when enabled), then a `## Project memory` section follows with `###`
//! category groups and its own omitted note. The query-relevant
//! prefetch block (#1363) precedes both and is scored across both
//! stores under its one shared budget.
//!
//! Budgets: the global section keeps the full configured
//! `memory.prompt_char_budget` (default 6000) and renders first, so the
//! project allowance can never starve global groups below their floor.
//! The project allowance is [`PROJECT_PROMPT_CHAR_BUDGET`] (2000 chars),
//! additionally capped by the global budget so a small configured
//! budget scales both sections down together. Prefetch keeps its own
//! independent 1500-char cap, as before (#1363).

use super::decay::DecayConfig;
use super::prompt_memory::{RELEVANT_PREFETCH_CHAR_BUDGET, RELEVANT_PREFETCH_MIN_SCORE};
use super::search::score_entries_with_temporal;
use super::store::{MemoryEntry, MemoryStore};

/// Character allowance for the project section of the merged fragment
/// (#1367), in the same char accounting as `prompt_char_budget`.
pub const PROJECT_PROMPT_CHAR_BUDGET: usize = 2000;

/// Project allowance for a given global prompt budget: the documented
/// cap, never more than the operator's configured global budget.
pub fn project_prompt_char_budget(global_budget: usize) -> usize {
    PROJECT_PROMPT_CHAR_BUDGET.min(global_budget)
}

/// The merged prompt blocks plus shown ids split by owning store, so
/// prompt-shown reinforcement (`record_recall`) boosts each entry on
/// the store that actually holds it.
#[derive(Clone, Debug, Default)]
pub struct MergedPromptMemory {
    /// Prefetch block (when rendered) directly before the merged
    /// fragment, mirroring `PromptMemory::append_text` order.
    pub append_text: Option<String>,
    pub global_shown_ids: Vec<String>,
    pub project_shown_ids: Vec<String>,
}

/// Build the merged prompt memory for one query (#1367).
///
/// `project` is the store resolved for the session cwd (or a spawn-time
/// override store). When it is the global store itself — same instance
/// or same backing file — this delegates to the single-store path, so
/// cwds without a project `.kervan/` (registry folding, #571) render
/// byte-identically to before. `None` when nothing renders.
pub async fn build_merged_prompt_memory(
    global: &MemoryStore,
    project: &MemoryStore,
    query: Option<&str>,
) -> Option<MergedPromptMemory> {
    if std::ptr::eq(global, project) || global.file_path().await == project.file_path().await {
        let memory = global.build_prompt_memory(query).await?;
        return Some(MergedPromptMemory {
            append_text: memory.append_text(),
            global_shown_ids: memory.shown_ids,
            project_shown_ids: Vec::new(),
        });
    }

    let global_config = global.decay_config();
    let mut project_config = project.decay_config();
    project_config.prompt_char_budget =
        project_prompt_char_budget(global_config.prompt_char_budget);
    project_config.endpoint_repeat = false;

    let global_fragment = global
        .build_prompt_fragment_detailed_with(&global_config)
        .await;
    let project_fragment = project
        .build_project_prompt_fragment_with(&project_config)
        .await;

    let (prefetch_text, prefetch_global_ids, prefetch_project_ids) =
        if global_config.relevant_prefetch {
            match query {
                Some(q) if !q.trim().is_empty() => {
                    merged_prefetch(
                        global,
                        project,
                        &global_config,
                        &project_config,
                        q,
                        &global_fragment,
                        &project_fragment,
                    )
                    .await
                }
                _ => (None, Vec::new(), Vec::new()),
            }
        } else {
            (None, Vec::new(), Vec::new())
        };

    let mut global_shown_ids = global_fragment
        .as_ref()
        .map(|f| f.shown_ids.clone())
        .unwrap_or_default();
    global_shown_ids.extend(prefetch_global_ids);
    let mut project_shown_ids = project_fragment
        .as_ref()
        .map(|f| f.shown_ids.clone())
        .unwrap_or_default();
    project_shown_ids.extend(prefetch_project_ids);

    let fragment_text = match (&global_fragment, &project_fragment) {
        (Some(g), Some(p)) => Some(format!("{}\n\n{}", g.text, p.text)),
        (Some(g), None) => Some(g.text.clone()),
        (None, Some(p)) => Some(p.text.clone()),
        (None, None) => None,
    };

    let mut blocks = Vec::new();
    if let Some(text) = prefetch_text {
        blocks.push(text);
    }
    if let Some(text) = fragment_text {
        blocks.push(text);
    }
    if blocks.is_empty() {
        return None;
    }
    Some(MergedPromptMemory {
        append_text: Some(blocks.join("\n\n")),
        global_shown_ids,
        project_shown_ids,
    })
}

/// Query-relevant prefetch across both stores (#1367): one shared
/// [`RELEVANT_PREFETCH_CHAR_BUDGET`], excluding ids already shown in
/// the owning store's fragment. Returns the rendered block (if any
/// hit clears [`RELEVANT_PREFETCH_MIN_SCORE`]) and the shown ids split
/// by owning store.
async fn merged_prefetch(
    global: &MemoryStore,
    project: &MemoryStore,
    global_config: &DecayConfig,
    project_config: &DecayConfig,
    query: &str,
    global_fragment: &Option<super::prompt_memory::PromptFragment>,
    project_fragment: &Option<super::prompt_memory::PromptFragment>,
) -> (Option<String>, Vec<String>, Vec<String>) {
    // Snapshots are taken after the fragments above, from the same
    // exclusion ids the caller renders — a concurrent write between
    // fragment and prefetch can only add unscored candidates, never
    // double-render a fragment-shown entry.
    let global_entries = global.entries.lock().await.clone();
    let project_entries = project.entries.lock().await.clone();
    let global_exclude: Vec<String> = global_fragment
        .as_ref()
        .map(|f| f.shown_ids.clone())
        .unwrap_or_default();
    let project_exclude: Vec<String> = project_fragment
        .as_ref()
        .map(|f| f.shown_ids.clone())
        .unwrap_or_default();

    // Global candidates first so the stable score sort breaks ties in
    // global's favour (the floor guarantee, applied to prefetch too).
    let mut candidates: Vec<(f64, MemoryEntry, bool)> = score_entries_with_temporal(
        &global_entries,
        query,
        None,
        false,
        usize::MAX,
        global_config.temporal_enabled,
    )
    .into_iter()
    .map(|(score, entry)| (score, entry, false))
    .collect();
    candidates.extend(
        score_entries_with_temporal(
            &project_entries,
            query,
            None,
            false,
            usize::MAX,
            project_config.temporal_enabled,
        )
        .into_iter()
        .map(|(score, entry)| (score, entry, true)),
    );
    candidates.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));

    let mut lines: Vec<String> = Vec::new();
    let mut global_ids: Vec<String> = Vec::new();
    let mut project_ids: Vec<String> = Vec::new();
    let mut used = 0usize;
    for (score, entry, is_project) in &candidates {
        if *score <= RELEVANT_PREFETCH_MIN_SCORE {
            continue;
        }
        let exclude = if *is_project {
            &project_exclude
        } else {
            &global_exclude
        };
        if entry.content.trim().is_empty() || exclude.iter().any(|id| id == &entry.id) {
            continue;
        }
        let line_len = entry.content.chars().count() + 2; // "- " prefix
        if used + line_len > RELEVANT_PREFETCH_CHAR_BUDGET {
            continue;
        }
        used += line_len;
        lines.push(format!("- {}", entry.content));
        if *is_project {
            project_ids.push(entry.id.clone());
        } else {
            global_ids.push(entry.id.clone());
        }
    }
    if lines.is_empty() {
        return (None, Vec::new(), Vec::new());
    }
    let mut parts = vec!["## Relevant memory".to_string()];
    parts.extend(lines);
    (Some(parts.join("\n")), global_ids, project_ids)
}

#[cfg(test)]
#[path = "merged_prompt_tests.rs"]
mod tests;
