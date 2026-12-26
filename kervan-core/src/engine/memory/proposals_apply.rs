//! Pure application of one operator-approved consolidation proposal (#1369).
//!
//! Caller holds the store's `persist` lock and restores the pre-apply snapshot
//! on any persistence failure. Sources are validated before any mutation, so
//! a stale or rejected proposal produces zero partial writes.

use crate::engine::memory::store::MemoryEntry;
use crate::engine::memory::temporal::{
    close_entry, derive_topic_key, is_active, is_open, link_successor,
};
use crate::engine::memory::write::{validate_topic_key, WriteOutcomeKind};
use crate::engine::memory::MemoryCategory;
use crate::engine::security::validate_memory_content;

use super::{ConsolidationProposal, ProposalKind};

/// Error from applying a proposal to an entry vector.
#[derive(Debug, thiserror::Error)]
pub enum ProposalApplyError {
    #[error("{0}")]
    Stale(String),
    #[error("{0}")]
    Rejected(String),
}

/// One audit line to append after a successful apply.
#[derive(Clone, Debug)]
pub struct ProposalAuditLine {
    pub outcome: WriteOutcomeKind,
    pub entry_id: Option<String>,
    pub topic_key: Option<String>,
    pub source: String,
    pub category: MemoryCategory,
}

/// Apply one approved proposal to `entries` in place, returning the audit
/// lines describing what changed.
pub fn apply_proposal_to_entries(
    entries: &mut Vec<MemoryEntry>,
    proposal: &ConsolidationProposal,
    now_iso: &str,
) -> Result<Vec<ProposalAuditLine>, ProposalApplyError> {
    if proposal.entry_ids.is_empty() {
        return Err(ProposalApplyError::Stale(
            "proposal has no source entries".into(),
        ));
    }
    let mut sources = Vec::new();
    for id in &proposal.entry_ids {
        let Some(entry) = entries.iter().find(|e| &e.id == id) else {
            return Err(ProposalApplyError::Stale(format!(
                "source entry {id} is missing"
            )));
        };
        if entry.archived
            || !is_active(entry, now_iso)
            || !is_open(entry)
            || entry.superseded_by.is_some()
        {
            return Err(ProposalApplyError::Stale(format!(
                "source entry {id} is archived or superseded"
            )));
        }
        sources.push(entry.clone());
    }

    let first = &sources[0];
    let topic = first
        .topic_key
        .clone()
        .filter(|t| !t.is_empty())
        .or_else(|| derive_topic_key(&first.source));
    if let Some(t) = &topic {
        validate_topic_key(t)
            .map_err(|e| ProposalApplyError::Rejected(format!("invalid topic: {e}")))?;
    }
    let mut audit = Vec::new();
    let source = format!("consolidation:proposal:{}", proposal.proposal_id);

    match proposal.kind {
        ProposalKind::Close => {
            for entry in &sources {
                if let Some(slot) = entries.iter_mut().find(|e| e.id == entry.id) {
                    slot.valid_until = Some(now_iso.to_string());
                }
                audit.push(ProposalAuditLine {
                    outcome: WriteOutcomeKind::Closed,
                    entry_id: Some(entry.id.clone()),
                    topic_key: topic.clone(),
                    source: source.clone(),
                    category: entry.category.clone(),
                });
            }
        }
        ProposalKind::Merge | ProposalKind::Rewrite => {
            let content = proposal
                .proposed_content
                .as_deref()
                .ok_or_else(|| ProposalApplyError::Rejected("missing proposed_content".into()))?;
            validate_memory_content(content)
                .map_err(|e| ProposalApplyError::Rejected(format!("content rejected: {e}")))?;
            let importance = sources.iter().map(|e| e.importance).fold(0.0_f64, f64::max);
            let mut new_entry = MemoryEntry::new(
                content.to_string(),
                first.category.clone(),
                source.clone(),
                importance,
            );
            while entries.iter().any(|e| e.id == new_entry.id) {
                new_entry.id = uuid::Uuid::new_v4().to_string()[..8].to_string();
            }
            new_entry.topic_key = topic.clone();
            if let Some(last) = sources.last() {
                link_successor(&mut new_entry, &last.id);
            }
            let new_id = new_entry.id.clone();
            let new_category = new_entry.category.clone();
            for entry in &sources {
                if let Some(slot) = entries.iter_mut().find(|e| e.id == entry.id) {
                    close_entry(slot, &new_id, now_iso);
                }
                audit.push(ProposalAuditLine {
                    outcome: WriteOutcomeKind::Closed,
                    entry_id: Some(entry.id.clone()),
                    topic_key: topic.clone(),
                    source: source.clone(),
                    category: entry.category.clone(),
                });
            }
            entries.push(new_entry);
            audit.push(ProposalAuditLine {
                outcome: WriteOutcomeKind::Superseded,
                entry_id: Some(new_id),
                topic_key: topic,
                source,
                category: new_category,
            });
        }
    }
    Ok(audit)
}
