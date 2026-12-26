//! `memoryProposals`, `memoryProposalsApprove`, `memoryProposalsReject` IPC
//! handlers (#1369). Proposals are never applied without an explicit approve.

use std::sync::Arc;

use kervan_core::engine::memory::proposals::ProposalApplyError;
use kervan_core::engine::memory::write::WriteOutcomeKind;
use kervan_core::engine::memory::{
    ConsolidationProposal, MemoryStore, ProposalQueue, ProposalStatus,
};
use kervan_core::ipc::protocol::{RequestId, JSONRPC_APP_ERROR};
use serde_json::json;
use tracing::warn;

use super::WriterRef;
use crate::SharedState;

async fn find_proposal(
    shared: &SharedState,
    proposal_id: &str,
) -> Option<(Arc<MemoryStore>, ProposalQueue, ConsolidationProposal)> {
    for store in shared.memory_stores.all_stores() {
        let queue = store.proposal_queue().await;
        let Ok(records) = queue.load().await else {
            continue;
        };
        if let Some(record) = records.get(proposal_id) {
            return Some((store, queue, record.clone()));
        }
    }
    None
}

async fn send_error(writer: WriterRef<'_>, id: RequestId, message: String) {
    let mut conn_guard = writer.lock().await;
    super::log_send(
        conn_guard
            .send_error(Some(id), JSONRPC_APP_ERROR, message)
            .await,
    );
}

pub(super) async fn scm_memory_proposals(
    shared: &SharedState,
    writer: WriterRef<'_>,
    id: RequestId,
) {
    let mut pending = Vec::new();
    for store in shared.memory_stores.all_stores() {
        match store.proposal_queue().await.pending().await {
            Ok(rows) => pending.extend(rows),
            Err(e) => warn!("memory.proposals: cannot read queue: {}", e),
        }
    }
    pending.sort_by(|a, b| {
        a.created_at
            .cmp(&b.created_at)
            .then(a.proposal_id.cmp(&b.proposal_id))
    });
    let count = pending.len();
    let mut conn_guard = writer.lock().await;
    super::log_send(
        conn_guard
            .send_response(id, json!({ "proposals": pending, "count": count }))
            .await,
    );
}

pub(super) async fn scm_memory_proposals_approve(
    shared: &SharedState,
    writer: WriterRef<'_>,
    id: RequestId,
    proposal_id: String,
) {
    let Some((store, queue, mut proposal)) = find_proposal(shared, &proposal_id).await else {
        send_error(
            writer,
            id,
            format!("Unknown memory proposal: {proposal_id}"),
        )
        .await;
        return;
    };
    if proposal.status != ProposalStatus::Pending {
        send_error(
            writer,
            id,
            format!(
                "Memory proposal {proposal_id} is already {}",
                proposal.status.as_str()
            ),
        )
        .await;
        return;
    }
    match store.apply_proposal(&proposal).await {
        Ok(()) => {
            proposal.status = ProposalStatus::Approved;
            proposal.note = None;
            if let Err(e) = queue.append(&proposal).await {
                warn!(
                    "memory.proposals: cannot record approval of {proposal_id}: {}",
                    e
                );
            }
            let mut conn_guard = writer.lock().await;
            super::log_send(
                conn_guard
                    .send_response(id, json!({ "proposal": proposal, "applied": true }))
                    .await,
            );
        }
        Err(e) => {
            let stale = matches!(e, ProposalApplyError::Stale(_));
            proposal.status = if stale {
                ProposalStatus::Stale
            } else {
                ProposalStatus::Pending
            };
            proposal.note = Some(e.to_string());
            if let Err(append_err) = queue.append(&proposal).await {
                warn!(
                    "memory.proposals: cannot record failure of {proposal_id}: {}",
                    append_err
                );
            }
            store
                .audit_proposal_decision(&proposal, WriteOutcomeKind::Rejected)
                .await;
            send_error(
                writer,
                id,
                format!("Cannot approve memory proposal {proposal_id}: {e}"),
            )
            .await;
        }
    }
}

pub(super) async fn scm_memory_proposals_reject(
    shared: &SharedState,
    writer: WriterRef<'_>,
    id: RequestId,
    proposal_id: String,
) {
    let Some((store, queue, mut proposal)) = find_proposal(shared, &proposal_id).await else {
        send_error(
            writer,
            id,
            format!("Unknown memory proposal: {proposal_id}"),
        )
        .await;
        return;
    };
    if proposal.status != ProposalStatus::Pending {
        send_error(
            writer,
            id,
            format!(
                "Memory proposal {proposal_id} is already {}",
                proposal.status.as_str()
            ),
        )
        .await;
        return;
    }
    proposal.status = ProposalStatus::Rejected;
    proposal.note = None;
    if let Err(e) = queue.append(&proposal).await {
        warn!(
            "memory.proposals: cannot record rejection of {proposal_id}: {}",
            e
        );
    }
    store
        .audit_proposal_decision(&proposal, WriteOutcomeKind::Rejected)
        .await;
    let mut conn_guard = writer.lock().await;
    super::log_send(
        conn_guard
            .send_response(id, json!({ "proposal": proposal, "rejected": true }))
            .await,
    );
}
