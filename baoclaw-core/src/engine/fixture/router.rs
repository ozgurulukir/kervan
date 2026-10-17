//! 24D deliverable 5: the fixture output router table (issue #162, second
//! wave "D" slice).
//!
//! `OutputContract.message_type` / `mailbox_to` were inert data until this
//! module landed: a fixture's "delivery" ended at run completion and nothing
//! routed output to a mailbox vs journal-only. The router closes that gap at
//! the delivery slot — [`TeamDispatcher::dispatch`][dispatch] right after
//! `block_on_execute` returns the [`TeamResult`] (the full agent output is
//! still available, before the 200-char summary clamp).
//!
//! Mapping rule: the spec's `message_type` values (`brief`, `triage`,
//! `digest`, …) are free-form and are **not** members of the closed,
//! tier-gated [`MailboxMessageType`] enum — the enum is never extended.
//! Instead:
//!
//! | run output              | envelope kind (`MailboxMessageType`) |
//! |-------------------------|--------------------------------------|
//! | carries artifact ref    | `deliverable_ready`                  |
//! | everything else         | `context_handoff`                    |
//!
//! The raw spec value travels along as extra payload metadata
//! (`spec_message_type`), so operators can still see what the fixture author
//! asked for once the envelope is journaled/rendered. Unknown spec values map
//! to `context_handoff` and never error — mailbox routing is best-effort.
//! The envelope payload also carries the producing run's governance chain id
//! (`fixture_chain_id`, see [`stamp_chain`]): when the receiving node drains
//! that envelope, its fixture trigger re-enters the SAME chain, so the hop
//! breaker bounds fixture→fixture loops instead of restarting one per fire.
//!
//! Tier gating is untouched: the mapped kind inherits the enum's `min_tier`
//! semantics (a remote receiver rejects `context_handoff` from below
//! Director tier exactly as before), destinations must be this node
//! (`self-operator`/`operator`/`self` loopback) or pinned peers, and the
//! envelope itself goes through `AgentMailbox::send` — the same authorized
//! path the `mailbox` tool uses (DLP scrub + Ed25519 attestation + remote
//! pinned-tier gate). Unresolvable destinations fail closed: the run keeps
//! its outcome, only the delivery is dropped with a warning.
//!
//! Delivery happens for successful runs only; failed runs stay journal-only
//! (their error surface is the feed line, not a wake). Everything here is
//! best-effort: a routing problem never changes the run's outcome.
//!
//! [dispatch]: crate::engine::fixture_dispatch::TeamDispatcher::dispatch

use super::spec::{FixtureSpec, OutputContract};
use crate::engine::kit::MeshHandleSet;
use crate::engine::team::executor::TeamResult;
use crate::mesh::mailbox::{AgentMailbox, MailboxEnvelope, MailboxMessageType};
use crate::mesh::peers::PeerRegistry;
use std::sync::Arc;

/// Catalog artifact URN prefix. A run output referencing one of these carries
/// an artifact reference and maps to `deliverable_ready`.
pub(crate) const ARTIFACT_URN_PREFIX: &str = "urn:baoclaw:artifact:";

/// Payload key the router stamps with the producing run's governance chain
/// id. At the drain site this is the fixture→fixture loop provenance: the
/// queued trigger re-enters THAT chain so the hop breaker can bound
/// fixture→fixture loops instead of mistaking every re-entry for a fresh
/// fire. Envelopes without the key (human/peer mail) notify with no chain.
const FIXTURE_CHAIN_PAYLOAD_KEY: &str = "fixture_chain_id";

/// Write site of [`FIXTURE_CHAIN_PAYLOAD_KEY`]: stamps the originating
/// run's chain id onto a delivery envelope's payload.
pub(super) fn stamp_chain(envelope: &mut MailboxEnvelope, chain: &str) {
    envelope.payload[FIXTURE_CHAIN_PAYLOAD_KEY] = serde_json::json!(chain);
}

/// Whether `chain` matches a chain id this engine mints —
/// `(sched|trig):<label>:<seq>` with label `[A-Za-z0-9._-]{1,64}`
/// (= `spec::MAX_ID_LEN`), seq `[0-9]{1,19}`, total length ≤ 128. Drain
/// extraction is a remote-input boundary: the value becomes a
/// [`crate::engine::fixture::HopTracker`] key, a feed correlation id, and
/// skip-reason text, so anything outside the minted shapes is refused
/// instead of entering governance state. The label cap shares
/// [`super::spec::MAX_ID_LEN`] with spec validation: minted labels are
/// fixture ids (or trigger keys within the same width), so a chain this
/// engine mints must always re-pass this gate.
fn is_minted_chain(chain: &str) -> bool {
    if chain.len() > 128 {
        return false;
    }
    let Some((kind, rest)) = chain.split_once(':') else {
        return false;
    };
    if !matches!(kind, "sched" | "trig") {
        return false;
    }
    let Some((label, seq)) = rest.split_once(':') else {
        return false;
    };
    let label_ok = (1..=super::spec::MAX_ID_LEN).contains(&label.len())
        && label
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'));
    let seq_ok = (1..=19).contains(&seq.len()) && seq.bytes().all(|b| b.is_ascii_digit());
    label_ok && seq_ok
}

/// Read side of [`stamp_chain`]: the first envelope in a delivered batch
/// carrying a VALID minted chain id supplies the drain notify's chain; a
/// batch with no fixture provenance (unstamped mail, non-string payload
/// values, or values outside the minted shapes) yields `None` — a fresh
/// chain at the fire. A malformed value is skipped, not fatal: a corrupted
/// payload must not blind the breaker to a legitimate fixture envelope
/// behind it in the same batch.
pub(crate) fn fixture_chain_from_delivered(envelopes: &[MailboxEnvelope]) -> Option<String> {
    envelopes.iter().find_map(|e| {
        e.payload
            .get(FIXTURE_CHAIN_PAYLOAD_KEY)
            .and_then(|v| v.as_str())
            .filter(|c| is_minted_chain(c))
            .map(str::to_string)
    })
}

/// `output_contract.mailbox_to` values that resolve to this node's own inbox
/// (the human operator). `self-operator` is the documented canonical alias;
/// `operator` and `self` are accepted spellings so the pilot fixtures and the
/// `mailbox` tool's loopback convention keep working.
const OPERATOR_ALIASES: [&str; 3] = ["self-operator", "operator", "self"];

/// Pure router-table mapping: spec `message_type` + artifact-ref presence →
/// the tier-gated envelope kind plus the raw spec value preserved verbatim
/// (trimmed; blank counts as absent). The enum stays closed — see the module
/// docs for the table and the never-error rule for unknown values.
pub(crate) fn route_message_type(
    spec_message_type: Option<&str>,
    has_artifact_ref: bool,
) -> (MailboxMessageType, Option<String>) {
    let raw = spec_message_type
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let kind = if has_artifact_ref {
        MailboxMessageType::DeliverableReady
    } else {
        MailboxMessageType::ContextHandoff
    };
    (kind, raw)
}

/// First catalog artifact URN referenced in free text (the run's final
/// message), or `None`. Best-effort tokenization: the URN ends at the first
/// whitespace or wrapping delimiter, no catalog round-trip.
pub(crate) fn find_artifact_ref(text: &str) -> Option<String> {
    let start = text.find(ARTIFACT_URN_PREFIX)?;
    let rest = &text[start..];
    let end = rest
        .char_indices()
        .find(|(_, c)| c.is_whitespace() || matches!(c, '"' | '\'' | '`' | '>' | ')' | ']' | ','))
        .map(|(i, _)| i)
        .unwrap_or(rest.len());
    Some(rest[..end].to_string())
}

/// Routing decision for one completed run.
pub(crate) enum RouteDecision {
    /// Nothing to deliver: no contract, failed run, blank destination, or an
    /// unresolvable (unpinned) peer — the run stays journal-only.
    JournalOnly,
    /// Deliver this envelope (kind = mapped [`MailboxMessageType`], payload
    /// carries `text` + `fixture_id` + `run_id` + the raw spec value as
    /// `spec_message_type`, + `artifact_urn` when detected; `to_node` is the
    /// resolved destination — own node for loopback, pinned peer otherwise).
    /// The fire's governance chain is stamped on at the send slot (see
    /// [`stamp_chain`]). Boxed: the envelope dwarfs the journal-only variant.
    Deliver(Box<MailboxEnvelope>),
}

/// Pure routing decision for a completed fixture run. No I/O and no clock —
/// destination resolution consults only the pinned peer snapshot handed in.
pub(crate) fn plan_route(
    contract: Option<&OutputContract>,
    fixture_id: &str,
    run_id: &str,
    run_ok: bool,
    final_message: Option<&str>,
    self_urn: &str,
    peers: Option<&PeerRegistry>,
) -> RouteDecision {
    let Some(contract) = contract else {
        return RouteDecision::JournalOnly;
    };
    // Failed runs stay journal-only: their error already surfaced in the feed.
    if !run_ok {
        return RouteDecision::JournalOnly;
    }
    let Some(to) = contract
        .mailbox_to
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return RouteDecision::JournalOnly;
    };

    let loopback = OPERATOR_ALIASES.contains(&to) || to == self_urn;
    let destination = if loopback {
        self_urn.to_string()
    } else {
        // Fail closed: only pinned peers are reachable. An absent registry or
        // an unknown/unpinned alias drops the delivery (never fails the run).
        let Some(peer) = peers.and_then(|reg| reg.find_peer(to)) else {
            eprintln!(
                "[fixture-router] WARN {fixture_id} run {run_id}: mailbox_to '{to}' is not this \
                 node and not a pinned peer — delivery dropped (mailbox routing is best-effort)"
            );
            return RouteDecision::JournalOnly;
        };
        peer.node_urn.clone()
    };

    let text = final_message
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("fixture run completed without agent output")
        .to_string();
    let artifact = find_artifact_ref(&text);
    let (kind, raw) = route_message_type(contract.message_type.as_deref(), artifact.is_some());

    let mut payload = serde_json::json!({
        "text": text,
        "fixture_id": fixture_id,
        "run_id": run_id,
    });
    if let Some(raw) = &raw {
        payload["spec_message_type"] = serde_json::json!(raw);
    }
    if let Some(urn) = &artifact {
        payload["artifact_urn"] = serde_json::json!(urn);
    }

    eprintln!(
        "[fixture-router] {fixture_id} run {run_id}: {} → {} → {}{}",
        raw.as_deref().unwrap_or("-"),
        kind.as_str(),
        to,
        if loopback { " (loopback)" } else { "" }
    );

    RouteDecision::Deliver(Box::new(
        MailboxEnvelope::new(self_urn, destination, kind, payload)
            .with_correlation_id(format!("fixture-{fixture_id}")),
    ))
}

/// Late-bound mailbox resolution — the same access path the `mailbox` tool
/// uses (kit handles → transport server → stream router → mailbox leg), so
/// binding order never matters. `None` = mesh off or leg unbound: a normal
/// configuration in which fixture output simply stays journal-only.
/// Shared with the turn-boundary context builder (`fixture::context`).
pub(super) async fn mailbox_from_mesh(mesh: &MeshHandleSet) -> Option<Arc<AgentMailbox>> {
    let server = mesh.server()?;
    let router = server.state.stream_router.read().await.clone()?;
    router.mailbox().await
}

/// Async guts of the delivery slot: resolve handles, plan, send. Warnings on
/// stderr; every failure path leaves the run outcome untouched.
async fn route_run_output(
    mesh: &MeshHandleSet,
    spec: &FixtureSpec,
    result: &TeamResult,
    run_id: &str,
    chain: &str,
) {
    let Some(mailbox) = mailbox_from_mesh(mesh).await else {
        return;
    };
    let self_urn = mailbox.identity().node_urn.clone();
    let peers = match mesh.peers() {
        Some(reg) => Some(reg.read().await.clone()),
        None => None,
    };
    let final_message = result.team.agents.iter().find_map(|a| a.result.as_deref());
    let decision = plan_route(
        spec.output_contract.as_ref(),
        &spec.id,
        run_id,
        result.success,
        final_message,
        &self_urn,
        peers.as_ref(),
    );
    let RouteDecision::Deliver(mut envelope) = decision else {
        return;
    };
    // Provenance stamp (issue #162): the producing run's chain id rides the
    // payload so the receiving node's drain notify re-enters this chain and
    // the hop breaker sees the fixture→fixture hop.
    stamp_chain(&mut envelope, chain);
    let run = &spec.id;
    if let Err(e) = mailbox.send(*envelope).await {
        eprintln!("[fixture-router] WARN {run} run {run_id}: delivery failed: {e}");
    }
}

/// The delivery slot, called from [`TeamDispatcher::dispatch`] right after
/// `block_on_execute` returns the [`TeamResult`] and before the summary is
/// clamped — so the envelope carries the full agent output. `chain` is the
/// fire's governance chain id, stamped onto the envelope payload as
/// `fixture_chain_id`. Synchronous like its caller; inside a runtime it
/// rides `block_in_place` exactly like the execution leg, outside any
/// runtime it uses a throwaway runtime. Routing is best-effort and never
/// fails the run.
pub(crate) fn route_after_execute(
    mesh: &MeshHandleSet,
    spec: &FixtureSpec,
    result: &TeamResult,
    run_id: &str,
    chain: &str,
) {
    let route = route_run_output(mesh, spec, result, run_id, chain);
    match tokio::runtime::Handle::try_current() {
        Ok(handle) => tokio::task::block_in_place(|| handle.block_on(route)),
        Err(_) => match tokio::runtime::Runtime::new() {
            Ok(rt) => rt.block_on(route),
            Err(e) => {
                eprintln!("[fixture-router] WARN runtime bootstrap failed: {e}");
            }
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mesh::identity::NodeIdentity;
    use crate::mesh::mailbox::MailboxJournalEvent;
    use crate::mesh::peers::{MeshPeer, TrustTier};

    fn contract(mailbox_to: &str, message_type: Option<&str>) -> OutputContract {
        OutputContract {
            mailbox_to: Some(mailbox_to.to_string()),
            message_type: message_type.map(str::to_string),
            quiet_hours: None,
        }
    }

    fn pinned_registry(dir: &std::path::Path, alias: &str, peer: &NodeIdentity) -> PeerRegistry {
        let mut registry =
            PeerRegistry::load_or_create(dir.join("peers.json")).expect("registry loads");
        registry
            .pin_peer(MeshPeer {
                node_id: peer.node_id.clone(),
                node_urn: peer.node_urn.clone(),
                alias: alias.to_string(),
                public_key_base64: peer.public_key_base64.clone(),
                trust_tier: TrustTier::Worker,
                endpoints: vec!["127.0.0.1:9".to_string()],
                first_seen_at: 1,
                last_seen_at: 1,
                pinned_at: 1,
                allowed_projects: vec!["*".to_string()],
                last_seen_seq: 0,
            })
            .expect("peer pins");
        registry
    }

    // ---------- route_message_type (the pure mapping) ----------

    #[test]
    fn mapping_artifact_ref_present_routes_deliverable_ready() {
        let (kind, raw) = route_message_type(Some("brief"), true);
        assert_eq!(kind, MailboxMessageType::DeliverableReady);
        assert_eq!(raw.as_deref(), Some("brief"));
    }

    #[test]
    fn mapping_without_artifact_ref_routes_context_handoff() {
        for spec_value in ["brief", "triage", "digest"] {
            let (kind, raw) = route_message_type(Some(spec_value), false);
            assert_eq!(kind, MailboxMessageType::ContextHandoff);
            assert_eq!(raw.as_deref(), Some(spec_value), "raw value preserved");
        }
    }

    #[test]
    fn mapping_unknown_spec_value_falls_back_without_error() {
        // Unknown spec values are best-effort mapped, never an error, and the
        // raw value still rides along for operators.
        let (kind, raw) = route_message_type(Some("weekly-chaos"), false);
        assert_eq!(kind, MailboxMessageType::ContextHandoff);
        assert_eq!(raw.as_deref(), Some("weekly-chaos"));
    }

    #[test]
    fn mapping_blank_or_absent_spec_value_has_no_raw() {
        let (kind, raw) = route_message_type(None, false);
        assert_eq!(kind, MailboxMessageType::ContextHandoff);
        assert_eq!(raw, None);
        let (kind, raw) = route_message_type(Some("   "), false);
        assert_eq!(kind, MailboxMessageType::ContextHandoff);
        assert_eq!(raw, None);
    }

    // ---------- find_artifact_ref ----------

    #[test]
    fn artifact_ref_detection_extracts_first_urn_and_stops_at_delimiters() {
        let urn = find_artifact_ref(
            "wrote urn:baoclaw:artifact:proj:report.html and also \
             urn:baoclaw:artifact:proj:other (superseded)",
        )
        .expect("urn found");
        assert_eq!(urn, "urn:baoclaw:artifact:proj:report.html");

        let quoted = find_artifact_ref("see \"urn:baoclaw:artifact:p:d\"").expect("urn found");
        assert_eq!(quoted, "urn:baoclaw:artifact:p:d");

        let trailing = find_artifact_ref("done: urn:baoclaw:artifact:p:d").expect("urn found");
        assert_eq!(trailing, "urn:baoclaw:artifact:p:d");
    }

    #[test]
    fn artifact_ref_detection_ignores_plain_text() {
        assert_eq!(find_artifact_ref("no artifacts here"), None);
        assert_eq!(find_artifact_ref(""), None);
        // A bare prefix with nothing after it still counts (edge token).
        assert_eq!(
            find_artifact_ref("prefix urn:baoclaw:artifact:").as_deref(),
            Some("urn:baoclaw:artifact:")
        );
    }

    // ---------- plan_route ----------

    #[test]
    fn plan_route_is_journal_only_without_contract_or_on_failure() {
        let me = "urn:baoclaw:node:aa";
        for decision in [
            // No contract at all.
            plan_route(None, "f", "r", true, Some("out"), me, None),
            // Contract but failed run.
            plan_route(
                Some(&contract("self-operator", Some("brief"))),
                "f",
                "r",
                false,
                Some("out"),
                me,
                None,
            ),
            // Contract but blank destination.
            plan_route(
                Some(&contract("   ", Some("brief"))),
                "f",
                "r",
                true,
                Some("out"),
                me,
                None,
            ),
        ] {
            assert!(matches!(decision, RouteDecision::JournalOnly));
        }
    }

    #[test]
    fn plan_route_self_operator_builds_loopback_envelope_with_extras() {
        let me = "urn:baoclaw:node:aa";
        let decision = plan_route(
            Some(&contract("self-operator", Some("brief"))),
            "morning-brief",
            "morning-brief:1700",
            true,
            Some("Today's digest: nothing on fire."),
            me,
            None,
        );
        let RouteDecision::Deliver(envelope) = decision else {
            panic!("self-operator must deliver");
        };
        assert_eq!(envelope.from_node, me);
        assert_eq!(
            envelope.to_node, me,
            "self-operator loops back to this node"
        );
        assert_eq!(envelope.message_type, MailboxMessageType::ContextHandoff);
        assert_eq!(
            envelope.correlation_id, "fixture-morning-brief",
            "runs of one fixture thread together"
        );
        assert_eq!(
            envelope.payload["spec_message_type"],
            serde_json::json!("brief"),
            "the raw spec value must stay discoverable to operators"
        );
        assert_eq!(
            envelope.payload["fixture_id"],
            serde_json::json!("morning-brief")
        );
        assert_eq!(
            envelope.payload["run_id"],
            serde_json::json!("morning-brief:1700")
        );
        assert!(envelope.payload["artifact_urn"].is_null());
        // The `operator` spelling resolves the same way (pilot alias).
        let decision = plan_route(
            Some(&contract("operator", Some("brief"))),
            "f",
            "r",
            true,
            Some("out"),
            me,
            None,
        );
        let RouteDecision::Deliver(envelope) = decision else {
            panic!("operator alias must deliver");
        };
        assert_eq!(envelope.to_node, me);
    }

    #[test]
    fn plan_route_artifact_output_maps_deliverable_ready_with_urn_metadata() {
        let me = "urn:baoclaw:node:aa";
        let decision = plan_route(
            Some(&contract("self-operator", Some("digest"))),
            "digest",
            "r1",
            true,
            Some("saved urn:baoclaw:artifact:proj:digest.html for review"),
            me,
            None,
        );
        let RouteDecision::Deliver(envelope) = decision else {
            panic!("must deliver");
        };
        assert_eq!(envelope.message_type, MailboxMessageType::DeliverableReady);
        assert_eq!(
            envelope.payload["artifact_urn"],
            serde_json::json!("urn:baoclaw:artifact:proj:digest.html")
        );
        assert_eq!(
            envelope.payload["spec_message_type"],
            serde_json::json!("digest"),
            "raw spec value preserved through the artifact branch too"
        );
    }

    #[test]
    fn plan_route_pinned_peer_resolves_and_unknown_fails_closed() {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let me = NodeIdentity::generate(Some("me".into()));
        let peer = NodeIdentity::generate(Some("alpha".into()));
        let registry = pinned_registry(dir.path(), "alpha", &peer);

        let decision = plan_route(
            Some(&contract("alpha", Some("triage"))),
            "triage",
            "r1",
            true,
            Some("handoff"),
            &me.node_urn,
            Some(&registry),
        );
        let RouteDecision::Deliver(envelope) = decision else {
            panic!("pinned peer alias must resolve");
        };
        assert_eq!(envelope.to_node, peer.node_urn);

        // Unknown alias: fail closed (journal-only), never an error.
        let decision = plan_route(
            Some(&contract("ghost", Some("triage"))),
            "triage",
            "r1",
            true,
            Some("handoff"),
            &me.node_urn,
            Some(&registry),
        );
        assert!(matches!(decision, RouteDecision::JournalOnly));

        // No registry bound and a non-loopback destination: also fail closed.
        let decision = plan_route(
            Some(&contract("alpha", Some("triage"))),
            "triage",
            "r1",
            true,
            Some("handoff"),
            &me.node_urn,
            None,
        );
        assert!(matches!(decision, RouteDecision::JournalOnly));
    }

    // ---------- chain provenance stamp / extract ----------

    #[test]
    fn chain_stamp_extract_round_trip_and_unstamped_is_none() {
        let mut envelope = MailboxEnvelope::new(
            "urn:baoclaw:node:a",
            "urn:baoclaw:node:b",
            MailboxMessageType::ContextHandoff,
            serde_json::json!({ "text": "hi" }),
        );
        // Unstamped (external) mail must not fabricate provenance.
        assert_eq!(fixture_chain_from_delivered(&[envelope.clone()]), None);
        stamp_chain(&mut envelope, "sched:morning-brief:1700");
        assert_eq!(
            envelope.payload[FIXTURE_CHAIN_PAYLOAD_KEY],
            serde_json::json!("sched:morning-brief:1700")
        );
        assert_eq!(
            fixture_chain_from_delivered(&[envelope]),
            Some("sched:morning-brief:1700".to_string())
        );
    }

    #[test]
    fn chain_extract_first_stamped_envelope_wins_in_mixed_batch() {
        let plain = MailboxEnvelope::new(
            "urn:a",
            "urn:b",
            MailboxMessageType::StatusPing,
            serde_json::json!({ "note": "human mail" }),
        );
        let mut stamped = MailboxEnvelope::new(
            "urn:a",
            "urn:b",
            MailboxMessageType::ContextHandoff,
            serde_json::json!({ "text": "fixture output" }),
        );
        stamp_chain(&mut stamped, "trig:mailbox_delivered:7");
        // The batch coalesces into one notify: the first fixture-stamped
        // envelope supplies the chain.
        assert_eq!(
            fixture_chain_from_delivered(&[plain, stamped]),
            Some("trig:mailbox_delivered:7".to_string())
        );

        // Edge: two DIFFERENT stamped chains in one batch — the documented
        // trade-off is first-stamped-wins (the batch notifies once, never
        // once per distinct chain), independent of batch order.
        let mut sched = MailboxEnvelope::new(
            "urn:a",
            "urn:b",
            MailboxMessageType::ContextHandoff,
            serde_json::json!({ "text": "sched output" }),
        );
        stamp_chain(&mut sched, "sched:brief:1700");
        let mut trig = MailboxEnvelope::new(
            "urn:a",
            "urn:b",
            MailboxMessageType::ContextHandoff,
            serde_json::json!({ "text": "trig output" }),
        );
        stamp_chain(&mut trig, "trig:mailbox_delivered:9");
        assert_eq!(
            fixture_chain_from_delivered(&[sched.clone(), trig.clone()]),
            Some("sched:brief:1700".to_string())
        );
        assert_eq!(
            fixture_chain_from_delivered(&[trig, sched]),
            Some("trig:mailbox_delivered:9".to_string())
        );
    }

    #[test]
    fn chain_extract_refuses_values_outside_minted_shapes() {
        // The extracted value is unvalidated remote input that becomes
        // governance state (HopTracker keys, feed correlation, skip-reason
        // text): only chains this engine mints pass — `(sched|trig):
        // <label[A-Za-z0-9._-]{1,64}>:<seq[0-9]{1,19}>`, total length ≤ 128.
        let envelope_with = |value: serde_json::Value| {
            MailboxEnvelope::new(
                "urn:a",
                "urn:b",
                MailboxMessageType::ContextHandoff,
                serde_json::json!({ "fixture_chain_id": value }),
            )
        };
        for bad in [
            "engine:brief:1".to_string(),           // prefix never minted
            "sched:br!ef:1".to_string(),            // label charset
            "sched:br ef:1".to_string(),            // whitespace
            "sched:bréf:1".to_string(),             // non-ascii label
            "sched:brief".to_string(),              // missing seq segment
            "sched:brief:".to_string(),             // empty seq
            "sched::1700".to_string(),              // empty label
            "sched:brief:17x".to_string(),          // non-digit seq
            "sched:brief:1:2".to_string(),          // extra segment
            format!("sched:{}:1", "a".repeat(65)),  // label over 64
            format!("sched:a:{}", "1".repeat(20)),  // seq over 19 digits
            format!("sched:{}:1", "a".repeat(200)), // total length over 128
        ] {
            assert_eq!(
                fixture_chain_from_delivered(&[envelope_with(serde_json::json!(bad))]),
                None,
                "must refuse non-minted chain {bad:?}"
            );
        }
        // A non-string payload value (number) is not provenance at all.
        assert_eq!(
            fixture_chain_from_delivered(&[envelope_with(serde_json::json!(1700))]),
            None
        );
        // The exact minted shapes pass.
        for good in [
            "sched:brief:1700".to_string(),
            "trig:mailbox_delivered:42".to_string(),
            format!("sched:{}:{}", "a".repeat(64), "9".repeat(19)),
        ] {
            assert_eq!(
                fixture_chain_from_delivered(&[envelope_with(serde_json::json!(good))]),
                Some(good.clone()),
                "minted chain {good:?} must pass"
            );
        }
    }

    #[test]
    fn chain_round_trip_survives_max_length_fixture_id() {
        // The scheduler mints `sched:<id>:<millis>`; the drain-site gate
        // caps the label at spec::MAX_ID_LEN — the same constant spec
        // validation uses to refuse longer ids. A max-length fixture id
        // must therefore mint a chain that re-passes the gate intact:
        // otherwise every re-entry would extract as None (fresh chain) and
        // silently disable the hop breaker for that fixture.
        let id = format!("{}a", "aa-".repeat(21)); // exactly MAX_ID_LEN, kebab
        assert_eq!(id.len(), crate::engine::fixture::spec::MAX_ID_LEN);
        let chain = format!("sched:{}:{}", id, 1_700_000_000_123_i64);
        assert!(
            is_minted_chain(&chain),
            "minted chain must pass its own gate"
        );

        let mut envelope = MailboxEnvelope::new(
            "urn:baoclaw:node:a",
            "urn:baoclaw:node:b",
            MailboxMessageType::ContextHandoff,
            serde_json::json!({ "text": "fixture output" }),
        );
        stamp_chain(&mut envelope, &chain);
        assert_eq!(
            fixture_chain_from_delivered(&[envelope]),
            Some(chain.clone()),
            "drain extraction must recover the minted chain verbatim"
        );
    }

    // ---------- slot integration (local loopback: no network) ----------

    /// The mapped envelope must land in the real mailbox with the right
    /// variant and the raw spec value in its payload. The loopback path is
    /// fully local (queue → dedup → drain), so this stays hermetic; the
    /// full live path (mesh-bound daemon) is the e2e tracked in issue #162.
    #[tokio::test]
    async fn routed_envelope_lands_in_mailbox_with_mapped_variant() {
        let me = NodeIdentity::generate(Some("fixture-router-test".into()));
        let mailbox = Arc::new(AgentMailbox::new(me.clone()));
        let self_urn = me.node_urn.clone();

        // Artifact case: deliverable_ready.
        let decision = plan_route(
            Some(&contract("self-operator", Some("brief"))),
            "morning-brief",
            "mb:1",
            true,
            Some("saved urn:baoclaw:artifact:p:brief.md"),
            &self_urn,
            None,
        );
        let RouteDecision::Deliver(envelope) = decision else {
            panic!("must deliver");
        };
        mailbox.send(*envelope).await.expect("loopback send");
        assert_eq!(mailbox.stats().await.delivered_total, 1);
        let journal = mailbox.journal().await;
        let delivered = journal
            .iter()
            .find(|e| e.event == MailboxJournalEvent::Delivered)
            .expect("delivered journal entry");
        assert_eq!(
            delivered.envelope.message_type,
            MailboxMessageType::DeliverableReady
        );
        assert_eq!(
            delivered.envelope.payload["spec_message_type"],
            serde_json::json!("brief")
        );

        // Plain case: context_handoff.
        let decision = plan_route(
            Some(&contract("self-operator", Some("triage"))),
            "triage",
            "t:1",
            true,
            Some("inbox is quiet"),
            &self_urn,
            None,
        );
        let RouteDecision::Deliver(envelope) = decision else {
            panic!("must deliver");
        };
        mailbox.send(*envelope).await.expect("loopback send");
        let journal = mailbox.journal().await;
        let delivered = journal
            .iter()
            .filter(|e| e.event == MailboxJournalEvent::Delivered)
            .find(|e| e.envelope.correlation_id == "fixture-triage")
            .expect("triage delivery");
        assert_eq!(
            delivered.envelope.message_type,
            MailboxMessageType::ContextHandoff
        );
        assert_eq!(
            delivered.envelope.payload["spec_message_type"],
            serde_json::json!("triage")
        );
    }
}
