# Mesh CAS — Interim-State Channels (PR #128 fold-in)

[Home](../../README.md) > [reference](./README.md) > **Mesh CAS — Interim-State Channels (PR #128 fold-in)**

## Contents

- [Context](#context)
- [The interim channels (PR #128)](#the-interim-channels-pr-128)
- [1. Deliverable sync via git-sync](#1-deliverable-sync-via-git-sync)
- [2. Node self-update via checksummed HTTPS releases](#2-node-self-update-via-checksummed-https-releases)
- [3. Live cross-node upgrades via HTTP side-channel](#3-live-cross-node-upgrades-via-http-side-channel)
- [Why in-mesh CAS supersedes these for deliverables](#why-in-mesh-cas-supersedes-these-for-deliverables)

> **Status:** Superseded by in-mesh CAS deliverable transfer (issue #114, Stream `0x06`).
> This document captures the _interim_ deliverable-distribution channels documented in PR #128,
> which were the stop-gap while the in-mesh CAS path (Plan 23E's deliverable-transfer half)
> was wire-or-deleted in PR #84. Issue #114 re-implements the in-mesh path, so these interim
> channels are no longer the primary mechanism — they remain available as out-of-band fallbacks.

## Context

Plan 23E split into two halves:

- **Federated omni-search (Stream `0x08`)** — shipped in PR #84 and remains live.
- **Content-addressed deliverable transfer (Stream `0x06`)** — wire-or-deleted in PR #84 as a
  zero-traffic surface (no tool or IPC method produced or consumed its frames).

With the in-mesh path absent, PR #128 scoped cross-node deliverable distribution to **interim
channels** operating _outside_ the mesh transport. Issue #114 revives the in-mesh CAS path
(`kervan-core/src/mesh/cas.rs`, opcodes `0x12`/`0x13`/`0x14` on Stream `0x06`), making the
interim channels secondary.

## The interim channels (PR #128)

### 1. Deliverable sync via git-sync

- Deliverables are exchanged between nodes by **git-sync** of the catalog/deliverables tree
  (the same repo or a dedicated mirror), not over the mesh socket.
- Each node pulls the latest tree and resolves artifacts by URN from its local clone.
- Trust rests on the git remote's authenticity and the catalog `content_hash` recorded at index
  time; verification is _post-sync_, not inline on the wire.

### 2. Node self-update via checksummed HTTPS releases

- Binary/node releases are fetched from a **checksummed HTTPS release channel** (a signed
  manifest listing each artifact's SHA-256).
- A node upgrades by downloading the matching binary, **verifying the SHA-256 against the
  manifest**, and atomically installing it (replace + restart).
- This bypasses the mesh entirely; it is the channel for _code_ distribution, not user
  deliverables.

### 3. Live cross-node upgrades via HTTP side-channel

- For a running node to pull a newer artifact or self-update in place, an **HTTP side-channel**
  (out-of-band, not Stream `0x06`) performs:
  `fetch → sha256-verify → atomic install`.
- The side-channel reuses the same verification discipline (SHA-256 must match before any
  byte is promoted) that the in-mesh CAS path now enforces end-to-end.

## Why in-mesh CAS supersedes these for deliverables

The in-mesh CAS path (issue #114) provides what the interim channels could not:

- **In-band, authenticated transfer** over the existing Noise XX session — no separate git remote
  or HTTP endpoint to provision.
- **Per-chunk SHA-256 verification** with a final hash ack, failing closed on any mismatch
  (purge + reject) — matching the `fetch → sha256-verify → atomic install` discipline inline.
- **Tenant isolation** via `MeshPeer::allows_project`, so a peer only receives deliverables for
  projects it is authorized to see.
- **Resumable transfers** via `start_offset` for interrupted fetches.

The interim channels remain valid out-of-band options (especially node _binaries_ via the
checksummed HTTPS release channel), but user **deliverables** should now flow over Stream `0x06`.

Previous: [Important Files](important-files.md) | [Index](./README.md) | Next: [Mesh Agent Mailbox — Interim State (PR #129 fold-in)](mesh-mailbox-interim-state.md)
