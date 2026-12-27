# Memory Mechanism

[Home](../../README.md) > [internals](./README.md) > **Memory Mechanism**

## Contents

- [Long-Term Memory (`memory.jsonl`)](#long-term-memory-memoryjsonl)
- [Auto-Decision Extraction from Deliverables (`extractor.rs`)](#auto-decision-extraction-from-deliverables-extractorrs)
- [Episodic Staleness & Incident Memory Cases (`incidents.rs`)](#episodic-staleness--incident-memory-cases-incidentsrs)
- [Hermetic Behavioral Eval Suite (`eval_tests.rs`)](#hermetic-behavioral-eval-suite-eval_testsrs)

## 1. 🧠 Memory Mechanism

Kervan has two complementary memory layers: **Long-Term Memory** (cross-session facts/preferences) and **Session Memory** (rolling summary within a conversation).

### Long-Term Memory (`memory.jsonl`)

| Aspect         | Detail                                                                                                                                                                                                                                                                        |
| -------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| **Scope**      | Two levels: global (`~/.kervan/memory.jsonl`) and project (`<project>/.kervan/memory.jsonl`)                                                                                                                                                                                  |
| **Categories** | `fact` (user told me X), `preference` (user prefers Y), `decision` (we decided Z), `experience` (distilled lesson from a recorded trajectory)                                                                                                                                 |
| **Storage**    | Append-only JSONL, one JSON object per line, owner-only permissions (0600)                                                                                                                                                                                                    |
| **Injection**  | Stores loaded at daemon startup; the merged global+project fragment is re-rendered per query (`append_memory_prompt`, #1367) and appended to the system prompt                                                                                                                |
| **Recall**     | `MemorySearch` tool — keyword search over the store, strictly read-only: searching never boosts or otherwise mutates memory (#1194); recall boosts come from unified-search hits and, by default, prompt-shown entries (`memory.prompt_recall_boost`, set `false` to opt out) |
| **Management** | `/memory add`, `/memory list [category]`, `/memory delete`, `/memory clear`, `/memory reload`                                                                                                                                                                                 |

When the daemon starts, `MemoryStore::load()` reads the global
`~/.kervan/memory.jsonl`, and the prompt fragment becomes part of the
`append_system_prompt` injected into every conversation turn. Which
stores feed that fragment depends on how the engine was built
(`engine/query_engine/loop_config.rs`, `append_memory_prompt`):

- **Interactive sessions** bind the store for their own cwd:
  `MemoryStoreRegistry::store_for(&cwd)` in `kervan-core/src/main.rs`
  resolves a project store when the cwd has a `.kervan/` directory and
  folds onto the single global store otherwise (#571).
- **Headless engines** (team sub-agents, cron, background tasks) are
  built from `HeadlessEngineKit`, which carries the same registry
  (`EngineServices::from_kit`), so they resolve the merged fragment for
  their own cwd instead of the global-only default the kit used to
  carry. Spawn-time store overrides (`team_spawn.rs`,
  `team_spawn_and_run.rs`, `team_tool.rs`) still set
  `kit.memory_store` — that store remains authoritative for
  deliverable/incident writes in the team executor — and, when distinct
  from the global store, wins as the project prompt source so writes
  made through it during a run stay visible to later prompts in the
  same run.

**Merged global+project fragment (#1367, decision):** when the cwd
resolves to a project store, the prompt _merges_ global and project
entries instead of replacing global with project (the pre-#1367
behaviour lost the global fragment entirely in project cwds). Layout,
in `engine/memory/merged_prompt.rs`: the global fragment renders
exactly as before — `# Long-term Memory` header with usage meter,
`##` category groups, omitted-count note, endpoint repeat when
enabled — followed by a `## Project memory` section with `###`
category groups and its own omitted-count note (no endpoint repeat;
the repeat closes the global section). Budgets: the global section
keeps the full `memory.prompt_char_budget` (default 6000) and renders
first, so its floor cannot be starved by project entries; the project
allowance is 2000 chars, additionally capped by the configured global
budget (`min(2000, prompt_char_budget)`). Both sections render under
the one operator decay config (only the project budget and endpoint
repeat are adjusted), so a spawn-override store carrying the default
config cannot diverge from the parent fragment. The relevant-prefetch block
(#1363) precedes both sections and, in merged mode, is scored across
both stores under its one shared 1500-char budget, excluding ids
already shown in the owning store's fragment. Prompt-shown
reinforcement boosts each shown entry on the store that holds it.
Registry folding is unchanged: a cwd without `.kervan/` — or one whose
project file _is_ the global file — takes the single-store path and
renders identically to the global-only fragment. Only the session's own cwd project
merges with global; other workspaces' memory is never pulled in.

**Bounded prompt fragment:** the fragment does NOT dump the whole store.
Entries are ranked by decayed importance (`importance × decay_rate^days`) and
rendered within a character budget (`memory.prompt_char_budget`, default
6000). The header carries a usage meter (`[3/21 memories · 480/6000 chars]`),
and when entries don't fit, a trailing note points the model at the
`MemorySearch` tool. Exact-content duplicates are dropped at load time.

**Prompt-shown reinforcement & query prefetch (#1363):** three enabled-by-default
read-path behaviours, each with an opt-out `false` knob — prompt assembly
lives in `engine/memory/prompt_memory.rs` and is reached once per query
from `QueryLoopConfig::from_engine`, so team sub-agent engines built from
the kit inherit the same behaviour with no separate code path.
`memory.prompt_recall_boost` reinforces every entry actually shown in the
prompt (main fragment and prefetch block) through `record_recall` after
the fragment is built; the existing debounce/coalescing (#517/#545) bounds
a burst of turns to one leading write plus one trailing rewrite, and a
degraded store drops the boost without writing. `memory.relevant_prefetch`
scores visible entries against the latest genuine user message
(tool-result turns skipped) with the usual keyword scoring and renders
hits above the 0.5 score threshold as a separate `## Relevant memory`
block directly before the main fragment — ids already shown in the
fragment are excluded (no double-render), no hit above threshold renders
no block at all, and the block has its own smaller character budget
(1500 chars) so it cannot starve curated fragment entries. The two
budgets are independent caps, not a shared pool: with both on, the
combined prompt-memory worst case is the fragment budget (6000 by
default, endpoint repeat included) plus the 1500-char prefetch cap —
plus, in merged mode with a project store (#1367), the project
allowance (`min(2000, prompt_char_budget)`, 2000 by default), for a
9500-char worst case.
`memory.endpoint_repeat` repeats the single highest-scored shown entry
once at the very end of the fragment, so the most important memory is
both grouped by category and last; the repeat counts against the
fragment budget — lower-ranked shown entries are dropped to make room,
and the repeat is skipped when even the top entry alone leaves no
room, so the header meter stays truthful. Selected entries are grouped in
canonical order (`## Facts`, `## Preferences`, `## Decisions`, then
`## Experience` — nested one level deeper as `### …` in the project
section), all competing within the one shared budget with no separate
Experience allowance. Active-only filtering applies to both
blocks: with `memory.temporal_enabled` on (the default), superseded entries never
surface in the fragment or the prefetch. `MemorySearch` stays strictly
read-only throughout — searching never boosts, archives, or otherwise
changes stored memories (#1194).

**Bi-temporal validity (supersede chains):** each entry also carries `topic_key`, `valid_from`, `valid_until`, `supersedes`, and `superseded_by` — all `#[serde(default)]`, so pre-existing `memory.jsonl` rows load unchanged. On load, a missing `topic_key` is derived in memory from structured `source` prefixes (`deliverable:<urn>` with any `:#<n>` sub-index stripped, `incident:<key>` verbatim); `auto`/`user` sources stay topicless, and the file is not rewritten on load. Validity is **orthogonal to `archived`**: an entry can be superseded, archived, both, or neither, and archive/restore never clear or set validity fields — restoring a superseded entry does not resurrect it as active. Read-side enforcement is gated by `memory.temporal_enabled` (default `true`): when enabled, the prompt fragment, `MemorySearch`, and listings hide entries whose validity window has closed (or not yet opened) and show only entries with an open window; set it `false` to persist validity fields without enforcing them, so reads show every unarchived row as before these fields existed. Legacy rows with empty `valid_from` fall back to `created_at` and stay visible; unparseable timestamps fail closed. The pure helpers (`derive_topic_key`, `is_active`, `apply_supersede`) live in `engine/memory/temporal.rs`; mutations that close/link entries belong under the store's existing persist-lock + snapshot-rewrite discipline and refuse on a degraded store.

**Topic-keyed writes (dedup, supersede, audit):** writes are keyed by `(topic_key, category)` within a store. A write with no topic keeps the legacy behavior (append, exact-content dedup only). With a topic, identical active content is a no-op (`created: false`); changed content either supersedes — the previous active entry is closed (`valid_until` set, `superseded_by` linked) and the new entry links back via `supersedes`, published by one whole-file rewrite with snapshot rollback so a failure leaves old-active or new-active, never both — or, under `memory.write_policy=manual`, appends alongside the previous version, which stays active. `assist` (the default) enables supersede for model/operator writes (`MemoryTool`, `memoryAdd` IPC) and degrades to `manual` while `temporal_enabled` is off (logged once per store). Structured sources always use topic semantics subject to the same temporal gate: deliverable decisions key on their full provenance source including the `:#<n>` sub-index (so sibling decisions never supersede each other; the candidate scan also matches legacy rows by exact source), and incidents key on `incident:<dedup_key>`. With `temporal_enabled` off, structured writes keep the legacy in-place update — one visible entry, no history. A topic-carrying write refuses on a degraded store (a dedup/supersede promise must never degrade to a blind append); topicless appends keep the degraded exemption below. The topic key itself is validated before persistence (the same security scan as content, plus a 512-char cap and a control-character ban; a rejected topic is audited with no topic recorded). Load-time exact-content dedup is validity-aware: only a duplicate of a _visible_ (unarchived, open-window) row is dropped, so a revert to earlier content (A→B→A) keeps its successor across reloads instead of losing it to the closed first version. Extractor-side rejections take the same store path, so they land in the audit trail as `rejected` too. Every outcome (`created`, `noop`, `superseded`, `updated` for the legacy in-place path, `rejected`) is appended to `memory_audit.jsonl` beside `memory.jsonl` with entry id, topic, source, category and timestamp — never raw content — under a dedicated mutex; an audit failure is logged and never fails the memory write. The write paths live in `engine/memory/store_write.rs` (model/operator writes) and `engine/memory/store_upsert.rs` (structured upserts), with the policy helpers in `engine/memory/write.rs` and the audit trail in `engine/memory/audit.rs`.

**Degraded loads refuse to rewrite:** a non-`NotFound` read error
(`EACCES`, `EISDIR`, a corrupt mount) does not yield a silently-empty store. The
store comes back _degraded_ — `degraded_reason()` names the failure — and every
operation that would publish the in-memory snapshot over the file refuses instead
of erasing the real `memory.jsonl`. Each path reports the refusal in its own
vocabulary, and the differences matter:

| operation                                        | outcome while degraded                                                                                                       |
| ------------------------------------------------ | ---------------------------------------------------------------------------------------------------------------------------- |
| `delete`, `clear`                                | `Err(MemoryError::Degraded { .. })`; nothing mutated                                                                         |
| `archive_by_id`                                  | `Err(MemoryError::Degraded { .. })`, **not** `Ok(None)` — the IPC layer replies with the refusal, never `Memory not found`   |
| `archive_low_importance`                         | an empty `ArchiveResult::default()`; nothing moved into the archive                                                          |
| `record_recall`                                  | the recall is **dropped**: no boost is applied and nothing is written                                                        |
| `upsert_deliverable_decision`, `upsert_incident` | `Err(MemoryError::Degraded { .. })` at function entry, so the _insert_ branch is refused as well as the update               |
| `restore_from_archive`                           | allowed — appends one restored line, never republishes                                                                       |
| `reload_from_disk` (`memoryReload`)              | attempts a fresh load; on success clears the marker and swaps entries, on failure leaves both untouched and reports degraded |
| `run_maintenance`                                | archives nothing (refused as above), but still runs the archive's own `cleanup()`, so `deleted_count` is _not_ zero          |

Policy: **dedup-promising operations refuse on a degraded store, because the
in-memory index cannot see what is on disk and would duplicate; plain appends are
allowed, because appending one line never republishes existing entries.** So
`add` / `add_with_importance` (i.e. `memory_add`) keep working — the new line
lands in the file the load could not parse — while the upserts, which must find
an existing entry to update, are refused even for what looks like an insert.
The same line now runs through topic-carrying writes: an `add_with_topic`
call with a topic (explicit or derived from a structured source) refuses
while degraded and audits a `rejected` line, because its dedup/supersede
promise cannot be kept against an unreadable disk; the topicless append
keeps the exemption above.
Every guard is re-checked _inside_ the `persist` critical section, so a
`switch_project` that fails to read the new project's file cannot slip a rewrite
between the check and the mutation.

The marker is cleared by a successful `switch_project`, a successful explicit
reload (`memoryReload`), or a restart; a failed reload leaves the marker and the
in-memory entries untouched. `try_archive_memories` rolls its own in-memory push back when
the archive write fails, and `archive_low_importance` restores the exact
pre-archive snapshot (order included) rather than appending the removed entries at
the end.

**Archive writes fail loudly (#1189):** `memory_archive.jsonl` reads preserve
`NotFound` as empty but surface every other read error and every malformed line
instead of dropping it; such a load degrades the archive and all rewrites refuse
rather than publishing a partial snapshot. Archive mutations (`archive_memory`,
`restore_memory`, `delete_archived`, `clear`, `cleanup`) write first and restore
the exact pre-write state on failure, returning the error. `archive_by_id`
archives before removing from the active store and undoes both halves if either
write fails; `upsert_incident` and `restore_from_archive` likewise roll back the
update/insert/restore on a failed write. Rewrites use a unique sibling temp
(pid + timestamp + counter), `create_new`, fsync, atomic rename and temp cleanup
on failure, so concurrent writers cannot collide. When `archive_low_importance`
finds nothing to archive, it also rolls back the in-place decay rather than
leaving it only in memory.

**Two-file moves are journaled (#1245):** `archive_low_importance`,
`archive_by_id` and (on a clean store) `restore_from_archive` move an entry
between `memory.jsonl` and `memory_archive.jsonl` — two files, no cross-file
transaction. Before either half is persisted, the exact pre-operation
entries of both files are written to `memory_two_file.journal.json` beside
the active file (unique temp + rename + sync; deleting it is the commit
point). A failed write rolls both halves back to those pre-images — full
snapshots, so a retention eviction the archive write already persisted is
restored too, which delete-the-new-IDs undo could not do. If the rollback
itself fails (double failure), the journal stays on disk as the durable
recovery marker, the returned error names its path, and the next load of
either store replays it before reading; a journal that cannot be written
aborts the move before anything moves. On a degraded store `restore_from_archive`
keeps the legacy append + compensating undo, because journaling a failed
read's snapshot would republish that emptiness on recovery.

**Idempotent maintenance decay (#1189):** `apply_decay` writes the decayed
importance and advances the same recency anchor (`last_recalled_at`) that
`days_since_anchor` reads, so an immediate second maintenance pass is a no-op
(two consecutive applications equal one, including for never-recalled entries).
Prompt ranking's `decayed_score` shares that anchor and therefore does not decay
an already-decayed stored value again. `days_since_anchor` returns fractional
days (`elapsed_seconds / 86400`), so a sub-daily `cleanup_interval_hours`
(e.g. 7) decays continuously as `decay_rate^(elapsed_hours/24)` in both
maintenance and ranking instead of skipping every pass within 24h (#1246).

#### Periodic Maintenance & Consolidation Cadences (`cleanup.rs`, `consolidation.rs`, #1365)

`MemoryCleanupScheduler::start` (kicked off at `startup/background.rs`) runs two
independent, deterministic cadences over the same registry-wide store set
(`MemoryStoreRegistry::all_stores`, covering global and per-project stores):

1. **Decay/archive cadence** (`memory.cleanup_interval_hours`, default 24):
   applies fractional decay and archives low-importance entries, then cleans
   the archive. Unchanged by consolidation.
2. **Consolidation cadence** (`memory.consolidation_interval_hours`, default
   `24`, mirroring `cleanup_interval_hours`): due-check mirrors `is_cleanup_due`
   against a separate `last_consolidation_run` timestamp and reads live config,
   so a config reload takes effect without a restart. Set it to `0` to disable
   both consolidation stages. When on,
   the pass makes **no model calls** and never changes entry content:
   - **Duplicate-topic compaction:** multiple active entries under one
     `(topic_key, category)` with identical content keep the newest active
     (`valid_from`), close the rest (`valid_until = now`,
     `superseded_by = kept id`) and link the kept row back via `supersedes`.
   - **Multi-active repair:** multiple actives under one topic with different
     content keep the latest `valid_from` and close the rest with chain links
     (cleans up stores written before #1362's topic semantics).
   - **Chain integrity:** `superseded_by` / `supersedes` pointing at a missing
     id are cleared and logged; no content or validity timestamps change.
   - **Near-duplicate detection (report-only):** same-category active entries
     are clustered by `query_terms` Jaccard similarity >=
     `NEAR_DUPLICATE_JACCARD_THRESHOLD` (`0.9`). v1 only counts and logs
     clusters — similarity alone never closes or merges entries; the second
     stage below decides those.

All mutations go through `MemoryStore::apply_consolidation` under the `persist`
lock with degraded-store refusal and exact pre-pass snapshot rollback on write
failure; a degraded store is skipped once per pass with a warning and never
aborts the other stores. The pass is idempotent (a second consecutive pass is a
no-op) and logs one counts-only summary line per store (path, entries closed,
links repaired, clusters found) with no raw memory content.

#### Two-Stage Consolidation: Idle Proposals & Operator Approval (`proposals.rs`, #1369)

Stage two shares the `memory.consolidation_interval_hours` cadence, has its own
opt-out key `memory.proposals` (default `true`; `false` skips only stage 2), and
adds an **idle gate** via `SessionRegistryIdleGate`: generation runs only when at least
one live session exists and every session reports `turn_busy=false` (the same
submitter-lock signal `kervan sessions` exposes). When any session is busy, the
stage skips silently — no model call, no proposal, no notification.

For each non-degraded store, `candidate_clusters` gathers the report-only
near-duplicate clusters (`clusters.rs`, Jaccard >= 0.9) plus any residual
same-topic multi-active groups the deterministic pass declined to auto-repair.
One cheap-model call (`ExperienceModel` seam, tail-capped prompt, bounded to 8
clusters per pass) proposes one `{ proposal_id, kind: merge|close|rewrite,
entry_ids, proposed_content?, rationale, created_at, status: pending }` record
per cluster. Proposal ids are stable hashes of sorted source ids, so an
already-pending cluster is not re-sent to the model. Model errors, timeouts, and
malformed or security-rejected responses are logged and skipped; the queue stays
valid. Records append under the store's `proposals_lock` to
`memory_proposals.jsonl` beside `memory.jsonl`; replaying the file (last line
per `proposal_id` wins) preserves the queue across restarts.

**Applied only on explicit operator approval.** IPC `memoryProposals`,
`memoryProposalsApprove { id }`, and `memoryProposalsReject { id }` (CLI
`/memory proposals [--json]`, `/memory approve <id>`, `/memory reject <id>`)
drive the queue. Approval calls `MemoryStore::apply_proposal` under the `persist`
lock with degraded refusal and exact snapshot rollback: `merge`/`rewrite` writes
the proposed content as a new topic-chain successor (reusing #1362
`validate_memory_content` / `validate_topic_key`) and closes sources via
`valid_until` / `superseded_by`; `close` closes sources without new content.
Every apply/reject appends `memory_audit.jsonl` lines carrying `proposal_id`.
Approve and reject are terminal (double-decision is a no-op error); a proposal
whose sources were archived or superseded elsewhere fails cleanly with no
partial writes and is marked `stale`; a degraded store refuses and the proposal
stays `pending` with an error note. Auto-apply is deliberately out of scope.

**Single writer & non-blocking I/O:** `MemoryTool` and `MemorySearchTool` share the daemon's
in-memory `MemoryStore` instance — saves are validated (`validate_memory_content`,
so credentials/injection text never enter the store), deduplicated (an exact
re-save is idempotent), and visible to the prompt fragment without a restart.
All disk writes and rewrites use asynchronous `tokio::fs` with atomic temporary-file
rename (unique sibling temp name) and owner-only (0600) permissions. In-memory locks
are released before disk I/O, preventing thread pool stalls and lock contention.
Hand-editing `memory.jsonl` while the daemon runs is picked up by an explicit
`/memory reload` (IPC `memoryReload`) — no restart needed. It re-loads each
registered store from its on-disk path under the persist lock with strict JSONL
parsing (any malformed line is an error, never silently skipped), swapping
entries atomically (file wins, no merge) and cancelling pending trailing recall
writes so they cannot republish the pre-reload snapshot.
Stores reload independently: a store whose file fails to parse or read keeps its
in-memory entries and reports the error, never clearing memory; a degraded store
whose file is now valid is repaired and its degraded marker cleared, while a
still-invalid file leaves it degraded. Reloading an unchanged file is a no-op
that does not rewrite the file. Reload covers active `memory.jsonl` stores only;
`memory_archive.jsonl` is not reloaded, so restoring an old `memory.jsonl` can
duplicate entries still present in the archive. `config.reload` stays config-only:
it pushes the new `DecayConfig` into live stores (`apply_memory_config`) without re-reading
`memory.jsonl`, so config changes and memory file reloads are separate operations.

**Live recall:** `MemorySearch` gives the model keyword search over everything
that didn't fit (or wasn't worth always-on injection). Matches are scored by
keyword coverage + importance, and every returned entry is recorded as a
recall (`recall_count`, `last_recalled_at`, importance boost) — the signal
that keeps frequently-used memories off the age-only decay→archive path.

**1-hop link expansion (#1366):** after keyword scoring, the top-`limit` hits
seed one expansion hop over the same visibility/category-filtered entries. A
non-hit entry gets `+LINK_WEIGHT` (`0.1`, `engine/memory/links.rs`) when it
shares a provenance key with a seeding hit or is a direct `supersedes` /
`superseded_by` neighbour of one. Provenance keys come from the structured
`source` — `deliverable:<urn>` (with the trailing `:#<n>` decision index
stripped), `incident:<key>`, and `evolution:<id>` — matching the #1361
`topic_key` derived on load; an explicit `topic_key` can only confirm the same
provenance. Unstructured `auto` / `user` sources and explicit non-provenance or
conflicting topic keys have no link key, so they never gain bonuses. Neighbours
must be temporally active even when `memory.temporal_enabled` is set `false`: a closed
version can appear only as a keyword hit, never via expansion. Hits always
outrank neighbours after the single re-sort, so expansion lets siblings cross
the result cutoff without displacing
a keyword match. `MemorySearch` adds an additive `linked: [entry_id...]` field
listing only the expanded neighbours included in results; existing fields are
unchanged. `UnifiedSearch` inherits the scoring benefit with no new fields.

**Write-path etiquette (MemoryTool):** `content` (one declarative sentence),
`category`, an optional `importance` (0.0–1.0, default 0.5), and an optional
`topic_key` — importance ranks entries in the fragment and slows their decay;
a stable topic (e.g. `user:model-provider`) makes later saves on the same
fact dedup or supersede instead of accumulating.

### Experience Distillation from Trajectories (`engine/evolution/distill.rs`, #1364)

When `memory.experience_distillation` is enabled (default `true`; set `false`
to opt out), terminal recorded trajectories (`Completed` and `Error`) are
distilled into `Experience`
memory entries so later sessions benefit from earlier attempts without
re-deriving them. Experience entries are **distilled by the evolution hook,
never model-tool-required** — `MemoryTool` accepts the category for manual
writes, but the normal source is the daemon's background distiller.

Trajectory recording (`EvolutionEngine::record_trajectory`) never waits on
distillation: `ExperienceDistiller::maybe_spawn` checks the live store config
gate, takes a single-flight slot, and spawns one fire-and-forget task whose
slot is released on every exit path. The task builds a tail-capped (8000-char)
prompt from the already secret-scrubbed trajectory and makes one cheap-model
call (`Title / Description / Content`, bounded by the main API timeout). Any
model, parse, or write error is logged and dropped — the recorded trajectory
is untouched, and the released slot lets the next trajectory process.

A parsed lesson is written through `MemoryStore::add_with_topic` with
`category: MemoryCategory::Experience`, `source: "evolution:<trajectory_id>"`,
`importance: 0.7`, and `topic_key: "exp:<sha256(normalized title)>"`. It
therefore passes `validate_memory_content` like every other write path and
reuses #1362 dedup/supersede semantics: re-distilling the same lesson is a
no-op, and a revised lesson under the same title supersedes the previous
version under the default `memory.write_policy=assist` with
`memory.temporal_enabled` on (appends alongside otherwise).
`memory.experience_distillation` is a
`memory.*` key propagated to live stores on `/config reload`, so set `false` for
zero model calls and zero writes from distillation.

### Auto-Decision Extraction from Deliverables (`extractor.rs`)

To prevent loss of architectural context between sub-agent sessions, Kervan automatically extracts decisions from team deliverables (ADRs, RFCs, technical blueprints) into long-term memory:

1. **Detection Heuristics:**
   - **Path Patterns:** Matches `docs/adr/`, `docs/rfcs/`, `docs/architecture/`, `rfc-*.md`, `adr-*.md`, or `*architecture*.md`.
   - **YAML Frontmatter:** Parses `type: adr | rfc | architecture | decision` or `category: architecture | decision`.
   - **Content Headers:** Detects MADR/Nygard headers (`## Context`, `## Decision`, `## Consequences`) or `## Key Decisions`.
2. **Pipeline Integration:**
   - On artifact persistence in `engine::team::deliverables::maybe_persist_agent_artifact`, deliverables matching architectural patterns are asynchronously parsed by `DecisionExtractor`.
   - Extracted decisions are formatted as token-bounded declarative statements (`[Title] Decision. Context: ... Consequences: ...`) and upserted via `store.upsert_deliverable_decision()` with `category: MemoryCategory::Decision` and provenance `source: "deliverable:<urn>"`.
   - The provenance URN is derived from the deliverable's canonical pointer identity (project + agent + pointer rel path), not the versioned artifact file (which embeds a per-persist timestamp) — revisions of the same fixed-target deliverable therefore share one provenance key, while same-stem deliverables in different directories stay distinct.
   - Both writers mint the key through one shared function (`engine::memory::decision_provenance_urn`): the harvest pipeline passes the pointer rel path directly, and `catalog extract-decisions` rebuilds it from the catalog entry's `pointer_path` metadata + provenance (`decision_provenance_urn_from_entry`) so manual re-extraction updates the pipeline's record instead of duplicating it. Entries without pointer provenance (mesh CAS publications, layer scans, legacy imports) fall back to the raw catalog URN; ad-hoc file paths key on the path as given inside the `local:` namespace.
   - The pipeline is gated by `memory.decision_extraction` in the config: `enabled: false` skips extraction entirely, and `min_importance` (default 0.85, clamped to 0.0–1.0) sets the importance assigned to persisted decisions.
3. **Idempotency & Revision Updates:**
   - Exact-content matches are idempotent no-ops (`created: false`); re-processing an unchanged deliverable is all no-ops.
   - If a deliverable is revised with an updated decision under the same title or source URN, the decision is keyed by its full provenance source (including the `:#<n>` sub-index, so sibling decisions stay distinct): with `memory.temporal_enabled` on, the new text is appended as a successor and the previous version is closed (`superseded_by`/`supersedes` linked) — exactly one active version per decision, with history kept on disk. With temporal filtering off, the existing entry keeps the legacy in-place update (content, timestamp, `recall_count` bump) and no duplicates appear.
4. **Retrieval & Toolbelt:**
   - **Sub-Agents:** Query decisions specifically using `MemorySearchTool` with optional `"category": "decision"`, receiving full source provenance in returned results.
   - **Operators:** Inspect project decisions via CLI:

     ```bash
     kervan-team decisions list [--project <slug>] [--category <cat>] [--json]
     kervan-team catalog extract-decisions <urn_or_path> [--project <slug>] [--dry-run]
     ```

     Subcommand flags fail closed: unknown flags and stray positional arguments are rejected with the accepted-flag list (a typo'd `--dryrun` used to be silently ignored and run the real persist). Value-taking flags are equally fail closed: a flag passed where a value belongs (`--project --dry-run`) is rejected instead of being eaten as the value — which used to resolve the DEFAULT memory store and still run the real persist — and `tail --from` requires a valid sequence number instead of silently tailing from the beginning (numeric flags such as `--limit` and `--keep` equally reject non-numeric values instead of silently defaulting). The success line reports truthful store outcomes (`created` / `updated` / `skipped`), with `rejected` (memory content validation) and `failed` (store write errors) called out separately instead of counting raw extractions as persisted; the success glyph (✓) appears only when something actually persisted — a zero-persist run that still parsed decisions shows ⚠️, and a run where the CLI preview found decisions but the pipeline summary reports zero extracted (the `memory.decision_extraction.enabled = false` config gate) says so explicitly.

### Episodic Staleness & Incident Memory Cases (`incidents.rs`)

When upstream deliverables change, the reactive freshness projection and catalog event bus propagate staleness (`Status: Red`). To preserve historical incident context and prevent repetitive breakage patterns across agent sessions, Kervan synthesizes structured episodic incident memories:

1. **Incident Case Synthesis (`IncidentSynthesizer`):**
   - **Upstream Invalidation:** Triggered when `CatalogStore::invalidate_recursive` or `FederatedCatalog` invalidates downstream dependents. Formatted as `[STALENESS-CASE] Upstream '{trigger_urn}' invalidated downstream '{affected_urn}'.`
   - **Task Build/Test Failures:** Triggered when an agent in `TeamExecutor` fails while dependent deliverables are marked stale/dirty. Formatted as `[INCIDENT] Task '{agent_id}: {task_name}' failed against stale dependencies.`
   - Incorporates causal propagation lineage from `CausalityGraph::describe_breakage_path(&why)`.
2. **Deduplication & Flap Dampening (`IncidentFlapFilter`):**
   - In-memory flap filter prevents spamming `memory.jsonl` during rapid consecutive invalidations (e.g. 10 invalidations within 60s/300s window record exactly 1 incident).
   - Keys are composite hashes of `(trigger_urn, affected_urn, symptom_hash)`.
3. **Storage & Recall:**
   - Persists in the affected workspace's `MemoryStore` under `category: MemoryCategory::Fact` with `importance: 0.85` and `source: "incident:<dedup_key>"`.
   - Idempotent upsert via `store.upsert_incident()` keys on that source as the topic: unchanged content is a no-op, changed content supersedes the previous version with `temporal_enabled` on (legacy in-place update, recall bump included, while it is off).
   - Readily retrievable by agents via `MemorySearchTool` queries (e.g. "why did web-client fail?", "have we encountered this breakage before?").

### Session Memory (`session_memory.rs`)

A per-session rolling summary that persists across the lifetime of a session — like meeting notes that get refined over time.

| Aspect               | Detail                                                                                                                                                                                      |
| -------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| **Storage**          | `~/.kervan/sessions/{session_id}.memory.md`                                                                                                                                                 |
| **First update**     | Triggers at **6 messages** (if summary is empty)                                                                                                                                            |
| **Refresh interval** | Every **10 messages** after the last update                                                                                                                                                 |
| **Stall protection** | The interval baseline re-anchors when history shrinks (compaction used to freeze updates for the rest of the session)                                                                       |
| **Trigger sites**    | After tool-call turns AND on text-only final turns                                                                                                                                          |
| **Concurrency**      | Single in-flight summariser (atomic gate): iterations inside the update window skip spawning, so duplicate billed calls can't pile up and out-of-order completion can't rewind the baseline |
| **Thread safety**    | `std::sync::Mutex` — safe to share via `Arc<SessionMemory>`                                                                                                                                 |
| **Persistence**      | Written to disk on every `update()` call                                                                                                                                                    |

**How it's used:**

1. **Free compaction** — `session_memory_compact()` uses the existing summary to replace old messages without any API call (keeps up to last 10 messages via the shared token-aware split, requires an actual estimated-token drop, and shares the tool_use/tool_result pairing guard with the API-driven path: the retained window never starts between an assistant tool_use message and its tool_result turn, #638)
2. **Dynamic reminder** — injected into `<system-reminder>` alongside git status, once per **user turn**; tool-result continuation turns inside a task don't re-receive it (re-appending it after every tool call made the model re-acknowledge the same summary each turn)
3. **Session resume** — **surface-scoped**: a session only ever resumes its own transcript (`{cwd_hash}-{surface}` exact match first, then the same surface's newest), never another surface's; snapshot restores seed the summary only when the session's own `.memory.md` is empty, so stale snapshot copies can't overwrite fresher files

**Freshness marker:** when the summary is more than **10 messages** behind the
live history, the dynamic reminder adds a `# Summary Freshness` note ("last
updated N messages ago; later work may be missing") so the model weighs it as
a snapshot instead of current fact. Right after a restore the age is unknown,
so no note is shown rather than a misleading one.

**Summary freshness:** the summarizer input keeps the **most recent ~40K chars**
of the conversation (so the summary tracks current work rather than freezing
on the session's opening minutes), and each tool-result block inside it is
elided to a verbatim 400-char head (`[...N chars elided]`) — raw tool JSON
used to crowd the actual conversation out of the 40K window. The summary
itself follows a fixed section layout (**Task Overview / Current State / Key
Discoveries / Next Steps / Context to Preserve**) with a copy-literals-
verbatim rule, so exact identifiers, paths and error messages survive
compaction.

### Hermetic Behavioral Eval Suite (`eval_tests.rs`)

`engine/memory/eval_tests.rs` (#1370) pins end-to-end long-term memory behavior over
tempdir stores (no daemon, network, or real `~/.kervan`): top-5 retrieval
precision, merged global+project vs global-only fragments, temporal supersede
visibility, `write_policy` assist/manual with deliverable idempotency, and
abstention plus fragment budget/truncation. Run it with
`cargo test -p kervan-core --lib engine::memory::eval_tests -- --nocapture`;
each scenario prints greppable `eval <key>=<value>` scorecard lines. Any issue
flipping `memory.temporal_enabled` or `memory.write_policy` must cite its
before/after numbers, as recorded in
[Hermetic memory behavioral eval suite](../INTERNALS.md#hermetic-memory-behavioral-eval-suite).

---

Previous: [Kervan Internals: How the Engine Works](workspace.md) | [Index](./README.md) | Next: [Context Mechanism](context.md)
