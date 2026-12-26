//! Proposal queue access and atomic approval apply for [`MemoryStore`] (#1369).
//!
//! Mirrors `store_consolidation.rs`: persist lock first, degraded-store
//! refusal inside the critical section, exact pre-apply snapshot rollback on
//! write failure, and audit lines appended with the proposal id after the
//! entries guard is released.

use std::sync::Arc;

use super::audit::{append_audit, MemoryAuditRecord};
use super::proposals::{
    apply_proposal_to_entries, ConsolidationProposal, ProposalApplyError, ProposalQueue,
};
use super::store::MemoryStore;

impl MemoryStore {
    /// Append-only proposal queue beside this store's `memory.jsonl`.
    pub async fn proposal_queue(&self) -> ProposalQueue {
        ProposalQueue::new(self.file_path().await, Arc::clone(&self.proposals_lock))
    }

    /// Apply an approved proposal. A stale proposal or a degraded store
    /// refuses without changing any entry; a failed persistence restores the
    /// exact pre-apply snapshot.
    pub async fn apply_proposal(
        &self,
        proposal: &ConsolidationProposal,
    ) -> Result<(), ProposalApplyError> {
        let now_iso = chrono::Utc::now().to_rfc3339();
        let _persist = self.persist.lock().await;
        if let Err(e) = self.refuse_degraded_rewrite().await {
            return Err(ProposalApplyError::Rejected(e.to_string()));
        }
        let (pre, snapshot, audit_lines) = {
            let mut entries = self.entries.lock().await;
            let pre = entries.clone();
            match apply_proposal_to_entries(&mut entries, proposal, &now_iso) {
                Ok(lines) => (pre, entries.clone(), lines),
                Err(e) => {
                    *entries = pre;
                    return Err(e);
                }
            }
        };
        let fp = self.file_path.lock().await.clone();
        if let Err(e) = Self::write_all_async(&fp, &snapshot).await {
            *self.entries.lock().await = pre;
            return Err(ProposalApplyError::Rejected(format!("persist failed: {e}")));
        }
        for line in audit_lines {
            let record = MemoryAuditRecord::new(
                line.outcome,
                line.entry_id,
                line.topic_key,
                &line.source,
                &line.category,
            )
            .with_proposal_id(&proposal.proposal_id);
            append_audit(&self.audit_lock, &fp, &record).await;
        }
        Ok(())
    }

    /// Best-effort audit line for a rejected or stale proposal, naming the
    /// proposal id without claiming any entry was changed.
    pub async fn audit_proposal_decision(
        &self,
        proposal: &ConsolidationProposal,
        outcome: super::write::WriteOutcomeKind,
    ) {
        let category = {
            let entries = self.entries.lock().await;
            proposal
                .entry_ids
                .first()
                .and_then(|id| entries.iter().find(|e| &e.id == id))
                .map(|e| e.category.clone())
                .unwrap_or_default()
        };
        let fp = self.file_path.lock().await.clone();
        let record =
            MemoryAuditRecord::new(outcome, None, None, "consolidation:proposal", &category)
                .with_proposal_id(&proposal.proposal_id);
        append_audit(&self.audit_lock, &fp, &record).await;
    }
}
