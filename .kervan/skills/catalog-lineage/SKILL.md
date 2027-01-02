---

name: catalog-lineage
description: Event-sourced asset catalog, deliverable freshness gates, W3C PROV root-cause staleness diagnosis, and episodic incidents.
---

# Asset Catalog & Lineage Tracking (`catalog-lineage`)

This skill teaches agents how to interact with Kervan's event-sourced asset catalog (`CatalogTool`), evaluate deliverable freshness, diagnose root-cause staleness with W3C PROV lineage, conduct historical time-travel, and record episodic incidents.

---

## 1. Deliverable Freshness & Central Catalog Integration

Sub-agent teams integrate directly with Kervan's event-sourced asset catalog (`CatalogTool`):

### 1. Pre-flight Freshness Gates

Before invoking an expensive multi-agent workflow, check whether prior deliverables are already fresh:

```json
{
  "action": "status",
  "path": "docs/history/AUDIT_REPORT.html"
}
```

Or pass `"if_stale": true` directly to `TeamTool`. If all declared output deliverables are fresh on disk, team execution skips safely to conserve API credits.

### 2. Root-Cause Invalidation Diagnosis (`why`)

When an output deliverable is reported `STALE`, diagnose the exact root cause:

```json
{
  "action": "why",
  "path": "docs/history/AUDIT_REPORT.html"
}
```

This returns the exact W3C PROV causal chain: which source files changed, which git commit invalidated it, and which upstream tasks must be re-run.

### 3. Time-Travel & Historical Replay

Inspect how a deliverable evolved across past sequences using `action: "history"` or inspect state at a specific historical sequence using `"at": "<seq>"`.

### 4. Fleet-Wide Hybrid Semantic Discovery (`search` with `hybrid: true`)

Discover deliverables across projects by natural language intent or technical identifiers:

```json
{
  "action": "search",
  "query": "authentication bearer token verifier",
  "cross_project": true,
  "hybrid": true
}
```

Combines Okapi BM25 token matching with 128-dim dense vector cosine similarity via Reciprocal Rank Fusion (RRF), automatically boosting fresh deliverables (`🟢 Fresh`) over stale ones (`🔴 Stale`).

### 5. Unified Cognitive & Deliverable Discovery (`UnifiedSearchTool`)

Search across both cognitive memory (facts, preferences, architectural ADR decisions, and episodic incidents) and fleet catalog deliverables in a single step:

```json
{
  "query": "authentication bearer token verifier",
  "scope": "all",
  "cross_project": true,
  "mesh_scope": "all"
}
```

- Faceted filters: `"all"` (default), `"memory"`, `"deliverable"`, `"decision"`, `"incident"`, `"mesh"`.
- Mesh federation filters (`mesh_scope`): `"local"` (local daemon only), `"mesh"` (remote fleet mesh nodes only), or `"all"` (local + federated mesh).
- Results are tagged with badges: `[DECISION]`, `[INCIDENT]`, `[DELIVERABLE]`, `[FACT]`, `[PREFERENCE]`, and `[REMOTE: <node_alias>]`.

### 6. Provenance Federation, Tier Gate & Fleet Visibility (#208)

- **Two-sided registration**: every CAS transfer registers on BOTH nodes — the publisher stamps `perspective: "publisher"` (locally computed sha, own URN as origin), the landing node stamps `perspective: "landing"`; both carry `attested` state. The fleet fold dedupes registration events by `content_sha256` into one logical artifact per sha (both viewpoints, node+perspective idempotent), so `kervan-team catalog fleet` / `catalogFleetStatus` reports a `total_logical_artifacts` total that does not double-count transferred artifacts.
- **Tier gate**: entries whose metadata carries `min_viewer_tier` (a mesh `TrustTier` name, e.g. `"director"`) never surface in a lower-tier peer's federated search results. Malformed or non-string stamps hide the entry (fail closed); the quarantined `Untrusted` tier sees nothing at all. Accepting a `context_handoff` / `decision_request` mailbox message that references a local artifact auto-stamps it at the message's delivery tier — artifacts that rode a director-class exchange stay director-visible.
- **Fleet visibility**: a workspace with `catalog.fleet_visibility: "local-only"` (in its own `<project>/.kervan/config.json` — opt-out only, never a widening lever) is invisible to fleet queries, aggregates, and omni-search cross-project federation, and publishes nothing onto the fleet bus. When reasoning about missing cross-project hits, check whether the workspace opted out before assuming staleness.

### 7. Sha-Anchored Registration, find-by-sha & Freshness Exemption (ADR #180)

CAS-transfer artifacts are registered under their CONTENT identity, not just their path:

- **Sha-aware events**: `CatalogEvent::EntryRegistered` carries serde-default provenance — `content_sha256`, `origin_node`, `agent_id`, `team_id`, plus `perspective` (`"publisher"` on the publishing node, `"landing"` on the receiving node; see §1.6) and `attested`. Pre-wave event JSON replays unchanged (missing fields deserialize as `None`).
- **find-by-sha**: the catalog fold maintains a content-hash index answering `CatalogStore::find_by_sha(sha256_hex)` and the `CatalogQuery.content_sha256` filter; the fleet-level fold extends it across the bus. The artifact URN itself embeds the digest (`urn:kervan:artifact:<project>:<sha256>`), so a `get` by URN is already a sha-addressed lookup. Use sha lookup when several path aliases may point at the same immutable bytes — sha-pinned entries never go stale-by-content.
- **find-by-sha via CatalogTool (#223)**: tool callers resolve a sha straight from the surface — hold the `sha256` from a CAS deliverables manifest, then `CatalogTool(action: "search", content_sha256: "<sha256-hex>")` returns the registered entry: `urn`, `relative_path`, `metadata.origin_node`, `metadata.perspective`, and `provenance` (`agent_id`, `team_id`). Exact match only: a wrong digest returns an empty result, never a prefix or fuzzy best-effort.
- **Freshness exemption (W4)**: an entry whose metadata carries `content_sha256` is IMMUTABLE — freshness skips git-head/branch/working-tree and ambient-mtime staleness entirely (the staleness basis is the bytes themselves). Tamper detection (a hash mismatch still reports `Stale: ContentMismatch`), TTL, and explicit upstream dirtiness still apply, and mutable-alias entries without the sha marker keep the old behavior. Practical read: a sha-pinned artifact is never declared stale just because the repo moved on — but if its bytes on disk ever change, it goes `Stale: ContentMismatch` even when git says nothing relevant changed.

---

## 2. Architectural Deliverable Standard (ADR/RFC Format)

When sub-agents author architectural documents, design specifications, ADRs, or RFCs, the daemon automatically extracts architectural decisions directly into `MemoryStore` under category `"decision"` with provenance `source: "deliverable:<urn>"`. The URN keys on the deliverable's canonical pointer identity (project + agent + pointer rel path) and is stable across revisions — do not correlate it with `agent.metadata["artifact_urn"]`, which is the timestamped versioned-artifact URN.

### Format Conventions

#### Format A: Standard ADR / RFC (MADR / Nygard Headers)

Use file paths such as `docs/adr/*.md`, `docs/rfcs/*.md`, `rfc-*.md`, or include frontmatter `type: adr`:

```markdown
# 0001: Use SQLite WAL for Event Store

## Context

We need durable event sourcing for the asset catalog that survives daemon restarts.

## Decision

We will use SQLite in WAL mode with a single writer connection and read-only query handles.

## Consequences

Mutations append to the event log; concurrent reads proceed without locking the write pipeline.
```

#### Format B: Synthesis & Executive Reports (`## Key Decisions`)

In multi-agent synthesis reports (such as audit reports or technical blueprints), provide a dedicated `## Key Decisions` section:

```markdown
## Key Decisions

- **Database Engine**: Adopt SQLite WAL for single-daemon transactional event logging.
- **IPC Protocol**: Retain JSON-RPC 2.0 over Unix domain sockets with newline framing.
```

---

## 3. Episodic Invalidation & Staleness Cases

When upstream deliverables change or tasks fail verification against stale contracts, Kervan preserves historical context through structured episodic incident memories in `MemoryStore` under `category: "fact"` with high importance (`0.85`):

- **`[STALENESS-CASE]`**: Upstream invalidations propagated via the event bus or `invalidate_recursive`. Captures trigger URN, affected downstream URN, and propagation lineage.
- **`[INCIDENT]`**: Task verification or build errors encountered by agents when dependent deliverables are dirty/stale. Captures failed agent ID, task name, and compiler error traces.

### Querying Episodic Incidents

```json
{
  "query": "staleness web-client",
  "category": "fact"
}
```

---

## 4. CLI Tooling: `kervan-team catalog`

```bash
# Check status and diagnose staleness:
kervan-team catalog status docs/history/AUDIT_REPORT.html
kervan-team catalog why docs/history/AUDIT_REPORT.html
kervan-team catalog history docs/history/AUDIT_REPORT.html

# Query architectural decisions extracted from deliverables:
kervan-team decisions list [--project <slug>] [--category decision] [--json]
```
