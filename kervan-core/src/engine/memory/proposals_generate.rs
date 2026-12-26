//! Idle-time consolidation proposal generation (#1369).
//!
//! Candidate clusters from `clusters.rs` plus residual multi-active topics
//! are offered one at a time to a cheap model (`ExperienceModel` seam). Every
//! response is parsed and security-checked before it becomes an append-only
//! queue record; model failures are logged and skipped.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use tracing::warn;

use crate::engine::compact::tail_chars;
use crate::engine::evolution::distill::ExperienceModel;
use crate::engine::security::validate_memory_content;

use crate::engine::memory::clusters::near_duplicate_clusters;
use crate::engine::memory::store::{MemoryEntry, MemoryStore};
use crate::engine::memory::temporal::{derive_topic_key, is_active, is_open};

use super::{proposal_id_for, ConsolidationProposal, IdleGate, ProposalKind, ProposalStatus};

/// Bound model calls per pass so an idle daemon cannot spiral into spend.
const MAX_CLUSTERS_PER_PASS: usize = 8;
const PROMPT_TAIL_CHARS: usize = 8_000;
const MAX_CONTENT_CHARS: usize = 4_000;
const RATIONALE_MAX_CHARS: usize = 400;

/// Near-duplicate clusters plus any residual same-topic multi-active groups
/// (differing content) that deterministic compaction left active. Returns
/// cloned candidate entries so the store lock is never held across a model call.
pub fn candidate_clusters(entries: &[MemoryEntry], now_iso: &str) -> Vec<Vec<MemoryEntry>> {
    let mut clusters: Vec<Vec<MemoryEntry>> = near_duplicate_clusters(entries, now_iso)
        .into_iter()
        .map(|indices| indices.into_iter().map(|i| entries[i].clone()).collect())
        .collect();
    let mut seen: BTreeSet<String> = clusters
        .iter()
        .flat_map(|c| c.iter().map(|e| e.id.clone()))
        .collect();
    let mut by_topic: BTreeMap<(String, String), Vec<usize>> = BTreeMap::new();
    for (idx, entry) in entries.iter().enumerate() {
        if entry.archived || !is_active(entry, now_iso) || !is_open(entry) {
            continue;
        }
        let Some(topic) = entry
            .topic_key
            .clone()
            .filter(|t| !t.is_empty())
            .or_else(|| derive_topic_key(&entry.source))
        else {
            continue;
        };
        by_topic
            .entry((topic, entry.category.to_string()))
            .or_default()
            .push(idx);
    }
    for indices in by_topic.into_values() {
        if indices.len() < 2 {
            continue;
        }
        let first_content = &entries[indices[0]].content;
        if indices
            .iter()
            .all(|&i| entries[i].content == *first_content)
        {
            continue;
        }
        if indices.iter().any(|&i| seen.contains(&entries[i].id)) {
            continue;
        }
        let group: Vec<MemoryEntry> = indices.iter().map(|&i| entries[i].clone()).collect();
        for entry in &group {
            seen.insert(entry.id.clone());
        }
        clusters.push(group);
    }
    clusters
}

fn build_proposal_prompt(entries: &[&MemoryEntry]) -> String {
    let mut body = String::new();
    for entry in entries {
        body.push_str(&format!(
            "- id={} category={} topic={} content={}\n",
            entry.id,
            entry.category,
            entry.topic_key.as_deref().unwrap_or("-"),
            entry.content.replace('\n', " ")
        ));
    }
    let capped = tail_chars(&body, PROMPT_TAIL_CHARS);
    format!(
        "Propose ONE consolidation action for this cluster of near-duplicate memory entries.\n\
         Respond ONLY with a JSON object: {{\"kind\":\"merge\"|\"close\"|\"rewrite\",\
         \"proposed_content\":\"...\",\"rationale\":\"...\"}}.\n\
         Use merge/rewrite only when one accurate consolidated statement can replace the sources; \
         omit proposed_content when kind is close.\nEntries:\n{capped}"
    )
}

/// Parse the model's JSON proposal into a queue record. Any malformed or
/// unsafe response returns `Err` so generation logs and moves on.
pub fn parse_proposal_response(
    raw: &str,
    proposal_id: String,
    entry_ids: Vec<String>,
    now_iso: &str,
    store_path: Option<String>,
) -> Result<ConsolidationProposal, String> {
    let start = raw
        .find('{')
        .ok_or("proposal response has no JSON object")?;
    let end = raw
        .rfind('}')
        .ok_or("proposal response has no closing brace")?;
    if end <= start {
        return Err("proposal response has an empty JSON object".into());
    }
    let value: serde_json::Value = serde_json::from_str(&raw[start..=end])
        .map_err(|e| format!("invalid proposal JSON: {e}"))?;
    let kind = match value.get("kind").and_then(|v| v.as_str()) {
        Some("merge") => ProposalKind::Merge,
        Some("close") => ProposalKind::Close,
        Some("rewrite") => ProposalKind::Rewrite,
        other => return Err(format!("unknown proposal kind: {other:?}")),
    };
    let proposed_content = value
        .get("proposed_content")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.chars().take(MAX_CONTENT_CHARS).collect::<String>());
    if kind != ProposalKind::Close {
        let content = proposed_content
            .as_deref()
            .ok_or("missing proposed_content")?;
        validate_memory_content(content).map_err(|e| format!("proposed content rejected: {e}"))?;
    }
    let rationale: String = value
        .get("rationale")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("model consolidation proposal")
        .chars()
        .take(RATIONALE_MAX_CHARS)
        .collect();
    validate_memory_content(&rationale).map_err(|e| format!("proposal rationale rejected: {e}"))?;
    Ok(ConsolidationProposal {
        proposal_id,
        kind,
        entry_ids,
        proposed_content,
        rationale,
        created_at: now_iso.to_string(),
        status: ProposalStatus::Pending,
        note: None,
        store_path,
    })
}

/// Counts from one proposal-generation pass.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ProposalGenerationSummary {
    pub proposals: usize,
    pub model_calls: usize,
    pub errors: usize,
}

/// Generate proposals over every non-degraded store, gated by `idle`.
/// Model failures are logged and counted, never fatal to the pass.
pub async fn generate_proposals(
    stores: &[Arc<MemoryStore>],
    model: &dyn ExperienceModel,
    cheap_model: &str,
    timeout_secs: u64,
    idle: &dyn IdleGate,
) -> ProposalGenerationSummary {
    let mut summary = ProposalGenerationSummary::default();
    if !idle.is_idle().await {
        return summary;
    }
    for store in stores {
        if store.degraded_reason().await.is_some() {
            continue;
        }
        let queue = store.proposal_queue().await;
        let Ok(existing) = queue.load().await else {
            warn!(
                "memory.proposals: cannot read queue {}",
                queue.path().display()
            );
            summary.errors += 1;
            continue;
        };
        let now_iso = chrono::Utc::now().to_rfc3339();
        let clusters = {
            let entries = store.entries.lock().await;
            candidate_clusters(&entries, &now_iso)
        };
        let fp = store.file_path().await;
        let store_path = (!fp.as_os_str().is_empty()).then(|| fp.display().to_string());
        for candidates in clusters.into_iter().take(MAX_CLUSTERS_PER_PASS) {
            if candidates.len() < 2 {
                continue;
            }
            let entry_ids: Vec<String> = candidates.iter().map(|e| e.id.clone()).collect();
            let proposal_id = proposal_id_for(&entry_ids);
            // Any prior decision is terminal for this cluster: never re-propose
            // an approved, rejected, or stale id.
            if existing.contains_key(&proposal_id) {
                continue;
            }
            let refs: Vec<&MemoryEntry> = candidates.iter().collect();
            let prompt = build_proposal_prompt(&refs);
            summary.model_calls += 1;
            let raw = match model
                .complete(prompt, cheap_model.to_string(), timeout_secs)
                .await
            {
                Ok(raw) => raw,
                Err(e) => {
                    warn!(
                        "memory.proposals: model call failed for {}: {}",
                        proposal_id, e
                    );
                    summary.errors += 1;
                    continue;
                }
            };
            let proposal = match parse_proposal_response(
                &raw,
                proposal_id,
                entry_ids,
                &now_iso,
                store_path.clone(),
            ) {
                Ok(p) => p,
                Err(e) => {
                    warn!("memory.proposals: skipping invalid response: {}", e);
                    summary.errors += 1;
                    continue;
                }
            };
            if let Err(e) = queue.append(&proposal).await {
                warn!("memory.proposals: queue append failed: {}", e);
                summary.errors += 1;
                continue;
            }
            summary.proposals += 1;
        }
    }
    summary
}
