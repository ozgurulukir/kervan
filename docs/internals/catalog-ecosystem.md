# Catalog Ecosystem & DAG Scheduler

[Home](../../README.md) > [internals](./README.md) > **Catalog Ecosystem & DAG Scheduler**

## Ecosystem Layers & Lifecycle Tooling

The catalog provides pluggable ecosystem adapters via the `IndexLayer` trait (`kervan-core/src/engine/catalog/layers/`):

- **`ArtifactLayer`**: Manages team deliverables, audit reports, generated plans, and `.latest` pointer resolution. Provides retention pruning (`prune_directory`) keeping the last $N$ historical runs.
- **`SkillLayer`**: Bridges `discovery::skills`, indexing `SKILL.md` definitions across workspace and user locations with SHA-256 hashes and tool declarations.
- **`PromptDagLayer`**: Indexes workflow definitions from `dag_registry.json` and standalone DAG templates, extracting wave structures, cost estimates, and intent phrases.
- **`PluginMcpLayer`**: Discovers registered MCP servers and plugins, indexing command binaries, transports, and health states without storing secrets or environment variables.
- **`MemoryLayer`**: Tracks long-term memory store records (`memory.jsonl`), aggregating categories (`fact`, `preference`, `decision`) and active vs archived entries.

Management operations:

- **`CatalogStore::sync_all`**: Scans all registered ecosystem layers in parallel and synchronizes `.kervan/catalog.jsonl`.
- **CLI Commands**:
  - `kervan-team catalog list [--category <cat>] [--stale-only]` with real-time status badges (🟢 Fresh, 🟡 Expired, 🔴 Stale, ⚪ Missing).
  - `kervan-team catalog sync [--category <cat>]` for full or category-scoped discovery.
  - `kervan-team catalog prune [--keep <N>] [--older-than <duration>] [--dry-run]` for deliverable retention pruning and catalog compaction. Unknown flags are rejected instead of silently ignored, and `--keep` requires a valid number. Per-directory prune failures and catalog compaction errors are counted, appended to the summary line (`N error(s) — see log`), and fail the command instead of printing a green summary over partial work.
- **Gateway Slash Command**: `/catalog [list|status|inspect|search|decisions]` across Telegram, Feishu, WhatsApp, Web, and CLI.

## Causality Graph & Time-Travel Replay (W3C PROV & Deterministic Folds)

The catalog history subsystem (`kervan-core/src/engine/catalog/history/`) models provenance, root-cause lineage, and deterministic state evolution:

1. **W3C PROV Causality Graph (`CausalityGraph`)**:
   - Entities (`ProvNode::Entity { urn }`) and Activities (`ProvNode::Activity { id }`) structured over [`petgraph::stable_graph::StableDiGraph`].
   - Typed edges: `WasDerivedFrom` (from input dependencies), `WasGeneratedBy`, `WasInvalidatedBy` (from invalidation events), and `CausedBy` (from upstream causation identifiers).
   - Strict cycle rejection: cycle detection via `petgraph::algo::has_path_connecting` prevents cyclic data from corrupting lineage and returns `CatalogError::DependencyCycle`.
2. **Root-Cause Invalidation Explanations (`why`)**:
   - Backward graph traversal (`why`) walks from stale leaf deliverables up through causal invalidation steps to isolate the originating root cause.
   - Outputs sequence numbers, intermediate invalidating causes, and causation IDs.
3. **Deterministic Time-Travel Replay (`state_at`)**:
   - Reconstructs exact past catalog states at any sequence number or RFC 3339 timestamp by replaying pure `fold::apply` transitions up to the target slice.
   - Boundaries handled cleanly: targets before the first event produce an empty state with an informative notice; targets exceeding head clamp to head with an explanatory notice.
   - Retention-pruned history is reported, not silently replayed: `ReplayInfo.notice` states that earlier events were removed. `EventWatcher` refuses to resume from an explicit position before the earliest retained sequence (including during lag catch-up), so a pruned gap cannot masquerade as a clean handoff; a fresh watch with no explicit start attaches at the head and is never rejected by retention.
4. **Zero-Mutation Read-Only SQLite Storage**:
   - Replay and causality queries open `.kervan/catalog-events.db` via `CatalogEventLog::open_read_only` (`SQLITE_OPEN_READ_ONLY`).
   - Guarantees zero write operations (`PRAGMA data_version` remains strictly unchanged); write attempts fail closed.
5. **CLI Tooling & Interactive Navigator (kervan-team explore cockpit)**:
   - `kervan-team catalog history <urn> [--at <seq|timestamp>] [--json]`: Lists event evolution for an entry with sequence, timestamp, and causation details.
   - `kervan-team catalog why <urn> [--at <seq|timestamp>] [--json]`: Explains why an entry became stale by printing the causal chain back to the root cause.
   - `kervan-team explore <urn|path>` / `kervan-team catalog explore <urn|path>`: Full-terminal interactive terminal cockpit (`crossterm`) for scrubbed time-travel navigation (`←`/`→`/`h`/`l`), causal why tree traversal (`↑`/`↓`/`k`/`j`), focus switching (`Tab`), and upstream dependency drill-down (`Enter`/`Backspace`). Memoizes replay snapshots in memory for 60 FPS sub-millisecond scrubbing, operates in dual online IPC / offline SQLite WAL modes, and cleans up alternate screen/raw mode via RAII `TerminalGuard`.
   - Time-travel `--at <seq|timestamp>` flag supported across `catalog list`, `catalog inspect`/`get`, `catalog history`, and `catalog why`.
6. **Remote Interfaces & Agent Tooling**:
   - Daemon JSON-RPC methods `catalogHistory` and `catalogWhy` accept optional `--at <spec>` time-travel targets.
   - Gateway SDK provides `/catalog history <urn|path> [--at <spec>]` and `/catalog why <urn|path> [--at <spec>]` across Telegram, Feishu, WhatsApp, and Web gateways with formatted cards and causal badges.
   - Autonomous `CatalogTool` equips sub-agents and headless workers with read-only `history` and `why` diagnostic actions (`is_read_only = true`).
7. **Web Gateway Interactive Causal Graph & Live Task DAG Visualizer**:
   - `gateways/web` provides a docked "📊 Graph & DAG" panel with split/full-width toggles and real-time SVG rendering.
   - **Client-Side Mermaid 10 Engine**: Automatically maps `catalogWhy` / `catalogHistory` JSON-RPC payloads into typed W3C PROV graphs (`graph TD` with Entity, Activity, Agent nodes, fresh/stale styling, and red invalidation paths) and `AgentTeam` workflows into task DAGs (`graph LR`).
   - **Time-Travel Sequence Scrubber**: Interactive range slider and step buttons (`1..head`) triggering debounced `catalogWhy --at <seq>` queries to visualize lineage evolution over historical events.
   - **Live Multi-Agent Streaming**: Subscribes to `team/*` IPC notification broadcasts (`team/started`, `team/wave_started`, `team/agent_progress`, `team/agent_completed`, `team/completed`) to animate node execution states (`Pending`, `Running`, `Completed`, `Failed`, `Skipped`) dynamically in real time.
   - **Zero-Dependency Pan/Zoom & Node Inspector**: Smooth mouse-drag panning, mouse-wheel zooming, reset on double-click, and click-to-inspect drawers displaying artifact URNs, content hashes, git provenance, and execution metadata. One-click SVG export and Mermaid markdown copying.
8. **Federated Multi-Project Asset & Dependency Tracking (`FederatedCatalog`)**:
   - **Cross-Project URN Scheme**: Canonical addressing via `urn:kervan:<category>:<project>:<id>` (e.g., `urn:kervan:artifact:shared-lib:api-spec.json`).
   - **Federated Coordinator (`FederatedCatalog`)**: Resolves workspace projects registered in `~/.kervan/projects.json` through `ProjectRegistry::find_project`, the same resolver used by `ProjectTool`, IPC, and `TeamTool`, so ambiguous queries error with candidate ids instead of picking the first match. Maintains a cache of per-workspace `CatalogStore` instances and auto-refreshes state from disk.
   - **Zero-Mutation Read-Only Isolation (`CatalogStore::open_read_only`)**: External workspace catalogs are accessed exclusively via `SQLITE_OPEN_READ_ONLY`, preventing unintended schema mutations, WAL write-locks, or file system modifications in foreign repositories. All mutator APIs (`insert`, `remove`, `invalidate`) guard with actionable fail-fast errors, while `compact` and `invalidate_recursive` safely no-op.
   - **Uninitialized Workspace Detection**: Workspaces lacking `.kervan/catalog-events.db` and `catalog.jsonl` are detected early with actionable `CatalogError::NotFound` guidance and reported gracefully as uninitialized in `fleet_status` without low-level SQLite failures.
   - **Cross-Project Causality Stitching (`stitch_cross_project_why`)**: Diagnostic `why` queries detect cross-project dependencies (`dependencies` metadata and `WasDerivedFrom` edges), query the upstream project catalog, and stitch upstream causal steps and root causes into the downstream explanation.
   - **Upstream Freshness & Content Hash Verification**: Downstream deliverable freshness verification (`check_freshness`) validates upstream deliverable status and compares recorded input hashes (`input_hashes`), reporting `Stale(UpstreamModified)` upon upstream modifications.
   - **Pre-Flight Deliverable Gates (`TeamTool`)**: Supports `required_deliverables: ["urn:..."]` on team and sub-agent task definitions, validating prerequisite deliverables for presence and freshness before execution and failing fast with actionable errors.
   - **Federated Query Fan-Out (`query_all` / `find_by_path_across`)**: `CatalogTool(cross_project: true)` enumerates every registered project's store (skipping workspaces without a catalog) without per-store limits, merges the entries in a single newest-first pass (duplicate URNs keep their newest occurrence), applies the requested limit after the merge, and labels each result with its serving project slug. `project: "<slug>"` takes precedence over `cross_project` when both are given. Path-based `get`/`status`/`history`/`why` resolve the owning store and evaluate freshness against the owning project's workspace root.
   - **Target-Rooted Dispatch Catalogs**: A team dispatched via `TeamTool(project: "<slug>")` runs with a writable `CatalogStore` rooted at `<target>/.kervan/` (opened on demand, joined to the fleet bus and federation), so deliverables are cataloged in the project they belong to instead of the dispatching workspace's store. The dispatch store is stamped with the target's registry slug and deliverable URNs are minted from that stamped slug, so cross-project URN lookups resolve back to the target store. Same-workspace dispatches keep the daemon's own store; the `required_deliverables` and `if_stale` gates consult the same target-rooted store the executor writes to.
   - **Fleet Status Matrix & CLI Tooling (`kervan-team catalog fleet`)**: CLI command `kervan-team catalog fleet [--json]` and daemon IPC method `catalogFleetStatus` aggregate total deliverables, fresh counts, and stale counts across all fleet workspaces, plus the sha-deduped `total_logical_artifacts` fleet-fold total. Flags fail closed (a typo'd `--jsn` is rejected instead of silently running text mode), and `catalog status` rejects extra positional arguments.
   - **Fleet Tier Gate (#208 W6)**: Artifact-level fleet exposure consumes the mesh trust-tier model — no parallel ACL. Entries stamped `metadata.min_viewer_tier` (a `TrustTier` name, e.g. `"director"`) stay absent from lower-tier viewers' fleet results: the stamp rides the registration event (`min_viewer_tier` field) and the catalog search item (`UnifiedSearchResultItem.min_viewer_tier`), and `FederatedSearchHandler::answer_request` runs the gate UNCONDITIONALLY on every item — stamped items whose gate outranks the requesting peer's pinned `trust_tier` are dropped, compared through the same `TrustTier::rank` ordering the mailbox delivery gate enforces, the quarantined `Untrusted` tier sees nothing stamp-or-not, and malformed stamps (including present-but-non-string values, which are stringified rather than dropped at extraction) fail closed. Unstamped entries remain visible-with-origin to every paired peer (Phase-1 default). The stamp has a doctrine-aligned producer: accepting a `context_handoff` or `decision_request` mailbox envelope referencing a locally-held artifact (`ref_artifact_urn`) stamps that artifact with the message class's own delivery tier via the catalog-backed `ArtifactVersionResolver` — stamping is hide-only (it can never widen exposure) and skips read-only/foreign stores.
   - **Fleet Visibility Opt-Out (#208 W7)**: `catalog.fleet_visibility = "origin-tagged" (default) | "local-only"` (documented in [CONFIGURATION.md](../configuration/README.md)). A `local-only` workspace never publishes entries onto the `FleetEventBus` (hence never onto the mesh bridge), is skipped by `query_all` fan-out and `aggregate_fleet_status`, and is skipped by omni-search cross-project federation — including the deliverable scan that serves remote peers (`UnifiedSearchTool::local_federated_results` drops the local workspace's hits when its store is local-only). Its entries remain node-local. The project-local override accepts only `"local-only"` — an untrusted repo config can hide a workspace, never widen exposure — and is resolved for EVERY workspace: the daemon's active workspace at startup, and each foreign workspace when its store is opened read-only (`config::workspace_fleet_visibility_override`), so a repo's opt-out follows its entries wherever they would be served from.
9. **Single-Daemon Cross-Workspace Event Bus & IPC Streaming (`FleetEventBus`)**:
   - **Single-Daemon Invariant**: Exactly one `kervan-core` daemon process binds and owns `$XDG_RUNTIME_DIR/kervan.sock`. In-memory pub/sub (`tokio::sync::broadcast`) distributes deliverable mutations across sessions (Home Base orchestrator and project cartridges) with zero socket mesh overhead and zero disk mutations to foreign workspaces.
   - **Event Hub (`FleetEventBus`)**: High-throughput in-memory hub routing `CatalogEventEnvelope`s with monotonic sequence numbers (`AtomicU64`), microsecond timestamps, source project attribution, and payload variants (`EntryRegistered`, `EntryUpdated`, `EntryRemoved`, `EntryInvalidated`).
   - **Cross-Workspace Reactive Invalidation**: `FederatedCatalog::spawn_bus_listener` tailing `FleetEventBus` evicts foreign cached stores upon upstream mutations and marks local dependent deliverables dirty in memory, completing cross-project invalidations in sub-millisecond time.
   - **Multi-Channel IPC Streaming (`catalogSubscribe` / `catalogUnsubscribe`)**: IPC clients and gateway surfaces subscribe to filtered catalog events using `FleetEventFilter` (`project`, `urn_prefix`, `category`). Stream events are pushed as `catalog/fleetEvent` JSON-RPC notifications. Background subscription tasks are tracked in `SharedClientSession` and cleanly aborted upon explicit unsubscription or client disconnect.
10. **Fleet-Wide Hybrid Semantic Deliverable Search (`CatalogSearchEngine`)**:
    - **Lexical BM25 Engine (`bm25.rs`)**: Tokenizes technical code identifiers, URNs, and file paths with camelCase, snake_case, and kebab-case splitting alongside morphological suffix normalization. Computes Okapi BM25 scores ($k_1 = 1.2, b = 0.75$) with non-negative probabilistic IDF for sub-10ms exact term retrieval.
    - **Dense Vector Semantic Engine (`vector.rs`)**: Modular `EmbeddingProvider` trait providing cosine similarity search. Includes a deterministic 128-dimensional offline heuristic embedder (`LocalHeuristicEmbedding`) using locality-sensitive feature hashing over word tokens, morphological stems, and character 3-gram/4-gram windows for concept matching without network dependencies or external API keys.
    - **Reciprocal Rank Fusion (RRF) & Freshness Boost (`hybrid.rs`)**: Merges lexical and semantic candidate ranks using $RRF(d) = \frac{1}{60 + r_{\text{bm25}}(d)} + \frac{1}{60 + r_{\text{vec}}(d)}$ without hyperparameter tuning. Applies a 15% freshness factor boost to `Green` (fresh) deliverables, outputting ranked results with visual badges (`🟢 Fresh` vs `🔴 Stale`) and excerpt snippets.
    - **Bounded Ingestion & Security Boundary (`indexer.rs`)**: Enforces strict in-tree relative-path validation (`fs_atomic::validate_in_tree_rel`) to prevent directory traversal outside the project tree. Bounded by `catalog.search.max_doc_bytes` (default 64KB) per deliverable excerpt.
    - **Incremental Synchronization & Fleet Federation (`fleet_search.rs`)**: Attached to `CatalogStore` and `FederatedCatalog`. Automatically indexes new entries on `CatalogStore::insert`, evicts on `remove`, updates staleness on `invalidate` and `revalidate`, and coordinates cross-workspace evictions on internal fleet event broadcasts.
    - **Tooling & Fallback Integration (`CatalogTool`)**: Accessible via `CatalogTool` action `"search"` with optional `"hybrid": true` flag or master configuration `catalog.search.enabled`. Automatically falls back to standard substring keyword filtering when disabled or unconfigured.

## Multi-Agent DAG Scheduler (`petgraph::StableDiGraph`)

The team orchestration engine (`kervan-core/src/engine/team/scheduler.rs`) executes complex multi-agent workflows using a dependency DAG backed by `petgraph::stable_graph::StableDiGraph`:

1. **Graph Model & Stable Node Indices**:
   - Nodes represent sub-agents (`DagNode`), tracking prompt, priority, concurrency limits, and execution state (`Pending`, `Ready`, `Running`, `Completed`, `Failed`, `Skipped`).
   - Edges are directed `DependencyEdge`s pointing from upstream dependency (`source`) to downstream dependent (`target`).
   - Backed by `StableDiGraph<DagNode, DependencyEdge>`, ensuring node removals (`remove_node`) cleanly drop incident edges without invalidating indices of surviving nodes.
2. **Cycle Rejection**:
   - Validates DAG acyclicity via `petgraph::algo::is_cyclic_directed` and isolates cycle participants using `has_path_connecting`, rejecting cycles with `SchedulerError { code: "cycle_detected", ... }`.
3. **Priority-Aware Kahn Topological Sort**:
   - Implements Kahn's algorithm with priority tie-breaking via `BinaryHeap`: ready nodes are ordered by `priority` descending, then by alphabetical `id` ascending, executing in $\mathcal{O}((V + E) \log V)$ time.
4. **Level-by-Level Execution Waves**:
   - Partitions independent sub-agents into sequential parallel execution waves (`ExecutionWave`) using an incremental in-degree level queue, executing in $\mathcal{O}(V + E)$ time (< 1 ms for 1,000 nodes).
5. **Transitive Subgraph Extraction**:
   - `DagScheduler::subgraph(&target_ids)` traverses incoming dependencies to extract the minimal transitive dependency closure required to execute a subset of nodes.
6. **Graphviz DOT Visualization**:
   - Native `to_dot()` export renders formatted Graphviz digraphs with node execution statuses, color coding, and dependency arrows for `kervan-team dot`.

## Ephemeral Git Worktree Team Workspaces (Physical Cartridge Isolation & Atomic Merges)

To enforce physical **Cartridge Session Isolation** and eliminate concurrency hazards when executing parallel multi-agent waves, `WorktreeManager` (`kervan-core/src/engine/team/worktree.rs`) provides temporary Git worktree sandboxing:

1. **Physical Filesystem Sandboxing**:
   - When a team is configured with `isolate_worktrees: true` (or via `teams.isolate_worktrees: true` in config), concurrent sub-agents in parallel waves do not share the host repository's working tree.
   - For each sub-agent, `WorktreeManager::create_worktree` provisions an isolated Git worktree under `.kervan/worktrees/<team_id>-<agent_id>/` attached to an ephemeral branch `kervan/worktree/<team_id>-<agent_id>` checked out at `HEAD`.
   - The sub-agent's execution context (`cwd`) and filesystem tools (`bash`, `file_edit`, `write_to_file`) are locked strictly to this worktree directory. Compiles (`cargo build`, `npm run build`), unit test runs, and temporary file generations run isolated without colliding with sibling agents.
   - **Worktree-scoped runtime permission grant (#1332)**: with `teams.auto_grant_worktree_root` + `teams.tool_permissions` `inherit`/`bypass`, team dispatch derives the sub-agent's headless bridge per agent (`PermissionBridge::for_worktree_root`) with **fresh** grant cells carrying the canonical worktree root in both read and write buckets — the daemon-wide grant lists and `config.json` are never touched, so the interactive session and sibling agents inherit nothing. A fall-through Ask for the built-in write tools (`FileWrite`/`FileEdit`/`NotebookEditTool`) proceeds inside that scope; `path_deny`, state-root protection, deny rules, explicit `always_ask_rules`, outside-the-worktree paths and non-path mutating tools (`Bash`) stay denied, and headless denials name the scoped root.

2. **Author Identity Resolution (Inherit User Config by Default)**:
   - When creating task commits in worktrees or merge commits in the target branch, `WorktreeManager::resolve_git_author` resolves author identity with the following hierarchy:
     1. Custom author override if configured in `teams.git_author` (`{ name: "...", email: "..." }`) or in `TeamTool`.
     2. **User's real Git identity (Default)**: Automatically queries and inherits from `git config user.name` and `git config user.email` (local repository or global config), guaranteeing that subsequent `git push` commands attribute commits directly to the user's authentic account without polluting history with unwanted bot addresses.
     3. Hermetic fallback (`"Kervan SubAgent" <subagent@kervan.local>`): Employed solely if neither custom config nor git identity is configured (e.g. unconfigured CI environments or isolated test sandboxes).
   - If the task generated no file modifications, the worktree is cleanly pruned without creating empty commits.

3. **Atomic Wave Barrier Merges with Pre-Flight Conflict Protection & Merge Strategies**:
   - When all tasks in a parallel wave or DAG wave barrier complete, `TeamExecutor` attempts sequential integration into the target branch:
     - **Zero-Side-Effect Pre-Flight 3-Way Merge (`git merge-tree`)**: Before touching the primary working tree or index, `WorktreeManager::merge_task_branch` runs `git merge-tree --write-tree --name-only <target> <source>`. This evaluates the 3-way tree merge completely in memory.
     - **Configurable Integration Strategy (`GitMergeStrategy`)**:
       - `Commit` (default): Fast-forwards if possible (`git merge-base --is-ancestor`), otherwise generates a clean 3-way merge commit using the resolved author identity.
       - `Squash`: Runs `git merge --squash <source>` directly into the host working tree/index without creating a commit. All sub-agent file modifications are left staged for the user to review via `git diff` and commit under their own message, strictly preserving user staging ownership.
     - **Conflict Safety & Main Tree Preservation**: If `merge-tree` detects conflicts, the main working tree remains 100% untouched and pristine (zero conflict markers, zero uncommitted state). The worktree is preserved on disk for manual operator inspection, and the task fails with actionable diagnostics listing all conflicting files. Downstream DAG dependents are safely skipped.

4. **Lifecycle Teardown & Startup Orphan GC**:
   - Successfully merged worktrees and ephemeral branches are immediately pruned (`git worktree remove --force` and `git branch -D`).
   - On daemon startup, `WorktreeManager::cleanup_orphans(cwd)` scans `.kervan/worktrees/` and removes any stale worktrees or dangling `kervan/worktree/*` branch references left behind by crashed processes or unclean system reboots.

---

Previous: [Unified Catalog & Provenance Indexer](catalog.md) | [Index](./README.md) | Next: [Dynamic Configuration Hot-Reload](config-hot-reload.md)
