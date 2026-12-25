//! Prompt-facing memory assembly (#1363): main fragment, query-relevant
//! prefetch block, and shown entry ids. All gated by `DecayConfig` flags
//! defaulting off, so a default prompt is byte-identical to before and
//! building it writes nothing. `MemorySearch` stays read-only (#1194).

use serde_json::Value;

use super::decay::DecayConfig;
use super::search::score_entries_with_temporal;
use super::store::{decayed_score, MemoryCategory, MemoryEntry, MemoryStore};
use super::temporal;
use crate::models::message::{Message, MessageContent};

/// Character budget for the relevant-prefetch block (#1363): smaller
/// than the fragment budget (6000) so a long relevant block cannot
/// starve the curated fragment entries.
pub const RELEVANT_PREFETCH_CHAR_BUDGET: usize = 1500;

/// Minimum keyword score for a prefetch hit (#1363). Scores are
/// `matched_terms / total_terms + 0.25 * importance`, so 0.5 demands
/// roughly half the query terms (or a strong partial match on a short
/// query) — below it the block abstains entirely.
pub const RELEVANT_PREFETCH_MIN_SCORE: f64 = 0.5;

/// The main prompt fragment plus the ids it showed, in ranked order.
#[derive(Clone, Debug)]
pub struct PromptFragment {
    pub text: String,
    pub shown_ids: Vec<String>,
}

/// The relevant-prefetch block plus the ids it showed, in score order.
#[derive(Clone, Debug)]
pub struct RelevantPrefetch {
    pub text: String,
    pub shown_ids: Vec<String>,
}

/// Everything prompt assembly needs from the store for one query:
/// the optional prefetch block, the optional main fragment, and every
/// shown entry id (fragment first, then prefetch, deduplicated).
#[derive(Clone, Debug, Default)]
pub struct PromptMemory {
    pub prefetch: Option<RelevantPrefetch>,
    pub fragment: Option<PromptFragment>,
    pub shown_ids: Vec<String>,
}

impl PromptMemory {
    /// The blocks in prompt order — prefetch directly before the main
    /// fragment — or `None` when neither rendered.
    pub fn append_text(&self) -> Option<String> {
        let mut blocks = Vec::new();
        if let Some(prefetch) = &self.prefetch {
            blocks.push(prefetch.text.clone());
        }
        if let Some(fragment) = &self.fragment {
            blocks.push(fragment.text.clone());
        }
        if blocks.is_empty() {
            None
        } else {
            Some(blocks.join("\n\n"))
        }
    }
}

/// Text of the latest genuine user message (#1363). Uses the same
/// genuine-turn definition as `last_user_message_text` (query_loop.rs):
/// meta reminders, tool-result-carrying turns, and any content array
/// containing a `tool_result` block are skipped. A latest genuine
/// message without text abstains rather than scoring against a stale
/// earlier question.
pub fn latest_user_query(messages: &[Message]) -> Option<String> {
    for msg in messages.iter().rev() {
        let MessageContent::User {
            message,
            is_meta,
            tool_use_result,
        } = &msg.content
        else {
            continue;
        };
        if *is_meta || tool_use_result.is_some() {
            continue;
        }
        if let Value::Array(blocks) = &message.content {
            if blocks
                .iter()
                .any(|b| b.get("type").and_then(|v| v.as_str()) == Some("tool_result"))
            {
                continue;
            }
        }
        let text = match &message.content {
            Value::String(s) => s.clone(),
            Value::Array(blocks) => blocks
                .iter()
                .filter_map(|b| {
                    if b.get("type").and_then(|v| v.as_str()) == Some("text") {
                        b.get("text").and_then(|v| v.as_str())
                    } else {
                        None
                    }
                })
                .collect::<Vec<_>>()
                .join("\n"),
            _ => String::new(),
        };
        if text.trim().is_empty() {
            return None;
        }
        return Some(text);
    }
    None
}

impl MemoryStore {
    /// Build both prompt blocks for one query (#1363), honouring
    /// `endpoint_repeat`/`relevant_prefetch`. `None` when neither
    /// renders, leaving the prompt byte-identical to no store.
    pub async fn build_prompt_memory(&self, query: Option<&str>) -> Option<PromptMemory> {
        let config = self.decay_config();
        // One snapshot feeds both blocks, so a concurrent supersede
        // cannot render the old version in one block and the new
        // version in the other.
        let entries = self.entries.lock().await.clone();
        let fragment = fragment_from_entries(&entries, &config, FragmentSection::LongTerm);
        let prefetch = if config.relevant_prefetch {
            match query {
                Some(q) if !q.trim().is_empty() => {
                    let exclude: Vec<String> = fragment
                        .as_ref()
                        .map(|f| f.shown_ids.clone())
                        .unwrap_or_default();
                    prefetch_from_entries(&entries, &config, q, &exclude)
                }
                _ => None,
            }
        } else {
            None
        };
        if fragment.is_none() && prefetch.is_none() {
            return None;
        }
        let mut shown_ids: Vec<String> = fragment
            .as_ref()
            .map(|f| f.shown_ids.clone())
            .unwrap_or_default();
        if let Some(p) = &prefetch {
            for id in &p.shown_ids {
                if !shown_ids.contains(id) {
                    shown_ids.push(id.clone());
                }
            }
        }
        Some(PromptMemory {
            prefetch,
            fragment,
            shown_ids,
        })
    }

    /// [`build_prompt_fragment_with`](MemoryStore::build_prompt_fragment_with)
    /// plus the shown entry ids, in ranked order (#1363).
    pub async fn build_prompt_fragment_detailed_with(
        &self,
        config: &DecayConfig,
    ) -> Option<PromptFragment> {
        let entries = self.entries.lock().await.clone();
        fragment_from_entries(&entries, config, FragmentSection::LongTerm)
    }

    /// Project-section variant (#1367): rendered under `## Project memory`
    /// with `###` category groups, for the merged global+project fragment
    /// in `merged_prompt.rs`. The caller passes the project allowance as
    /// `config.prompt_char_budget`; endpoint repeat never applies here —
    /// it closes the global section.
    pub(crate) async fn build_project_prompt_fragment_with(
        &self,
        config: &DecayConfig,
    ) -> Option<PromptFragment> {
        let entries = self.entries.lock().await.clone();
        fragment_from_entries(&entries, config, FragmentSection::Project)
    }
}

/// Which prompt section a fragment renders as (#1367): the long-term
/// section keeps the byte-identical pre-merge shape; the project section
/// nests under the merged fragment's `## Project memory` heading.
#[derive(Clone, Copy, PartialEq, Eq)]
enum FragmentSection {
    LongTerm,
    Project,
}

fn fragment_from_entries(
    entries: &[MemoryEntry],
    config: &DecayConfig,
    section: FragmentSection,
) -> Option<PromptFragment> {
    // Validity filtering is config-gated: disabled, `is_visible` is
    // exactly the pre-temporal `!archived` test (#1361).
    let now_iso = chrono::Utc::now().to_rfc3339();
    let candidates: Vec<&super::store::MemoryEntry> = entries
        .iter()
        .filter(|e| {
            temporal::is_visible(e, &now_iso, config.temporal_enabled)
                && !e.content.trim().is_empty()
        })
        .collect();
    if candidates.is_empty() {
        return None;
    }

    // Rank by decayed importance (highest first; stable on ties so file
    // order breaks them deterministically).
    let mut ranked: Vec<(&super::store::MemoryEntry, f64)> = candidates
        .iter()
        .map(|e| (*e, decayed_score(e, config)))
        .collect();
    ranked.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));

    // Greedy budget fill on the ranked order.
    let mut selected: Vec<&super::store::MemoryEntry> = Vec::new();
    let mut used = 0usize;
    for (entry, _) in &ranked {
        // Char (not byte) accounting so the budget means the same thing
        // for CJK content, which costs ~3 bytes per char.
        let line_len = entry.content.chars().count() + 2; // "- " prefix
        if used + line_len > config.prompt_char_budget {
            continue;
        }
        used += line_len;
        selected.push(entry);
    }
    if selected.is_empty() {
        return None;
    }
    // Endpoint redundancy (#1363) counts against the same budget:
    // drop lowest-ranked shown entries until the repeat fits, and
    // skip the repeat when even the top entry alone leaves no
    // room — the header meter below must stay truthful.
    let mut endpoint_line: Option<String> = None;
    if config.endpoint_repeat && section == FragmentSection::LongTerm {
        if let Some(top) = selected.first().copied() {
            let repeat_len = top.content.chars().count() + 2; // "- " prefix
            while selected.len() > 1 && used + repeat_len > config.prompt_char_budget {
                let dropped = selected.pop().expect("len > 1 checked above");
                used -= dropped.content.chars().count() + 2;
            }
            if used + repeat_len <= config.prompt_char_budget {
                used += repeat_len;
                endpoint_line = Some(format!("- {}", top.content));
            }
        }
    }
    let omitted = ranked.len() - selected.len();
    let shown_ids: Vec<String> = selected.iter().map(|e| e.id.clone()).collect();

    let mut parts = Vec::new();
    // The project section (#1367) carries no usage meter of its own: the
    // merged fragment's global header meters the global budget, and the
    // project allowance is a fixed documented cap (merged_prompt.rs).
    parts.push(match section {
        FragmentSection::LongTerm => format!(
            "# Long-term Memory [{}/{} memories · {}/{} chars]\n\n\
             The following are facts, preferences, and decisions remembered from previous conversations. \
             Use them to provide personalized responses.\n",
            selected.len(),
            ranked.len(),
            used,
            config.prompt_char_budget
        ),
        FragmentSection::Project => {
            "## Project memory\n\n\
             The following are facts, preferences, and decisions remembered from previous \
             conversations in this workspace.\n"
                .to_string()
        }
    });

    // Render selected entries grouped by category, in canonical order.
    // Project entries nest one level deeper under their section heading.
    let (fact_t, pref_t, dec_t) = match section {
        FragmentSection::LongTerm => ("## Facts", "## Preferences", "## Decisions"),
        FragmentSection::Project => ("### Facts", "### Preferences", "### Decisions"),
    };
    for (category, title) in [
        (MemoryCategory::Fact, fact_t),
        (MemoryCategory::Preference, pref_t),
        (MemoryCategory::Decision, dec_t),
    ] {
        let group: Vec<&&super::store::MemoryEntry> =
            selected.iter().filter(|e| e.category == category).collect();
        if group.is_empty() {
            continue;
        }
        parts.push(title.to_string());
        for e in group {
            parts.push(format!("- {}", e.content));
        }
    }

    if omitted > 0 {
        parts.push(format!(
            "\n[{} lower-priority memories not shown — recall them with the MemorySearch tool.]",
            omitted
        ));
    }

    // The repeat (when it fit the budget) closes the fragment, so
    // the most important shown entry is both grouped and last.
    if let Some(line) = endpoint_line {
        parts.push(line);
    }

    Some(PromptFragment {
        text: parts.join("\n"),
        shown_ids,
    })
}

impl MemoryStore {
    /// Query-relevant prefetch block (#1363): visible entries above
    /// [`RELEVANT_PREFETCH_MIN_SCORE`], excluding fragment-shown ids,
    /// within [`RELEVANT_PREFETCH_CHAR_BUDGET`]. `None` = abstain.
    pub async fn build_relevant_prefetch_with(
        &self,
        config: &DecayConfig,
        query: &str,
        exclude_ids: &[String],
    ) -> Option<RelevantPrefetch> {
        let entries = self.entries.lock().await.clone();
        prefetch_from_entries(&entries, config, query, exclude_ids)
    }
}

fn prefetch_from_entries(
    entries: &[MemoryEntry],
    config: &DecayConfig,
    query: &str,
    exclude_ids: &[String],
) -> Option<RelevantPrefetch> {
    let scored = score_entries_with_temporal(
        entries,
        query,
        None,
        false,
        usize::MAX,
        config.temporal_enabled,
    );
    let mut shown_ids: Vec<String> = Vec::new();
    let mut lines: Vec<String> = Vec::new();
    let mut used = 0usize;
    for (score, entry) in &scored {
        if *score <= RELEVANT_PREFETCH_MIN_SCORE {
            continue;
        }
        if entry.content.trim().is_empty() || exclude_ids.iter().any(|id| id == &entry.id) {
            continue;
        }
        let line_len = entry.content.chars().count() + 2; // "- " prefix
        if used + line_len > RELEVANT_PREFETCH_CHAR_BUDGET {
            continue;
        }
        used += line_len;
        shown_ids.push(entry.id.clone());
        lines.push(format!("- {}", entry.content));
    }
    if lines.is_empty() {
        return None;
    }
    let mut parts = vec!["## Relevant memory".to_string()];
    parts.extend(lines);
    Some(RelevantPrefetch {
        text: parts.join("\n"),
        shown_ids,
    })
}

#[cfg(test)]
#[path = "prompt_memory_tests.rs"]
mod tests;
