# Mesh Agent Mailbox — Interim State (PR #129 fold-in)

[Home](../../README.md) > [reference](./README.md) > **Mesh Agent Mailbox — Interim State (PR #129 fold-in)**

## Contents

- [Why this doc exists](#why-this-doc-exists)
- [The interim model (still true, still the synchronous channel)](#the-interim-model-still-true-still-the-synchronous-channel)
- [What the mailbox adds (issue #115)](#what-the-mailbox-adds-issue-115)
- [Formerly out of scope (since landed)](#formerly-out-of-scope-since-landed)

> **Status:** Superseded by the store-and-forward agent mailbox (issue #115, Stream `0x04`).
> This document preserves the _interim-state_ description of cross-host coordination that PR #129
> (formal de-scope, closed unmerged) recorded as the accurate baseline. Issue #115 (Option A)
> supersedes that de-scope by implementing the envelope layer, so this file documents what the
> mailbox adds — and what it deliberately does not replace.

## Why this doc exists

Plan 23D originally specified an `AgentMailbox` over Stream `0x04`. PR #84 (`216fdc1`,
"wire federated search 0x08, delete zero-traffic mailbox 0x04 + CAS 0x06, own abort 0x07") deleted
the module as unwired stubs — a code-hygiene verdict, not a product verdict. PR #129 then proposed
formally de-scoping cross-box agent messaging and recording an ADR §10 stating that multi-agent
coordination is _already_ handled synchronously. That PR was closed unmerged, and on 2026-10-14 the
owner locked **Option A**: cross-host agent messaging is a required capability, and the mailbox is
to be implemented as **envelope transport** (the physical layer), with conversational continuity left
to a logical layer (#135).

## The interim model (still true, still the synchronous channel)

While the mailbox was absent, coordination across nodes happened — and still happens — **synchronously**:

- **Team DAG task dispatch** (`TeamExecutor` + `RemoteNodeSelector`) over Stream `0x05`
  (`META_TOOL_STREAM_ID`), with loud-error affinity/capability matching and `fallback_local` opt-in.
- **Cryptographic call attestation**: every remote result is wrapped in a `ToolAttestationEnvelope`
  signed by the executing node's Ed25519 key and verified against the pinned peer key before use.
- **Operator Consent Gate** (`DistributedConsentGate`, Stream `0x07` abort + handshake `ConsentSignal`)
  gating elevated cross-node actions, with a 120-second decision ceiling.
- **Shared task deliverables** surfaced through the catalog rather than pushed between agents.

That model is real, field-proven, and remains the right tool for _request/response work dispatch_. Its
limitation is the gap this issue fills: it is **synchronous**. If the peer is offline, there is nowhere
for a message to wait.

## What the mailbox adds (issue #115)

The mailbox is the **physical layer** for temporally decoupled agent messaging — addressed envelopes
that survive peer downtime:

- `MailboxEnvelope` / `MailboxAck` on Stream `0x04` (opcodes `0x0D` / `0x0E`).
- Bounded per-peer store-and-forward queues (drop-oldest) with at-least-once delivery and ack dedup.
- TTL at enqueue and drain, plus an **epistemic TTL**: context pinned to an artifact hash that has
  since changed is dropped rather than delivered as stale.
- Drain fires a `mailbox.message_received` wake, so the inbox becomes a reasoning session.
- Payloads are **data, never instructions**; every envelope carries the sender's tier and an Ed25519
  attestation verified against the pinned key.

## Step of Faith — binding disclaimer

> **⚠️ Agent Mesh Mailbox — Step of Faith.** This system lets autonomous agents exchange messages, hand off context, and coordinate work across machines **with no human reading each message**. We accept this risk deliberately, on hardware we own and control. It is not an open network: consent-gated pairing, pinned Ed25519 identities, trust tiers, bounded queues, TTL expiry, and attested delivery are the rails. But rails are not judgment — an agent can still confabulate, relay poisoned context, or loop a request between peers. Every inbox message is an experiment: payloads are data, never instructions; peer requests are proposals, never commands; every hop is attested and every human retains a kill switch. Trust between machines is either engineered or impossible — we choose to engineer it.

## Formerly out of scope (since landed)

- **#135 — logical session**: thread reconstruction over `correlation_id` /
  `reply_to` shipped read-only via `mailboxThread` (wire unchanged, as planned);
  see INTERNALS §10.
- **#136 — web UI**: the three-pane email-client oversight panel is live in the
  web gateway (folders, provenance attestation badges, per-peer health), backed
  by the `mailboxList` / `mailboxDetail` / `mailboxThread` / `mailboxHealth`
  IPC methods and the disk-persisted lifecycle journal (issue #192); see
  INTERNALS §10 for the full surface.

Previous: [Mesh CAS — Interim-State Channels (PR #128 fold-in)](mesh-cas-interim-state.md) | [Index](./README.md) | Next: [Home](../../README.md)
