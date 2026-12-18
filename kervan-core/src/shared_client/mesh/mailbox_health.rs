// Mailbox health RPC handler (split from mesh.rs).
use super::*;

pub(crate) async fn scm_mailbox_health(shared: &SharedState, writer: WriterRef<'_>, id: RequestId) {
    let peers = scm_mailbox_peers(shared).await;
    let mut peer_rows: Vec<serde_json::Value> = Vec::new();
    let mut journal_stats = serde_json::Value::Null;
    if let Some(mb) = scm_mailbox_resolve(shared).await {
        let inbox = mb.inbox_snapshot().await;
        let journal = mb.journal().await;
        let stats = mb.stats().await;
        journal_stats = json!({
            "outbound_pending": stats.outbound_pending,
            "peers_with_pending": stats.peers_with_pending,
            "inbox_depth": stats.inbox_depth,
            "outbound_dropped": stats.outbound_dropped,
            "inbox_dropped": stats.inbox_dropped,
            "delivered_total": stats.delivered_total,
            "duplicates_suppressed": stats.duplicates_suppressed,
            "expired_dropped": stats.expired_dropped,
            "stale_dropped": stats.stale_dropped,
            "rejected_total": stats.rejected_total,
            "acked_total": stats.acked_total,
            "wakes_fired": stats.wakes_fired,
        });
        for peer in &peers {
            let inbox_depth = inbox
                .iter()
                .filter(|envelope| {
                    kervan_core::mesh::mailbox::node_id_from_urn(&envelope.from_node)
                        == Some(peer.node_id.as_str())
                })
                .count();
            let outbound_depth = mb.pending_outbound(&peer.node_id).await;
            let drops = journal
                .iter()
                .filter(|entry| {
                    entry.peer_node_id.as_deref() == Some(peer.node_id.as_str())
                        && matches!(
                            entry.event,
                            kervan_core::mesh::mailbox::MailboxJournalEvent::OutboundDropped
                                | kervan_core::mesh::mailbox::MailboxJournalEvent::InboxDropped
                        )
                })
                .count();
            peer_rows.push(json!({
                "peer": peer.node_id,
                "alias": peer.alias,
                "tier": peer.trust_tier,
                "inbox_depth": inbox_depth,
                "inbox_capacity": mb.capacity(),
                "outbound_depth": outbound_depth,
                "drops": drops,
            }));
        }
    }

    let mut guard = writer.lock().await;
    super::log_send(
        guard
            .send_response(
                id,
                json!({ "peers": peer_rows, "journal_stats": journal_stats }),
            )
            .await,
    );
}
