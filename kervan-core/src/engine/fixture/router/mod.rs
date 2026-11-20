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
/// an artifact reference and maps to `deliverable_ready` — single-sourced in
/// the brand module.
pub(crate) use crate::brand::ARTIFACT_URN_PREFIX;

/// Payload key the router stamps with the producing run's governance chain
/// id. At the drain site this is the fixture→fixture loop provenance: the
/// queued trigger re-enters THAT chain so the hop breaker can bound
/// fixture→fixture loops instead of mistaking every re-entry for a fresh
/// fire. Envelopes without the key (human/peer mail) notify with no chain.
const FIXTURE_CHAIN_PAYLOAD_KEY: &str = "fixture_chain_id";

/// Payload key holding the HMAC-SHA256 authentication tag for `fixture_chain_id`.
const FIXTURE_CHAIN_AUTH_KEY: &str = "fixture_chain_auth";

/// Computes HMAC-SHA256 of `chain` under `key`.
pub(crate) fn compute_chain_auth_hmac(key: &[u8], chain: &str) -> String {
    use sha2::{Digest, Sha256};
    let mut k = [0u8; 64];
    if key.len() > 64 {
        let digest = Sha256::digest(key);
        k[..32].copy_from_slice(&digest);
    } else {
        k[..key.len()].copy_from_slice(key);
    }
    let mut ipad = [0x36u8; 64];
    let mut opad = [0x5cu8; 64];
    for i in 0..64 {
        ipad[i] ^= k[i];
        opad[i] ^= k[i];
    }
    let mut inner = Sha256::new();
    inner.update(ipad);
    inner.update(chain.as_bytes());
    let inner_hash = inner.finalize();

    let mut outer = Sha256::new();
    outer.update(opad);
    outer.update(inner_hash);
    let result = outer.finalize();

    let mut hex = String::with_capacity(64);
    for byte in result {
        use std::fmt::Write;
        let _ = write!(&mut hex, "{:02x}", byte);
    }
    hex
}

/// Write site of [`FIXTURE_CHAIN_PAYLOAD_KEY`]: stamps the originating
/// run's chain id onto a delivery envelope's payload, optionally authenticated with HMAC.
pub(super) fn stamp_chain(envelope: &mut MailboxEnvelope, chain: &str, key: Option<&[u8]>) {
    envelope.payload[FIXTURE_CHAIN_PAYLOAD_KEY] = serde_json::json!(chain);
    if let Some(k) = key {
        envelope.payload[FIXTURE_CHAIN_AUTH_KEY] =
            serde_json::json!(compute_chain_auth_hmac(k, chain));
    }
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
pub(crate) fn fixture_chain_from_delivered(
    envelopes: &[MailboxEnvelope],
    auth_key: Option<&[u8]>,
) -> Option<String> {
    envelopes.iter().find_map(|e| {
        let chain = e
            .payload
            .get(FIXTURE_CHAIN_PAYLOAD_KEY)
            .and_then(|v| v.as_str())
            .filter(|c| is_minted_chain(c))?;

        if let Some(key) = auth_key {
            let auth = e
                .payload
                .get(FIXTURE_CHAIN_AUTH_KEY)
                .and_then(|v| v.as_str())?;
            let expected = compute_chain_auth_hmac(key, chain);
            if auth != expected {
                return None;
            }
        }
        Some(chain.to_string())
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
    // Provenance stamp (issue #162, #519): the producing run's chain id rides the
    // payload authenticated by this node's identity secret key.
    stamp_chain(
        &mut envelope,
        chain,
        Some(&mailbox.identity().secret_key_bytes),
    );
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
mod tests;
