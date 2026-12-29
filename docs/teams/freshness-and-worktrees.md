# Smart Rebuild & Worktree Workspaces

[Home](../../README.md) > [teams](./README.md) > **Smart Rebuild & Worktree Workspaces**

## Contents

- [3.5 Smart Rebuild & Freshness Gates (`--if-stale`)](#35-smart-rebuild--freshness-gates---if-stale)
- [Cross-Project Queries & Dispatch Cataloging](#cross-project-queries--dispatch-cataloging)
- [3.6.1 Unified Cognitive & Deliverable Discovery (`UnifiedSearchTool`)](#361-unified-cognitive--deliverable-discovery-unifiedsearchtool)
- [3.7 Auto-Decision Memory Extraction from Deliverables](#37-auto-decision-memory-extraction-from-deliverables)
- [3.4 Episodic Invalidation & Staleness Cases](#34-episodic-invalidation--staleness-cases)
- [3.8 Ephemeral Git Worktree Team Workspaces](#38-ephemeral-git-worktree-team-workspaces)
- [Configuration Knobs:](#configuration-knobs)
- [Isolation Architecture:](#isolation-architecture)

## 3.5 Smart Rebuild & Freshness Gates (`--if-stale`)

Kervan includes a multi-axis Freshness Engine that prevents redundant execution of expensive agent workflows:

```bash
kervan-team run software_audit_dag.json --if-stale
```

In autonomous agent calls via `TeamTool`:

```json
{
  "task": "Audit authentication security boundaries",
  "template": "software_audit",
  "if_stale": true,
  "deliverables": ["out/AUDIT_REPORT.html"]
}
```

If the target deliverables (e.g. `out/AUDIT_REPORT.html`) are already up-to-date with current Git commits, working tree state, and SHA-256 hashes, execution is bypassed immediately without consuming tokens:

```text
⚡ Deliverable is fresh. Skipping execution.
   Cached deliverable: out/AUDIT_REPORT.html
```

When connected to a running daemon (`catalog.reactive = true`), freshness evaluation uses the in-memory `FreshnessProjection` with Red-Green caching and Salsa early cutoff, resolving warm status checks in $\mathcal{O}(1)$ time (< 1 ms) without disk I/O.

To inspect an artifact or URN's staleness details directly:

```bash
kervan-team catalog status out/AUDIT_REPORT.html
```

Or via `CatalogTool`:

```json
{
  "action": "status",
  "path": "out/AUDIT_REPORT.html"
}
```

### Cross-Project Queries & Dispatch Cataloging

Each registered workspace owns its own catalog store (`<project>/.kervan/catalog-events.db`). `CatalogTool` reaches beyond the local store in two ways:

- `project: "<slug>"` routes the whole query to that registered project's store (freshness evaluated against the project's workspace root). Takes precedence over `cross_project` when both are given.
- `cross_project: true` fans the query out over every registered project's store and labels each result with its serving `project` slug. Cross-project `search` defaults to 20 results; `list` is unbounded like the local action.

```json
{
  "action": "search",
  "query": "jwt authentication verifier",
  "category": "artifact",
  "cross_project": true,
  "hybrid": true
}
```

Passing `hybrid: true` (or enabling `catalog.search.enabled` in configuration) activates the fleet-wide hybrid semantic search engine (combining Okapi BM25 token matching with 128-dimensional dense vector similarity via Reciprocal Rank Fusion), prioritizing fresh deliverables (`🟢 Fresh`) over stale ones (`🔴 Stale`).

### 3.6.1 Unified Cognitive & Deliverable Discovery (`UnifiedSearchTool`)

Autonomous sub-agents and lead synthesizers can search across both cognitive memory (facts, preferences, architectural ADR decisions, and episodic incidents) and physical catalog deliverables in a single step using `UnifiedSearchTool` (`unified_search` / `omni_search`):

```json
{
  "query": "authentication bearer token verifier",
  "scope": "all",
  "cross_project": true
}
```

Matches are tagged with badges (`[DECISION]`, `[INCIDENT]`, `[DELIVERABLE]`, `[FACT]`, `[PREFERENCE]`) and deliverable freshness indicators (`🟢 Fresh` / `🔴 Stale`). Local memory matches receive a decay recall boost, while foreign project reads are strictly read-only. Operators can execute `/find <query> [--scope ...]` in the CLI and across all chat gateways.

When a team is dispatched with `project: "<slug>"`, deliverables declared via `output_file` are cataloged in the **target project's** store (not the dispatching workspace's), so the target project can query its own deliverables back via `CatalogTool`, `if_stale`, and `required_deliverables`. Deliverable URNs are minted with the target's registry slug, so `get`/`status`/`history`/`why` by URN resolve to the target store from any workspace. The `required_deliverables` and `if_stale` gates consult the target project's store for the duration of the dispatch.

## 3.7 Auto-Decision Memory Extraction from Deliverables

When a sub-agent team authors design documents, ADRs, or RFCs, the daemon automatically harvests architectural decisions directly into `MemoryStore` under `category: "decision"` with provenance `source: "deliverable:<urn>"`:

```bash
# List all architectural decisions for a project:
kervan-team decisions list [--project <slug>] [--category decision] [--json]

# Manually extract decisions from an existing deliverable or URN:
kervan-team catalog extract-decisions docs/adr/0001-record-architecture.md [--dry-run]
```

Unknown flags and stray positional arguments fail closed — a typo'd `--dryrun` is rejected with the accepted-flag list instead of silently running the real persist — and the command reports truthful persistence outcomes (`created` / `updated` / `skipped`, plus `rejected` / `failed` when any decision did not land in memory). Value-taking flags refuse another flag as their value (`--project --dry-run` errors out instead of eating `--dry-run` and falling back to the default memory store). The ✓ glyph appears only when something actually persisted: a zero-persist run that still parsed decisions shows ⚠️, and when decision extraction is disabled in memory config the command says so explicitly instead of printing an unexplained "Persisted 0".

Sub-agents in subsequent waves or future team sessions can query these decisions directly via `MemorySearchTool(category: "decision")`.

## 3.4 Episodic Invalidation & Staleness Cases

When upstream deliverables change across project boundaries or when an agent encounters verification errors against stale dependencies, the engine records episodic incident cases directly into `MemoryStore`:

- **Upstream Breakages (`[STALENESS-CASE]`)**: Invalidation chains are traced via `CausalityGraph` (e.g. `shared-sdk:types.d.ts -> auth-service:token.rs -> web-client:api.ts`).
- **Task Verification Failures (`[INCIDENT]`)**: If a sub-agent task fails while dependent deliverables are marked `is_dirty` or Red in freshness projection, the incident captures the error trace and generates a recommended mitigation.
- **Flap Dampening**: An internal `IncidentFlapFilter` enforces a cooldown window to prevent flapping or repeated logging during transient dirty states.

## 3.8 Ephemeral Git Worktree Team Workspaces

When executing parallel waves, multi-agent DAGs, or sequence chains, parallel workers can run into filesystem conflicts, concurrent compiler lockups (`cargo build`, `npm run build`), or dirty working tree collisions. Kervan provides **Ephemeral Git Worktree Isolation** to sandbox concurrent sub-agents:

```json
{
  "name": "Full-Stack Feature Team",
  "mode": "dag",
  "isolate_worktrees": true,
  "git_merge_strategy": "commit",
  "git_author": {
    "name": "Alex Developer",
    "email": "alex@example.com"
  },
  "agents": [
    {
      "id": "backend_engineer",
      "name": "Backend Engineer",
      "prompt": "Implement database schema in src/db/...",
      "dependencies": []
    },
    {
      "id": "frontend_engineer",
      "name": "Frontend Engineer",
      "prompt": "Implement React views in src/ui/...",
      "dependencies": []
    }
  ]
}
```

### Configuration Knobs:

- **`isolate_worktrees`** (`bool`, default `false`): Enables physical worktree sandboxing for parallel tasks. Isolated teams may still dispatch affinity-pinned agents to mesh peers: the caller sends `base_ref` and `target_branch`, and the executing node materializes a git worktree of its registered local clone of the same project (matched by slug) from that base, so each host keeps its own branch-level isolation. On success the executing node deterministically commits any uncommitted work, returns a bounded binary patch (base64-framed so DLP scrubbing cannot corrupt diff bytes) against the worktree's start commit in the signed response, and cleans up its worktree; the caller decodes and applies the patch to a local worktree and routes it through the normal harvest/merge/conflict path (failing loudly if the patch is absent or cannot be applied, and retaining the peer worktree with an explicit reason when commit, diff, or cleanup fails). A missing or stale peer clone fails loudly before dispatch. The executing node gates inbound dispatch structurally (#412): the caller's pinned trust tier must be `Director` or above, and the requested project must pass the executing node's tenant boundary (`MeshPeer::allows_project`, which fails closed for freshly pinned peers until `allowed_projects` is scoped in `mesh_peers.json`). Without `isolate_worktrees`, remote agents run in an empty ephemeral directory on the peer with no checkout of the caller's project; the dispatch emits a `sandbox: empty_ephemeral` feed extra and a `remote_sandbox_notice` in the result metadata, so ordinary workspace edits are not returned — use declared CAS deliverables or enable worktree isolation.
- **`git_merge_strategy`** (`"commit"` | `"squash"`, default `"commit"`):
  - `"commit"`: Merges completed task branches into the working branch via fast-forward or 3-way merge commit.
  - `"squash"`: Stages all worktree modifications into the working tree and index (`git merge --squash`) without creating a commit, preserving user staging ownership for interactive review and custom commit messaging.
- **`git_author`** (`{ name, email }`, optional):
  - **Inherit User Config (Default)**: If omitted, the engine automatically inherits your existing git identity from `git config user.name` and `git config user.email` (local or global), ensuring that subsequent `git push` commands attribute commits to your account.
  - **Custom Bot Override**: When specified, commits are authored under the provided name and email (e.g. for bot tracking in team environments).
  - **Fallback**: Only falls back to `Kervan SubAgent <subagent@kervan.local>` if git identity is entirely unconfigured.

### Isolation Architecture:

1. **Per-Agent Sandboxing**: For each agent in a parallel wave, `WorktreeManager` allocates a detached worktree under `.kervan/worktrees/<team_id>-<agent_id>/` branched from `HEAD`. Sequence-mode teams get the same contract (#641): each local agent runs in its own worktree, and a completed agent's commits merge into the target branch immediately after it finishes — with the default `commit` merge strategy (`squash` only stages into the host index, so the next agent does not see it as committed work) — before the next agent's worktree is branched, so agent N+1 sees agent N's committed work; the end-of-chain sweep harvests only skipped/aborted leftovers — and an unresolvable target fails loudly at pre-flight instead of silently running unisolated. Agent identifiers are sanitized with a digest of the original when characters are replaced, so two ids that differ only in punctuation (`reviewer:1` vs `reviewer_1`) cannot collide on one worktree path or branch.
2. **Tool Jail**: Sub-agent tool executions (`BashTool`, `FileWriteTool`, `FileEditTool`) run inside the agent's dedicated worktree directory as `cwd`.
3. **Hermetic Task Commits**: On task success, uncommitted deliverables and modifications are committed using the resolved author identity. If the commit itself fails (hook refusal, lock contention, signing failure), the agent fails loudly and the worktree is preserved with all uncommitted work intact — it is never silently reported as success.
4. **Wave Barrier Atomic Integration**:
   - At wave completion, branches are sequentially merged into the base branch.
   - Zero-side-effect pre-flight checks (`git merge-tree --write-tree`) verify 3-way merges completely in memory before touching the main branch.
   - If clean, the merge is applied to the target branch (or squashed into staging if `"squash"` is selected).
   - If conflicts arise, the main repository remains completely untouched (zero conflict markers). The worktree is preserved for operator inspection, and the task fails with detailed diagnostic lists of conflicted files.
   - **Preserved means preserved**: a worktree is torn down only after its work is provably merged (or the agent produced no work). Conflicted, failed, or otherwise unmerged worktrees survive the run — and `cleanup_orphans` keeps any worktree branch whose commits are not reachable from another branch, plus any checkout with uncommitted changes.
5. **Orphan Cleanup**: On startup, `WorktreeManager::cleanup_orphans` scans `.kervan/worktrees/` and removes only stale, already-merged residue from crashed sessions. Worktrees with unmerged commits or uncommitted changes are preserved (with a warning), so "preserved for inspection" survives daemon restarts.

---

Previous: [kervan-team Workbench & Cockpit](workbench.md) | [Index](./README.md) | Next: [Gateway Slash Commands (/team)](slash-commands.md)
