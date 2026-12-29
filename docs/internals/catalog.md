# Unified Catalog & Provenance Indexer

[Home](../../README.md) > [internals](./README.md) > **Unified Catalog & Provenance Indexer**

## Contents

- [Unified Resource Names (URNs)](#unified-resource-names-urns)
- [Dynamic Versioned Naming & Pointer Management](#dynamic-versioned-naming--pointer-management)
- [Catalog Storage, Optimistic Concurrency & Crash Recovery](#catalog-storage-optimistic-concurrency--crash-recovery)
- [Tooling & IPC](#tooling--ipc)
- [Freshness Engine & Staleness Detection](#freshness-engine--staleness-detection)
- [Reactive Freshness Projection (Red-Green & Salsa Early Cutoff)](#reactive-freshness-projection-red-green--salsa-early-cutoff)

## 9. 🗂️ Unified Catalog & Provenance Indexer

Kervan provides a centralized, cross-project indexing and cataloging engine (`kervan-core/src/engine/catalog/`). It acts as a single source of truth for tracking assets across five extensible categories: `artifact`, `skill`, `prompt`, `plugin`, and `memory`.

### Unified Resource Names (URNs)

Every catalog entry is globally addressable via a deterministic URN:

```text
urn:kervan:<category>:<project>:<resource_id>
```

- `category`: The subsystem category (`artifact`, `skill`, `prompt`, `plugin`, `memory`).
- `project`: Project slug detected from git remote/root directory (or `global`).
- `resource_id`: Subsystem-unique resource identifier (e.g., `reviewer-report-html`).

### Dynamic Versioned Naming & Pointer Management

When sub-agents produce deliverables, `NamingTemplateEngine` resolves versioned deliverable paths to avoid collision and maintain full historical traceability:

- **Versioned Path**: Evaluated from template patterns (e.g. `{project}_{branch}_{short_sha}_{agent}.{ext}`).
- **Pointer (`.latest`)**: Created atomically alongside the versioned asset using `fs_atomic::replace_symlink_atomic`. On Unix systems, relative symlinks are used (`pathdiff::diff_paths`) via temporary symlinks and POSIX atomic `rename`; on Windows or restricted filesystems, atomic copy via `atomic-write-file` is utilized as a transparent fallback.
- **Idempotent Unchanged Fast Path**: When the latest stream event already carries the submitted content hash, the pointer is re-aimed at the **recorded** `payload.versioned_path` (after an in-tree and existence check) instead of a caller-supplied path that may never have been written. The recorded `base_version` must match the caller's expectation, and a failed pointer swap is returned as an error rather than reported as `Unchanged`.
- **Git Provenance**: Automatically captures commit hash, branch name, dirty worktree status, team ID, agent ID, and generator model.

### Catalog Storage, Optimistic Concurrency & Crash Recovery

- **Event Sourcing**: The single source of truth is an append-only SQLite WAL event log at `.kervan/catalog-events.db` (`synchronous=FULL`, `busy_timeout=5000`). Events (`EntryRecorded`, `EntryRemoved`, `EntryInvalidated`, `EntryRevalidated`, `DeliverableVersionRecorded`) are recorded with monotonic `seq` positions and per-stream versioning.
- **Deliverable Stream Identity**: Deliverables use stable stream keys formatted as `deliverable/<project_slug>/<pointer_rel_path>`.
- **Rel-Path Boundary**: `record_deliverable` validates `pointer_rel`/`versioned_rel` with `fs_atomic::validate_in_tree_rel` before joining them under the project `cwd`; absolute fragments (which would replace the join base) and `..` components are rejected with `CatalogError::InvalidPath`.
- **Optimistic Concurrency (`append_if`)**: Writes enforce `Compare` precondition checks asserting that the stream is at the expected `base_version` captured when agent execution begins. Multi-stream comparisons run atomically inside a single `BEGIN IMMEDIATE` transaction.
- **Conflict Resolution Policies**:
  - `keep_both` (default): Preserves the newly written versioned file on disk for inspection without updating the pointer; emits `TeamEvent::ArtifactConflict`.
  - `reject`: Removes conflicting files from disk.
  - `supersede`: Unconditionally force-appends the deliverable version and advances the pointer.
- **Crash Recovery & Orphan GC (`reconcile_pointers`)**: On daemon startup, `reconcile_pointers` reconciles all pointers against committed SQLite events, repairing missing or stale pointers and garbage-collecting uncommitted orphan versioned files from crashes.
- **Derived JSONL Snapshot**: `.kervan/catalog.jsonl` is maintained as a derived, debounced export written atomically via `atomic-write-file` with full directory fsync. Each flush reserves a generation with a compare-exchange, so a snapshot taken before a concurrent insert is declined rather than committed stale; the daemon awaits the exporter worker during shutdown, so a dead worker surfaces instead of being silently detached (#848, #851).
- **Pure Replay & Projection**: On open, `CatalogStore` replays event records through a pure fold to reconstruct in-memory indices (`O(1)` URN, category, path lookups, and an inverted upstream-to-dependents dependency graph).
- **Sha-Aware Registration (ADR Phase 1)**: `CatalogEvent::EntryRegistered` carries serde-default provenance fields (`content_sha256`, `origin_node`, `agent_id`, `team_id`); pre-change event JSON replays unchanged. The fold maintains a content-hash index (`by_content_hash`) answering `CatalogStore::find_by_sha` and the `CatalogQuery.content_sha256` filter. Registrations that vouch for content addressing stamp `metadata.content_sha256` (harvest backfill via `DeliverableOutcome::content_hash`; CAS land-time registration stamps it plus `metadata.origin_node`). Entries carrying the sha marker are immutable: freshness skips git-head/branch/working-tree and ambient-mtime staleness (tamper detection, TTL, and upstream dirtiness still apply) — mutable-alias staleness is unaffected.
- **Provenance Federation (ADR Phase 2, #208)**: Both sides of a CAS transfer now register. The publishing node's worker (`mesh::cas_publish` + `MeshWorker::set_catalog_store`) emits an origin-side `EntryRegistered` for every manifest-declared publication — sha computed locally from the just-written bytes, `origin_node` = the publisher's own URN, `perspective: "publisher"`; cache-only writes never register and emission is non-fatal. The landing node's Phase-1 entry stamps `perspective: "landing"`; both carry `attested` state (the manifest rides the Ed25519-signed response). The new fields (`perspective`, `attested`, `min_viewer_tier`) are serde-default, so Phase-1 events replay unchanged. The fleet-level `FleetArtifactFold` (federation/fleet_fold.rs) extends `by_content_hash` to the bus: it collapses registration envelopes into ONE logical artifact per `content_sha256` carrying both viewpoints, deduped by node+perspective. The fold is wired into the daemon's `FederatedCatalog::spawn_bus_listener` (every registration event folds live), bounded at 4096 logical artifacts with stalest-first eviction, and surfaces its sha-deduped total as `FleetStatusReport.total_logical_artifacts` (`catalogFleetStatus` / `kervan-team catalog fleet`).
- **Exact Lineage Matching**: Dependencies are tracked via exact `InputRef{urn, version, content_hash}` indices rather than substring matching, eliminating false-positive invalidations.
- **Resumable Event Watch & Cursors (`EventWatcher`)**: Provides gap-free, ordered event streaming with seamless historical-to-live handoff. Watchers subscribe to the live notification bus before querying SQLite WAL, replay historical events up to the log head, and drain buffered events deduplicated by `seq`. If channel lag occurs (`RecvError::Lagged`), the cursor automatically falls back to SQLite range queries at the last delivered sequence number; slow consumers exceeding `max_lag` are disconnected cleanly.
- **Cross-Process Tailing & Fold (`data_version` Poller)**: Background poller checks `PRAGMA data_version` and head sequence (~250ms interval), waking up local watchers when external CLI processes commit writes to SQLite WAL. The daemon folds each broadcast record into `CatalogStore`'s in-memory indices and freshness projection under a short per-record lock, so foreign writes become visible without a restart. The `data_version` poller folds records in place via `CatalogStore::fold_records` rather than swapping a rebuilt state, so a local write landing during the read cannot be lost (`CatalogStore::refresh` uses the same helper). Because the notification bus also carries local writes, `FreshnessProjection::apply_event` tracks the highest applied seq per URN: a late-folded older revalidation cannot publish a stale Green, while events for other URNs still apply. An externally folded `EntryRecorded` with a changed hash yellows the dependent closure just like an on-demand recheck.
- **Persistent Consumer Checkpoints**: `consumer_checkpoints(consumer PRIMARY KEY, seq, updated_at)` SQLite table (schema v2) tracks acknowledged positions, allowing gateways and consumers to resume without missing events across restarts.
- **Real-time Broadcast**: Emits `CatalogEvent` notifications through a Tokio broadcast channel.

### Tooling & IPC

- **`CatalogTool`**: Built-in discovery tool for sub-agents with `is_read_only = true` and `is_concurrency_safe = true`. Supports `search`, `get`, `list`, `status`/`freshness`, `history` (event evolution), and `why` (causal staleness root cause diagnosis) actions. `project: "<slug>"` routes the whole query to that registered project's store; `cross_project: true` fans the query out over every registered project's store and labels each result with its serving project. On `search`, an optional `content_sha256` (hex digest from a CAS deliverables manifest) narrows results to entries whose `content_hash` equals it — the same exact-match find-by-sha contract as the library; a wrong digest or bare prefix returns nothing. A sha-pinned query never rides the hybrid engine (on either the local or the `cross_project` path): the identity lookup must not widen into a fuzzy keyword best-effort.
- **`UnifiedSearchTool`**: Built-in omni-discovery tool with `is_read_only = true` and `is_concurrency_safe = true` (aliases: `unified_search`, `omni_search`). Bridges long-term memory (facts, preferences, architectural ADR decisions, and episodic incidents) and fleet catalog deliverables into a single unified search surface. Executes parallel retrieval (`tokio::join!`), merges and ranks hits by importance/BM25/vector scores, supports faceted filtering (`all`, `memory`, `deliverable`, `decision`, `incident`), records decay recall boosts on local memory hits, and supports cross-project fleet discovery via `ProjectRegistry` without mutating foreign stores. Wired through `unifiedSearch` IPC RPC method, interactive CLI `/find`, and Gateway SDK `/find` command across Telegram, Feishu, WhatsApp, and Web gateways.
- **`ProjectTool`**: Built-in multi-workspace discovery tool with `is_read_only = true` and `is_concurrency_safe = true` for `list` and `get` operations (aliases: `projects`, `workspace`, `ProjectListTool`). Exposes `ProjectRegistry` to autonomous agents so they can discover registered repositories, inspect workspace paths, register new projects, and resolve target project IDs before dispatching cross-project teams via `TeamTool`.
- **`CronTool`**: Built-in periodic scheduling and reminder tool with `is_read_only = true` and `is_concurrency_safe = true` for `list` operations (aliases: `cron`, `schedule`, `reminder`, `ScheduleTool`). Exposes `CronManager` (`~/.kervan/cron.json`) to autonomous agents so they can schedule recurring periodic checks, background maintenance, and future reminders via `list`, `add`, `remove`, and `toggle` operations.
- **`TaskTool`**: Built-in background task management tool with `is_read_only = true` and `is_concurrency_safe = true` for `list` and `status` operations (aliases: `task`, `bg_task`, `background_task`, `BackgroundTaskTool`). Exposes `TaskManager` to autonomous agents so they can launch independent QueryEngines in the background, query state/results, or cooperatively abort tasks. Background-child toolbelts apply the shared `SUBAGENT_EXCLUDED_TOOLS` list (`CronTool`, `WakeTool`, `TeamTool`, `AgentTool`, `ToolSearchTool`, `MemoryTool`, `Evolve`, `TaskTool`) — anti-forkbomb plus the same governance boundary as team sub-agents, since background children sit outside team budget, policy and abort control; an originating `caller_node_urn` is propagated into the child's tool context. An optional `on_completion` hook triggers a wake subscription or runs an inline follow-up prompt in a fresh wake session when the task reaches terminal status (it does not depend on the child's `WakeTool`). The task registry caps terminal tasks (`Completed`/`Failed`/`Aborted`) at the 20 most recent by completion time — evicting older entries so a long-lived daemon does not accumulate full result texts — and both the `list` operation and the `taskList` IPC endpoint return a result-free projection (`result: null`); the full output stays retrievable per task via `status`/`taskStatus`.
- **`WakeTool`**: Built-in event-driven wake subscription tool with `is_read_only = true` and `is_concurrency_safe = true` for `list`, `get`, and `history` operations (aliases: `wake`, `wakeup`, `event_subscription`, `WakeSubscriptionTool`). Exposes `WakeManager` (`~/.kervan/wake.json`) so agents can register "when event X fires, run this prompt in a fresh session" subscriptions over team/task completions, catalog artifacts, cron finishes, and webhooks; a guardrail stack (per-subscription rate limit, dedup window, quiet hours, daemon-wide concurrency cap, per-wake budget) bounds wake storms, and every fire or skip lands in a capped history surfaced by the `history` operation alongside lifetime fired/skipped totals (see [EVENT-WAKEUPS.md](../operations/README.md)). Completion hooks (`on_completion` on `TaskTool` starts and `TeamTool` dispatches, stashed as the `wake_completion_hook` metadata key) resolve through `wake::dispatch_completion_hook`: an exact subscription name triggers only that subscription, any other text runs as an inline follow-up session seeded with the task output / team outcome. The chained fix-loop envelope (#1101) is taught in the Task/Wake/Cron/Team/Todo prompts and pinned against its constants by `prompt_teaching_tests.rs` (#1103): results travel as deliverable files because the follow-up snippet is capped at `FOLLOWUP_SNIPPET_CHARS` (2 000 chars — a pointer, not the payload); wake subscriptions inherit a 60 s default rate limit (`min_interval_secs: 0` disables, dedup by summary hash when `dedup_window_secs` is set) and history/`last_result` truncate to 500 chars; cron prompts chain by starting a Task with `on_completion`; team `Skipped` is terminal with `skip_reason` in metadata; loops stop at a declared max-rounds budget. Visibility: cron/task/team-skip/wake-skip lifecycles emit feed events (#1104), and headless turns carry `origin` in telemetry (#1106).
- **IPC JSON-RPC**: `catalogList`, `catalogGet`, `catalogQuery`, `catalogFreshness`, `catalogWatch`, `catalogCheckpoint`, `catalogHistory`, `catalogWhy`, and `unifiedSearch` endpoints wired into `kervan-core` daemon; `catalog/event` notification streams committed events.
- **Gateway SDK & Slash Commands**: TypeScript cursor helper (`ts-ipc/gateway/catalogWatch.ts`) and cross-platform `/catalog [list|status|inspect|search|history|why|decisions]` slash commands with formatted cards and causal badges across Telegram, Feishu, WhatsApp, and Web gateways.
- **CLI Commands**: `kervan-team catalog list`, `kervan-team catalog inspect <urn|path>`, `kervan-team catalog status <urn|path>`, `kervan-team catalog history <urn|path>`, `kervan-team catalog why <urn|path>`, and `kervan-team catalog tail [--from N] [--follow] [--limit L]` with live daemon streaming and offline SQLite WAL fallback.

### Freshness Engine & Staleness Detection

The `FreshnessEngine` (`kervan-core/src/engine/catalog/freshness.rs`) provides multi-axis staleness evaluation:

1. **Multi-Axis Staleness Rules**:
   - **Git Commit Delta**: Compares generation commit SHA with current `HEAD`. If files matching `scope_paths` glob patterns changed, returns `Stale(CommitDelta)`. Uses an in-memory memoized `diff_cache` to avoid repeated `git diff` process invocations.
   - **Working Tree Dirtiness**: Checks `git status --porcelain` for uncommitted changes affecting scoped files, returning `Stale(WorkingTreeDirty)`.
   - **Non-Git Mtime Fallback**: For projects outside git, verifies disk `mtime` against the artifact's `created_at` timestamp.
   - **Physical Integrity & Hash Check**: Verifies the physical file exists on disk and computes its SHA-256 to detect out-of-band file modifications.
   - **Temporal TTL**: Evaluates artifact age against configurable category TTLs.
2. **Cascading DAG Invalidation**:
   - Upstream asset changes trigger `CatalogStore::invalidate_recursive`, walking dependent entries, marking metadata `is_dirty = true`, and broadcasting `CatalogEvent::EntryInvalidated`.
3. **Smart Rebuild Execution Gate (`--if-stale`)**:
   - `kervan-team run <workflow.json> --if-stale` inspects target leaf deliverables before spawning agent waves. If all deliverables are `Fresh`, the run is skipped immediately without consuming tokens or spawning LLM turns.

### Reactive Freshness Projection (Red-Green & Salsa Early Cutoff)

The `FreshnessProjection` (`kervan-core/src/engine/catalog/projection/`) provides sub-millisecond, zero-I/O freshness gating for the daemon and multi-agent teams:

1. **Red-Green Algorithm**:
   - Every catalog entry has an in-memory `VerdictKind`:
     - `Green` (`Known(Fresh)`): Entry and all upstreams are verified up-to-date; lookups return in $\mathcal{O}(1)$ time without file I/O or git diffs (p99 < 1 ms).
     - `Red` (`Known(Stale)`): Entry or an upstream dependency is provably stale.
     - `Yellow` (`NeedsRecheck`): Entry is dirty or pending evaluation against current filesystem/git state.
   - Bound by `max_verdict_age` (default 60 s) to trigger re-verification if cached beyond maximum allowed age.
   - A cached verdict also records the `content_hash`, workspace root, and `FreshnessPolicy` it was evaluated against. The warm path only returns it when all three match the current request; a changed hash or policy can no longer inherit a Green verdict for bytes that were never checked.
2. **Salsa Early Cutoff**:
   - Adapting the early-cutoff optimization from Salsa (`salsa-rs`): when an upstream source file or entry changes, it is rechecked. If its resulting content SHA-256 is unchanged (e.g. formatting or comment-only changes), its verdict returns to `Green` and downstream dependent invalidation halts immediately without cascading.
   - When the hash _does_ change, the downstream closure is invalidated to `Yellow` even if the recheck itself is still Fresh; dependents verified against the old bytes must be re-evaluated.
3. **Dependency Graph & Cycle Rejection**:
   - Exact `InputRef` dependencies are tracked in a `petgraph::stable_graph::StableDiGraph`.
   - Cycle detection rejects cyclic edges immediately with `CatalogError::DependencyCycle` before updating graph state.
4. **Single-Flight Concurrency**:
   - Concurrent requests for the same entry URN coalesce into a single execution through Tokio broadcast channels, preventing redundant rechecks under bursty traffic.
5. **Generation Counters & Race Discard**:
   - Monotonic generation counters per URN ensure that stale rechecks completing after an invalidating event are discarded.
6. **Filesystem Watching (`CatalogWatcher`)**:
   - Powered by `notify` 8.2 and `notify-debouncer-full` 0.5.
   - Watches only the static path prefixes of entry `scope_paths`, ignoring files matching `.gitignore`.
   - Coalesces rapid edit bursts with a 300 ms debounce window.
   - Detects git ref updates (`.git/HEAD`, `.git/refs/`, `.git/index`) to mark git-scoped artifacts `Yellow`.
7. **TTL Wheel & Periodic Reconciliation Sweeper**:
   - `TtlManager` using `tokio_util::time::DelayQueue` invalidates entries when their TTL expires.
   - Background reconciliation sweeper periodically validates a sample of entries and heals any detected drift.
8. **Configuration & Operational Modes**:
   - Enabled in `~/.kervan/config.json` via `catalog.reactive = true` (default).
   - In daemon mode: operates reactively with filesystem watcher and in-memory projection.
   - In CLI mode: operates in `OnDemand` mode, computing verdicts on demand with parity to reactive results.

Previous: [Team Artifact Deliverables](team-artifacts.md) | [Index](./README.md) | Next: [Catalog Ecosystem & DAG Scheduler](catalog-ecosystem.md)
