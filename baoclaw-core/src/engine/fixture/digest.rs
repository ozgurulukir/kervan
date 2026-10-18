//! Turn-boundary inbox digest (24D deliverable 4, issue #162 item 3): the
//! pure half of the render context — the operator inbox folder union and its
//! pipe-line digest. No clock, no I/O, no runtime: the async/sync seam that
//! feeds it lives in [`super::context`].
//!
//! The folder is the same union the mailbox list surface renders: the
//! awaiting-drain snapshot plus journal-delivered envelopes (accepting mail
//! drains it into a wake session, so the snapshot alone would read empty
//! after every delivery). The clamp keeps a huge inbox from blowing the
//! prompt window: dedupe by message id, stable `created_at` order (the
//! newest-wins window drops stale mail, never the latest, regardless of
//! which source an envelope came from), a newest-lines cap, and per-segment
//! pipe-sanitized char clamping on the remote-influenced fields (the
//! renderer caps subjects again via its shared cap).

use super::render::SUBJECT_MAX_CHARS;
use crate::mesh::mailbox::{node_id_from_urn, MailboxEnvelope};
use std::collections::HashSet;

/// Newest-lines clamp on the rendered inbox digest (prompt-window bound).
pub(super) const DIGEST_MAX_LINES: usize = 12;

/// The operator inbox folder for one mailbox: the awaiting-drain snapshot
/// plus journal-delivered envelopes not already present (the same union the
/// mailbox list surface renders). Deduped by message id and stably ordered
/// by `created_at`: a snapshot entry can be newer than the journal history
/// (and vice versa — a deep backlog can hold older records), and the
/// newest-wins clamp below must drop stale mail, never the latest,
/// regardless of which source an envelope came from.
pub(super) fn inbox_folder(
    snapshot: Vec<MailboxEnvelope>,
    delivered: Vec<MailboxEnvelope>,
) -> Vec<MailboxEnvelope> {
    let mut seen: HashSet<String> = snapshot.iter().map(|e| e.message_id.clone()).collect();
    let mut folder = snapshot;
    for envelope in delivered {
        if seen.insert(envelope.message_id.clone()) {
            folder.push(envelope);
        }
    }
    folder.sort_by_key(|envelope| envelope.created_at);
    folder
}

/// Digest of one inbox folder: `from|subject|ts` pipe lines, the format the
/// renderer's json-fenced data block consumes. Newest-wins clamp — the
/// first lines of a deep queue are dropped, never the latest mail — and
/// each field clamped to [`SUBJECT_MAX_CHARS`] chars without panicking
/// on multi-byte UTF-8 (the same truncation style as the run summary
/// clamp). Pipes inside the from AND subject segments are rewritten to `/`
/// so neither can bleed into the renderer's `splitn(3, '|')` ts segment:
/// both are remote-influenced strings (the subject is payload data; the
/// from falls back to the raw sender-chosen `from_node` when the URN does
/// not parse — attestation only requires the signer match `from_node`, not
/// any shape). The subject is the payload's `text` member when present
/// (the mailbox send convention), else the compact payload serialization;
/// both are DATA and stay inside the fenced block downstream.
pub(super) fn inbox_digest_lines(folder: &[MailboxEnvelope]) -> Vec<String> {
    let start = folder.len().saturating_sub(DIGEST_MAX_LINES);
    folder[start..]
        .iter()
        .map(|envelope| {
            let from_raw = node_id_from_urn(&envelope.from_node)
                .unwrap_or(&envelope.from_node)
                .to_string();
            let from = sanitize_pipe_segment(&from_raw);
            let subject_raw = envelope
                .payload
                .get("text")
                .and_then(|v| v.as_str())
                .map(str::to_string)
                .unwrap_or_else(|| envelope.payload.to_string());
            let subject: String = sanitize_pipe_segment(&subject_raw)
                .chars()
                .take(SUBJECT_MAX_CHARS)
                .collect();
            format!("{from}|{subject}|{}", envelope.created_at)
        })
        .collect()
}

/// The renderer consumes `from|subject|ts` lines via `splitn(3, '|')`, so
/// `|` is the segment delimiter and must never appear inside a segment.
/// Rewrite pipes to `/` in every remote-influenced segment value.
fn sanitize_pipe_segment(value: &str) -> String {
    value
        .chars()
        .map(|c| if c == '|' { '/' } else { c })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mesh::identity::NodeIdentity;
    use crate::mesh::mailbox::MailboxMessageType;

    fn envelope_at(
        from: &NodeIdentity,
        to: &NodeIdentity,
        text: &str,
        created_at: u64,
    ) -> MailboxEnvelope {
        let mut mail = MailboxEnvelope::new(
            from.node_urn.clone(),
            to.node_urn.clone(),
            MailboxMessageType::StatusPing,
            serde_json::json!({ "text": text }),
        );
        mail.created_at = created_at;
        mail
    }

    fn subject_of(line: &str) -> &str {
        line.split('|').nth(1).expect("subject segment")
    }

    #[test]
    fn digest_clamps_to_newest_lines_and_subject_chars() {
        let me = NodeIdentity::generate(Some("me".to_string()));
        let peer = NodeIdentity::generate(Some("peer".to_string()));
        let folder: Vec<MailboxEnvelope> = (0..DIGEST_MAX_LINES + 8)
            .map(|i| envelope_at(&peer, &me, &format!("m{i}"), i as u64))
            .collect();
        let lines = inbox_digest_lines(&folder);
        assert_eq!(lines.len(), DIGEST_MAX_LINES, "newest-wins clamp");
        // created_at order kept; the OLDEST mail is what got clamped away.
        assert_eq!(subject_of(&lines[0]), "m8", "first line: {}", lines[0]);
        assert_eq!(subject_of(&lines[DIGEST_MAX_LINES - 1]), "m19");
        // from = bare node id; ts = created_at epoch secs.
        assert!(lines[0].starts_with(&format!("{}|m8|", peer.node_id)));
        // A non-text payload degrades to its compact serialization.
        let raw = MailboxEnvelope::new(
            peer.node_urn.clone(),
            me.node_urn.clone(),
            MailboxMessageType::StatusPing,
            serde_json::json!({ "note": 1 }),
        );
        let lines = inbox_digest_lines(&[raw]);
        assert_eq!(
            lines[0],
            format!(
                "{}|{{\"note\":1}}|{}",
                peer.node_id,
                lines[0].rsplit('|').next().unwrap()
            )
        );
        // Subject clamp is char-boundary safe (no panics on multi-byte).
        let long = MailboxEnvelope::new(
            peer.node_urn.clone(),
            me.node_urn.clone(),
            MailboxMessageType::StatusPing,
            serde_json::json!({ "text": "é".repeat(SUBJECT_MAX_CHARS * 3) }),
        );
        let lines = inbox_digest_lines(&[long]);
        let subject = lines[0].split('|').nth(1).expect("subject segment");
        assert_eq!(subject.chars().count(), SUBJECT_MAX_CHARS);
    }

    #[test]
    fn digest_of_empty_folder_is_empty() {
        assert!(inbox_digest_lines(&[]).is_empty());
    }

    // A '|' inside a subject must not shift the renderer's splitn(3, '|')
    // parse: it is sanitized away and the ts segment stays the real
    // created_at.
    #[test]
    fn pipe_in_subject_never_pollutes_ts_segment() {
        let me = NodeIdentity::generate(Some("me".to_string()));
        let peer = NodeIdentity::generate(Some("peer".to_string()));
        let lines = inbox_digest_lines(&[envelope_at(&peer, &me, "hi|there", 1_750_000_000)]);
        let segments: Vec<&str> = lines[0].splitn(3, '|').collect();
        assert_eq!(segments[0], peer.node_id);
        assert_eq!(segments[1], "hi/there");
        assert_eq!(segments[2], "1750000000");
    }

    // The from segment is sender-chosen too: `node_id_from_urn` only strips
    // a well-formed URN prefix, and a from_node outside that shape (or a
    // pipe smuggled past it) flows into the line verbatim. Sanitize it like
    // the subject so the from/subject/ts splitn parse stays intact.
    #[test]
    fn pipe_in_from_never_pollutes_parse() {
        let me = NodeIdentity::generate(Some("me".to_string()));
        let mut hostile = MailboxEnvelope::new(
            "evil|node-id".to_string(),
            me.node_urn.clone(),
            MailboxMessageType::StatusPing,
            serde_json::json!({ "text": "hi" }),
        );
        hostile.created_at = 1_750_000_000;
        let lines = inbox_digest_lines(&[hostile]);
        let segments: Vec<&str> = lines[0].splitn(3, '|').collect();
        assert_eq!(segments[0], "evil/node-id");
        assert_eq!(segments[1], "hi");
        assert_eq!(segments[2], "1750000000");

        // A pipe behind a well-formed URN prefix survives the prefix strip —
        // the sanitized value is what lands in the segment either way.
        let mut smuggled = MailboxEnvelope::new(
            "urn:baoclaw:node:a|b".to_string(),
            me.node_urn.clone(),
            MailboxMessageType::StatusPing,
            serde_json::json!({ "text": "hi" }),
        );
        smuggled.created_at = 1_750_000_001;
        let lines = inbox_digest_lines(&[smuggled]);
        let segments: Vec<&str> = lines[0].splitn(3, '|').collect();
        assert_eq!(segments[0], "a/b");
        assert_eq!(segments[2], "1750000001");
    }

    // The union dedups by message id (an envelope present in BOTH the
    // snapshot and the journal's Delivered records renders exactly once)
    // and orders by created_at — pinning the clamp: a NEWEST entry sitting
    // in the snapshot beside an older journal backlog must survive the
    // newest-12 window, never be clamped away by source ordering.
    #[test]
    fn folder_union_dedups_orders_and_never_clamps_the_latest() {
        let me = NodeIdentity::generate(Some("me".to_string()));
        let peer = NodeIdentity::generate(Some("peer".to_string()));
        // Overlap: `fresh` is in the snapshot AND the journal history.
        let fresh = envelope_at(&peer, &me, "fresh", 1000);
        let folder = inbox_folder(
            vec![fresh.clone()],
            vec![
                envelope_at(&peer, &me, "old", 50),
                envelope_at(&peer, &me, "mid", 75),
                fresh,
            ],
        );
        let lines = inbox_digest_lines(&folder);
        let subjects: Vec<&str> = lines.iter().map(|l| subject_of(l)).collect();
        assert_eq!(subjects, vec!["old", "mid", "fresh"], "dedup + ts order");

        // The clamp hole: snapshot holds the newest entry while the journal
        // holds 12 older records. Without the created_at sort the clamp
        // would drop exactly the latest mail.
        let latest = envelope_at(&peer, &me, "latest", 999);
        let journal: Vec<MailboxEnvelope> = (1..=12u64)
            .map(|ts| envelope_at(&peer, &me, &format!("j{ts}"), ts))
            .collect();
        let lines = inbox_digest_lines(&inbox_folder(vec![latest], journal));
        assert_eq!(lines.len(), DIGEST_MAX_LINES);
        let subjects: Vec<&str> = lines.iter().map(|l| subject_of(l)).collect();
        assert!(
            subjects.contains(&"latest"),
            "latest must survive: {subjects:?}"
        );
        assert!(!subjects.contains(&"j1"), "oldest is what gets dropped");
        assert!(subjects.contains(&"j12"));
    }
}
