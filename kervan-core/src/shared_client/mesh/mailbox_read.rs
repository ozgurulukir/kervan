// Mailbox read RPC handlers (split from mesh.rs).
use super::*;

pub(crate) async fn scm_mailbox_list(shared: &SharedState, writer: WriterRef<'_>, id: RequestId) {
    let peers = scm_mailbox_peers(shared).await;
    let mut inbox: Vec<serde_json::Value> = Vec::new();
    let mut outbox: Vec<serde_json::Value> = Vec::new();
    let mut queued: Vec<serde_json::Value> = Vec::new();
    let mut expired: Vec<serde_json::Value> = Vec::new();

    if let Some(mb) = scm_mailbox_resolve(shared).await {
        let identity = mb.identity();
        let own = Some((
            identity.node_urn.as_str(),
            identity.public_key_base64.as_str(),
        ));
        let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
        let mut outbox_slot: std::collections::HashMap<String, usize> =
            std::collections::HashMap::new();
        for envelope in mb.inbox_snapshot().await {
            seen.insert(envelope.message_id.clone());
            inbox.push(scm_mailbox_message_json(&envelope, &peers, own));
        }
        for entry in mb.journal().await {
            let message = scm_mailbox_message_json(&entry.envelope, &peers, own);
            match entry.event {
                kervan_core::mesh::mailbox::MailboxJournalEvent::Delivered => {
                    if seen.insert(entry.envelope.message_id.clone()) {
                        inbox.push(message);
                    }
                }
                kervan_core::mesh::mailbox::MailboxJournalEvent::Queued
                | kervan_core::mesh::mailbox::MailboxJournalEvent::Acked => {
                    // One Outbox row per message: an acked message carries both
                    // a Queued and an Acked record, and the later event wins.
                    match outbox_slot.get(&entry.envelope.message_id) {
                        Some(&slot) => outbox[slot] = message,
                        None => {
                            outbox_slot.insert(entry.envelope.message_id.clone(), outbox.len());
                            outbox.push(message);
                        }
                    }
                }
                kervan_core::mesh::mailbox::MailboxJournalEvent::Expired
                | kervan_core::mesh::mailbox::MailboxJournalEvent::Stale => {
                    expired.push(message);
                }
                _ => {}
            }
        }
        for (target_node_id, envelopes) in mb.outbound_snapshot().await {
            for envelope in envelopes {
                let mut message = scm_mailbox_message_json(&envelope, &peers, own);
                message["queued_peer"] = json!(target_node_id);
                queued.push(message);
            }
        }
    }

    let mut guard = writer.lock().await;
    super::log_send(
        guard
            .send_response(
                id,
                json!({
                    "folders": {
                        "inbox": inbox,
                        "outbox": outbox,
                        "queued": queued,
                        "expired": expired,
                    },
                    "generated_at": scm_mailbox_now_secs(),
                }),
            )
            .await,
    );
}

pub(crate) async fn scm_mailbox_detail(
    shared: &SharedState,
    writer: WriterRef<'_>,
    id: RequestId,
    message_id: String,
) {
    let peers = scm_mailbox_peers(shared).await;
    let mut message: Option<serde_json::Value> = None;
    if let Some(mb) = scm_mailbox_resolve(shared).await {
        let identity = mb.identity();
        let own = Some((
            identity.node_urn.as_str(),
            identity.public_key_base64.as_str(),
        ));
        message = mb
            .journal()
            .await
            .iter()
            .find(|entry| entry.envelope.message_id == message_id)
            .map(|entry| scm_mailbox_message_json(&entry.envelope, &peers, own));
        if message.is_none() {
            message = mb
                .inbox_snapshot()
                .await
                .iter()
                .find(|envelope| envelope.message_id == message_id)
                .map(|envelope| scm_mailbox_message_json(envelope, &peers, own));
        }
        if message.is_none() {
            message = mb
                .outbound_snapshot()
                .await
                .iter()
                .flat_map(|(_, envelopes)| envelopes.iter())
                .find(|envelope| envelope.message_id == message_id)
                .map(|envelope| scm_mailbox_message_json(envelope, &peers, own));
        }
    }

    let mut guard = writer.lock().await;
    super::log_send(guard.send_response(id, json!({ "message": message })).await);
}

pub(crate) async fn scm_mailbox_thread(
    shared: &SharedState,
    writer: WriterRef<'_>,
    id: RequestId,
    correlation_id: String,
) {
    let peers = scm_mailbox_peers(shared).await;
    let mut own: Option<(String, String)> = None;
    let mut envelopes: Vec<kervan_core::mesh::mailbox::MailboxEnvelope> = Vec::new();
    if let Some(mb) = scm_mailbox_resolve(shared).await {
        let identity = mb.identity();
        own = Some((
            identity.node_urn.clone(),
            identity.public_key_base64.clone(),
        ));
        envelopes.extend(mb.inbox_snapshot().await);
        for (_, outbound) in mb.outbound_snapshot().await {
            envelopes.extend(outbound);
        }
        // Delivered/expired/acked mail lives only in the journal — without it
        // the thread of a retired message would come back empty.
        for entry in mb.journal().await {
            envelopes.push(entry.envelope);
        }
    }
    let thread = kervan_core::mesh::mailbox::mailbox_thread(envelopes, &correlation_id);
    let messages: Vec<serde_json::Value> = thread
        .iter()
        .map(|envelope| {
            scm_mailbox_message_json(
                envelope,
                &peers,
                own.as_ref().map(|(urn, key)| (urn.as_str(), key.as_str())),
            )
        })
        .collect();

    let mut guard = writer.lock().await;
    super::log_send(
        guard
            .send_response(
                id,
                json!({ "correlation_id": correlation_id, "messages": messages }),
            )
            .await,
    );
}
