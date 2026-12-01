//! Turn-boundary render context (24D deliverable 4, issue #162 item 3).
//!
//! The scheduled engine's `context_fn` used to hardcode an empty inbox, so
//! `{{mailbox.inbox_summary}}` rendered "(inbox empty)" in every real run.
//! This module wires the render context to the LIVE agent mailbox: every
//! fire rebuilds the operator inbox folder through the same late-bound path
//! the `mailbox` tool and the output router use (kit handles → transport
//! server → stream router → mailbox leg) and clamps it into the digest that
//! [`super::digest`] renders. Mesh off or mailbox leg unbound is a normal
//! configuration: the context degrades to the empty form, exactly the
//! pre-24D-4 behavior — never a failed fire.

use super::digest::{inbox_digest_lines, inbox_folder};
use super::render::FixtureContext;
use super::router::mailbox_from_mesh;
use crate::engine::kit::MeshHandleSet;
use crate::mesh::mailbox::{AgentMailbox, MailboxEnvelope, MailboxJournalEvent};

/// Fetches the live folder pieces for one mailbox. Read-only: this never
/// drains — the wake path owns draining.
async fn fetch_inbox_folder(mailbox: &AgentMailbox) -> Vec<MailboxEnvelope> {
    let snapshot = mailbox.inbox_snapshot().await;
    let delivered = mailbox
        .journal()
        .await
        .into_iter()
        .filter(|entry| entry.event == MailboxJournalEvent::Delivered)
        .map(|entry| entry.envelope)
        .collect();
    inbox_folder(snapshot, delivered)
}

/// Clock-only context: the empty-inbox form. Also the fallback when no
/// runtime can be parked for the live snapshot.
///
/// `{{date}}`/`{{time}}` render the operator's local wall clock (issue #186),
/// not UTC.
fn clock_context() -> FixtureContext {
    let now = chrono::Local::now();
    FixtureContext {
        date: now.format("%Y-%m-%d").to_string(),
        time: now.format("%H:%M").to_string(),
        mailbox_lines: Vec::new(),
    }
}

/// Async guts: clock snapshot plus the clamped digest of the live inbox
/// folder. `None` mailbox (mesh off, leg unbound) stays on the empty form.
async fn inbox_context(mailbox: Option<&AgentMailbox>) -> FixtureContext {
    let lines = match mailbox {
        Some(mailbox) => inbox_digest_lines(&fetch_inbox_folder(mailbox).await),
        None => Vec::new(),
    };
    let mut ctx = clock_context();
    ctx.mailbox_lines = lines;
    ctx
}

async fn live_context(mesh: &MeshHandleSet) -> FixtureContext {
    let mailbox = mailbox_from_mesh(mesh).await;
    inbox_context(mailbox.as_deref()).await
}

/// The sync seam the engine's `context_fn` calls at every fire (the tick
/// loop already runs on the blocking pool, so parking here is the exact
/// pattern the dispatch and router legs use). Resolution is late-bound:
/// handles bound after startup construction are visible at call time.
///
/// Must be called where [`tokio::task::block_in_place`] is legal — a
/// multi-thread runtime worker, or (as the daemon's tick loop does) the
/// blocking pool; under a current_thread runtime `block_in_place` panics.
/// That exposure is shared with the existing `block_on_execute` precedent
/// in `fixture_dispatch`.
pub fn turn_boundary_context(mesh: &MeshHandleSet) -> FixtureContext {
    match tokio::runtime::Handle::try_current() {
        Ok(handle) => tokio::task::block_in_place(|| handle.block_on(live_context(mesh))),
        Err(_) => match tokio::runtime::Runtime::new() {
            Ok(rt) => rt.block_on(live_context(mesh)),
            Err(e) => {
                crate::log_lifecycle!(warn, "[fixture] WARN runtime bootstrap failed: {e}");
                clock_context()
            }
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mesh::identity::NodeIdentity;
    use crate::mesh::mailbox::{MailboxEnvelope, MailboxMessageType};
    use crate::mesh::peers::{MeshPeer, TrustTier};

    fn envelope(from: &NodeIdentity, to: &NodeIdentity, text: &str) -> MailboxEnvelope {
        MailboxEnvelope::new(
            from.node_urn.clone(),
            to.node_urn.clone(),
            MailboxMessageType::StatusPing,
            serde_json::json!({ "text": text }),
        )
    }

    fn pinned_peer(peer: &NodeIdentity) -> MeshPeer {
        MeshPeer {
            node_id: peer.node_id.clone(),
            node_urn: peer.node_urn.clone(),
            alias: peer.alias.clone(),
            public_key_base64: peer.public_key_base64.clone(),
            trust_tier: TrustTier::Worker,
            endpoints: vec!["127.0.0.1:9".to_string()],
            first_seen_at: 1,
            last_seen_at: 1,
            pinned_at: 1,
            allowed_projects: vec!["*".to_string()],
            last_seen_seq: 0,
        }
    }

    // Seeded-mailbox turn boundary: a delivered envelope (accept drains into
    // a wake, so the mail lives in the journal's Delivered records) renders
    // as the json-fenced digest, never as the empty form. Hermetic — the
    // mailbox is in-memory; no state dir is touched.
    #[tokio::test]
    async fn seeded_mailbox_renders_digest_block() {
        let me = NodeIdentity::generate(Some("me".to_string()));
        let peer = NodeIdentity::generate(Some("peer".to_string()));
        let registry_peer = pinned_peer(&peer);
        let mailbox = AgentMailbox::new(me.clone());
        let mail = envelope(&peer, &me, "please triage the inbox")
            .signed(&peer)
            .expect("sign");
        assert!(
            mailbox.accept_inbound(&registry_peer, &mail).await.accepted,
            "pinned peer mail must be accepted into the inbox"
        );
        let ctx = inbox_context(Some(&mailbox)).await;
        assert_eq!(ctx.mailbox_lines.len(), 1);
        assert!(!ctx.date.is_empty());
        assert!(!ctx.time.is_empty());
        let spec = serde_json::from_value(serde_json::json!({
            "id": "turn-boundary",
            "trigger": { "wake": {} },
            "template": "Inbox:\n{{mailbox.inbox_summary}}"
        }))
        .expect("valid fixture spec");
        let rendered = super::super::render::render_template(&spec, &ctx);
        assert!(rendered.contains("```json"));
        assert!(rendered.contains("please triage the inbox"));
        assert!(!rendered.contains("(inbox empty)"));
    }

    // The exact seam startup.rs's context_fn calls, from a thread with no
    // runtime (the throwaway-runtime branch): an unbound handle set must
    // degrade to the empty form with a live clock — never panic, never fail
    // the fire. Hermetic: an unbound set resolves to None before any I/O.
    #[test]
    fn unbound_mesh_degrades_to_empty_form_with_clock() {
        let ctx = turn_boundary_context(&MeshHandleSet::default());
        assert!(ctx.mailbox_lines.is_empty());
        assert_eq!(ctx.date.len(), 10, "YYYY-MM-DD");
        assert!(ctx.date.starts_with("20"));
        assert_eq!(ctx.time.len(), 5, "HH:MM");
    }

    /// Issue #186: the fixture clock uses the operator's local wall clock;
    /// `{{time}}` must stay a parseable `HH:MM` pair regardless of TZ.
    #[test]
    fn clock_context_time_is_local_hhmm() {
        let ctx = clock_context();
        let mut parts = ctx.time.split(':');
        let hh = parts.next().unwrap_or_default();
        let mm = parts.next().unwrap_or_default();
        assert!(
            parts.next().is_none(),
            "time must be HH:MM, got {:?}",
            ctx.time
        );
        assert_eq!(hh.len(), 2, "two-digit hour, got {:?}", ctx.time);
        assert_eq!(mm.len(), 2, "two-digit minute, got {:?}", ctx.time);
        assert!(
            hh.parse::<u32>().map(|h| h < 24).unwrap_or(false),
            "hour in 00..=23, got {:?}",
            ctx.time
        );
        assert!(
            mm.parse::<u32>().map(|m| m < 60).unwrap_or(false),
            "minute in 00..=59, got {:?}",
            ctx.time
        );
    }
}
