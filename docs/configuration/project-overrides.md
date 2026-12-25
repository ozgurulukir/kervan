# Project-Local Overrides

[Home](../../README.md) > [configuration](./README.md) > **Project-Local Overrides**

## Fleet Visibility (`catalog.fleet_visibility`)

Controls whether this workspace's catalog entries participate in fleet-wide discovery (#208 W7). Two values:

- `"origin-tagged"` (**default**): entries are visible to paired/authorized mesh peers with origin + attestation attribution (the ADR #180 Phase-1 behavior). Sensitive artifacts stamped `min_viewer_tier` (a mesh trust-tier name, e.g. `"director"`) surface only for tier-authorized viewers — the same `TrustTier` model the agent mailbox gate enforces. Stamps fail closed: malformed or non-string stamp values hide the entry, and the quarantined `Untrusted` tier sees nothing, stamp or not.
- `"local-only"`: this workspace NEVER leaks catalog entries into fleet queries/aggregates (`aggregate_fleet_status`, `query_all` fan-out, omni-search federation including the cross-project deliverable scan that serves remote peers) and publishes nothing onto the fleet event bus, so nothing propagates over the mesh bridge. Entries remain node-local.

Setting it globally (either value) in `~/.kervan/config.json` (governs the daemon's active workspace):

```json
{ "catalog": { "fleet_visibility": "local-only" } }
```

Per-workspace override in `<project>/.kervan/config.json` accepts **only** `"local-only"` (hide yourself; you can never use a repo-local file to widen exposure). The override applies both to the daemon's active workspace and to every other registered workspace when its store is opened for a fleet query — a repo can always hide its own entries, wherever they are served from. An absent knob means `"origin-tagged"` — zero behavior change for existing workspaces.

Fleet queries report the sha-deduped logical-artifact total (`total_logical_artifacts` in `catalogFleetStatus` / `kervan-team catalog fleet`): the same artifact registered by its publisher and its landing node counts once. Registration events feed a bounded in-memory fleet fold (stalest entries evicted past 4096 artifacts).

Sensitive stamps get a real producer through the mailbox doctrine: accepting a `context_handoff` or `decision_request` envelope that references a locally-held artifact stamps that artifact with the message class's own delivery tier (`director`) in the local catalog, so what rode a director-class exchange stays director-visible in fleet queries. The stamp is monotone — a director-class exchange never loosens an existing higher (or kill-switch malformed) stamp.

## CAS Deliverables & Catalog Registration

Remote sub-agent deliverables travel as **content-addressed CAS transfers**, not a shared filesystem (issues #180/#210, `mesh::cas_publish` + the CAS return leg):

- **Manifest-declared only**: publication covers exactly the paths declared in the `deliverables` list (threaded from the team spec's / team object's `agents[].deliverables`, the inline `TeamTool` agents list (#222), or the `subagent_task` request input). An empty or missing list means no publication — nothing is scraped from the execution directory. Every path is re-validated against worktree containment (absolute paths and `..` rejected), size-capped (`CAS_MAX_TRANSFER_BYTES`, 256 MiB), and capped at 16 files per dispatch.
- **Sha verified before landing**: each published file is hashed with a streaming SHA-256, and both transfer directions re-verify the digest — the worker before promoting bytes into its store, the caller before landing fetched bytes into the workspace. Catalog registration on both sides (publisher + landing perspectives) is sha-anchored with the VERIFIED digest; cache/CAS blobs are never registered.
- **The hash memo is local trusted state**: resumable re-publish keeps a per-store memo at `<store>/memo.json` mapping (project slug, canonical path, size, mtime) → sha256, so unchanged deliverables skip the re-hash/re-write and all-hit publishes log `resumable: N/N cache-hit`; a fetch whose sha is already in the caller's local store short-circuits before any network dial. This is the ccache-class tradeoff: content changed at the exact same size AND mtime yields a stale sha. Entries are written only from locally computed hashes — never from peer/network input. When that tradeoff is unacceptable (distrust, forensics), set `KERVAN_CAS_FORCE_REHASH=1` (see environment variables above) to force full re-hashing while still refreshing the memo.

Previous: [5-Tier Configuration Hierarchy](hierarchy.md) | [Index](./README.md) | Next: [Dynamic Configuration Hot-Reload](hot-reload.md)
