# Kervan Internals: How the Engine Works

> Extracted from the root README — see [README.md](../README.md) for the project overview.

This section describes the five core mechanisms that make Kervan tick: **Memory**, **Context**, **Evolution**, **System Prompt**, and **Model Fallback**. All are implemented in the Rust core engine (`kervan-core/src/engine/`).

## Rust workspace and the web gateway (#1229)

The root `Cargo.toml` declares the `kervan-core` and `kervan-web` members. It
owns the single `Cargo.lock`, the release profile (`panic = "abort"`,
`overflow-checks = true`), and the shared Clippy policy; `.cargo/config.toml`
keeps build output in `kervan-core/target/` so release artifacts and installers
keep their paths. `kervan-web` reuses the `kervan-core` library for shared
logging and state-root resolution: `brand_home` is the single authority for
"where kervan keeps its state", and the live data channel refuses every request
when no root resolves instead of falling back to the gateway cwd (#669).

The Axum gateway is split by responsibility: `cli.rs` parses `--host` /
`--port` (default `127.0.0.1:8080`), `banner.rs` renders the startup banner
with the token always `[REDACTED]` and a plaintext warning on non-loopback
binds, `identity.rs` logs the build/start identity and watches for source
modules newer than the running process, and `shutdown.rs` turns SIGINT/SIGTERM
into a bounded graceful drain. `server.rs` wires `/healthz`, `/api/auth`, the
`/ws` upgrade route (`ws_gateway.rs`) and a static fallback serving the
built `ui/dist` SolidJS bundle (`static_serve::resolve_ui_dir`:
`KERVAN_UI_DIST` override, repo `ui/dist`, state-root `web/ui`, then cwd
fallbacks; fails closed when none validates). `http_handlers.rs` owns the Host gate,
token/session auth, throttled refusals and security headers; `ws_gateway.rs`
runs `admit_upgrade` before the handshake, dispatches `rpc`/`mailbox` through
the fail-closed allowlists, and closes sockets with 1012 on shutdown so the
browser treats a restart as transient (#1235). Lifecycle and black-box tests
use ephemeral loopback ports and temp state roots and never touch `~/.kervan`.

The SmartUI channels are ported as standalone modules (#1232): `data_path.rs`
holds the deny-by-default `DATA_ALLOWED_FILES` allowlist, root containment and
symlink refusal; `data_channel.rs` parses snapshots (2 MiB cap, `tail` clamped
1..=1000) and replies over a `MessageSink`; `data_watch.rs` multiplexes
`notify` + `notify-debouncer-full` directory events onto per-connection bindings
capped at 64, with a one-shot rotation retry and drop-based teardown; and
`form_channel.rs` validates correlated form submissions, forwards the
`[smartui:form]` prompt through an injected submit callback and emits two acks.
Their wire behaviour is exercised in-process by `tests/ws_protocol.rs` and the
per-module tests; `tests/blackbox_conformance.rs` launches the compiled binary
and checks auth, cookies, CSP, static assets, WS upgrades, RPC allowlist and
the 1012 restart close over a real socket. Tests inject tempdir roots, sinks
and submit callbacks, so they never touch the operator's `~/.kervan`.

Since #1235 the Node/TS `gateways/web/src/server.ts` runtime is retired; the
SolidJS cutover (#1239) then retired the legacy `gateways/web/public/` tree. The
installed name stays `kervan-web` (no `-rs` alias): the installers replace or
remove the stale TS launcher at that path, and the tag release jobs ship the
Rust binary as the third release asset alongside `kervan-core` and
`kervan-team` (#1255; see [`RELEASE.md`](RELEASE.md)). Deploy the
Rust binary through `scripts/install-binary.sh` (mode 0755, never group-writable)
and follow the SIGTERM verification steps in `deploy/systemd/README.md` (#808).

The shared frontend package lives in `ui/` (`kervan-ui`, SolidJS + Vite + strict
TypeScript + Vitest, #1236). Wire types are generated from the `kervan-web`
structs by `ts-rs`: `cargo run -p kervan-web --example export_ui_types` rewrites
`ui/src/protocol/generated.ts`, and `kervan-web/tests/ui_wire_types.rs` fails on
drift inside `cargo test --workspace` (CI and `npm run verify-all`).
`ui/src/transport/` defines the platform seam (`Transport` + `WebSocketTransport`)
with jittered reconnect and close-code parking, including `/quit`'s
`CLOSE_QUIT` (1000 + `Quit requested`) rule; `ui/src/vendor/` loads the same-origin
vendored bundles (marked/highlight.js/DOMPurify eagerly, mermaid/html2pdf lazily)
under `script-src 'self'` while its test keeps the SHA-256 manifest pin; and
`ui/src/styles/` carries the 13 migrated theme token blocks plus the theme
switcher. `npm run build:ui` emits static assets checked for inline scripts by
`ui/scripts/check-csp.mjs`; `verify-all` and CI's `ts-check` job run it, and the
transport tests cover both fake sockets and a real loopback WebSocket server
while `closeCodes.test.ts` checks the UI table against `public/closeCodes.js`
and the gateway's Rust constants.

---

### 1. 🧠 Memory Mechanism

Kervan has two complementary memory layers: **Long-Term Memory** (cross-session facts/preferences) and **Session Memory** (rolling summary within a conversation).

#### Long-Term Memory (`memory.jsonl`)

| Aspect         | Detail                                                                                       |
| -------------- | -------------------------------------------------------------------------------------------- |
| **Scope**      | Two levels: global (`~/.kervan/memory.jsonl`) and project (`<project>/.kervan/memory.jsonl`) |
| **Categories** | `fact` (user told me X), `preference` (user prefers Y), `decision` (we decided Z)            |
| **Storage**    | Append-only JSONL, one JSON object per line, owner-only permissions (0600)                   |
| **Injection**  | Loaded at daemon startup → `build_prompt_fragment()` → appended to system prompt             |
| **Recall**     | `MemorySearch` tool — keyword search over the store; hits get a decay recall boost           |
| **Management** | `/memory add`, `/memory list`, `/memory delete`, `/memory clear`                             |

When the daemon starts, `MemoryStore::load()` reads the global
`~/.kervan/memory.jsonl`, and `build_prompt_fragment()` generates a formatted
block that becomes part of the `append_system_prompt` injected into every
conversation turn. Project-level `<project>/.kervan/memory.jsonl` is supported
by the store API but is not currently loaded into the prompt.

**Bounded prompt fragment:** the fragment does NOT dump the whole store.
Entries are ranked by decayed importance (`importance × decay_rate^days`) and
rendered within a character budget (`memory.prompt_char_budget`, default
6000). The header carries a usage meter (`[3/21 memories · 480/6000 chars]`),
and when entries don't fit, a trailing note points the model at the
`MemorySearch` tool. Exact-content duplicates are dropped at load time.

**Bi-temporal validity (supersede chains):** each entry also carries `topic_key`, `valid_from`, `valid_until`, `supersedes`, and `superseded_by` — all `#[serde(default)]`, so pre-existing `memory.jsonl` rows load unchanged. This change delivers the schema and read side only: write-side supersede decisions (closing a previous version at `valid_until` and linking the pair via `supersedes`/`superseded_by` instead of overwriting it) are not wired yet and land in the companion write-path issue. On load, a missing `topic_key` is derived in memory from structured `source` prefixes (`deliverable:<urn>` with any `:#<n>` sub-index stripped, `incident:<key>` verbatim); `auto`/`user` sources stay topicless, and the file is not rewritten on load. Validity is **orthogonal to `archived`**: an entry can be superseded, archived, both, or neither, and archive/restore never clear or set validity fields — restoring a superseded entry does not resurrect it as active. Read-side enforcement is gated by `memory.temporal_enabled` (default `false`): while disabled, the prompt fragment, `MemorySearch`, and listings behave byte-identically to before these fields existed; when enabled, they hide entries whose validity window has closed (or not yet opened) and show only entries with an open window. The pure helpers (`derive_topic_key`, `is_active`, `apply_supersede`) live in `engine/memory/temporal.rs`; mutations that close/link entries belong under the store's existing persist-lock + snapshot-rewrite discipline and refuse on a degraded store.

**Degraded loads refuse to rewrite:** a non-`NotFound` read error
(`EACCES`, `EISDIR`, a corrupt mount) does not yield a silently-empty store. The
store comes back _degraded_ — `degraded_reason()` names the failure — and every
operation that would publish the in-memory snapshot over the file refuses instead
of erasing the real `memory.jsonl`. Each path reports the refusal in its own
vocabulary, and the differences matter:

| operation                                        | outcome while degraded                                                                                                     |
| ------------------------------------------------ | -------------------------------------------------------------------------------------------------------------------------- |
| `delete`, `clear`                                | `Err(MemoryError::Degraded { .. })`; nothing mutated                                                                       |
| `archive_by_id`                                  | `Err(MemoryError::Degraded { .. })`, **not** `Ok(None)` — the IPC layer replies with the refusal, never `Memory not found` |
| `archive_low_importance`                         | an empty `ArchiveResult::default()`; nothing moved into the archive                                                        |
| `record_recall`                                  | the recall is **dropped**: no boost is applied and nothing is written                                                      |
| `upsert_deliverable_decision`, `upsert_incident` | `Err(MemoryError::Degraded { .. })` at function entry, so the _insert_ branch is refused as well as the update             |
| `restore_from_archive`                           | allowed — appends one restored line, never republishes                                                                     |
| `run_maintenance`                                | archives nothing (refused as above), but still runs the archive's own `cleanup()`, so `deleted_count` is _not_ zero        |

Policy: **dedup-promising operations refuse on a degraded store, because the
in-memory index cannot see what is on disk and would duplicate; plain appends are
allowed, because appending one line never republishes existing entries.** So
`add` / `add_with_importance` (i.e. `memory_add`) keep working — the new line
lands in the file the load could not parse — while the upserts, which must find
an existing entry to update, are refused even for what looks like an insert.
Every guard is re-checked _inside_ the `persist` critical section, so a
`switch_project` that fails to read the new project's file cannot slip a rewrite
between the check and the mutation.

The marker is cleared only by a successful `switch_project` or by a restart:
there is no runtime reload, so a repaired file is not picked up until one of
those two happens. `try_archive_memories` rolls its own in-memory push back when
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

**Single writer & non-blocking I/O:** `MemoryTool` and `MemorySearchTool` share the daemon's
in-memory `MemoryStore` instance — saves are validated (`validate_memory_content`,
so credentials/injection text never enter the store), deduplicated (an exact
re-save is idempotent), and visible to the prompt fragment without a restart.
All disk writes and rewrites use asynchronous `tokio::fs` with atomic temporary-file
rename (unique sibling temp name) and owner-only (0600) permissions. In-memory locks
are released before disk I/O, preventing thread pool stalls and lock contention.
Hand-editing `memory.jsonl` while the daemon runs requires a restart to be seen.

**Live recall:** `MemorySearch` gives the model keyword search over everything
that didn't fit (or wasn't worth always-on injection). Matches are scored by
keyword coverage + importance, and every returned entry is recorded as a
recall (`recall_count`, `last_recalled_at`, importance boost) — the signal
that keeps frequently-used memories off the age-only decay→archive path.

**Write-path etiquette (MemoryTool):** `content` (one declarative sentence),
`category`, and an optional `importance` (0.0–1.0, default 0.5) — importance
ranks entries in the fragment and slows their decay.

#### Auto-Decision Extraction from Deliverables (`extractor.rs`)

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
   - Exact-content matches are idempotent no-ops (`created: false`).
   - If a deliverable is revised with an updated decision under the same title or source URN, the existing entry is updated in-place (updating content, timestamp, and bumping `recall_count`) without generating duplicate entries.
4. **Retrieval & Toolbelt:**
   - **Sub-Agents:** Query decisions specifically using `MemorySearchTool` with optional `"category": "decision"`, receiving full source provenance in returned results.
   - **Operators:** Inspect project decisions via CLI:

     ```bash
     kervan-team decisions list [--project <slug>] [--category <cat>] [--json]
     kervan-team catalog extract-decisions <urn_or_path> [--project <slug>] [--dry-run]
     ```

     Subcommand flags fail closed: unknown flags and stray positional arguments are rejected with the accepted-flag list (a typo'd `--dryrun` used to be silently ignored and run the real persist). Value-taking flags are equally fail closed: a flag passed where a value belongs (`--project --dry-run`) is rejected instead of being eaten as the value — which used to resolve the DEFAULT memory store and still run the real persist — and `tail --from` requires a valid sequence number instead of silently tailing from the beginning (numeric flags such as `--limit` and `--keep` equally reject non-numeric values instead of silently defaulting). The success line reports truthful store outcomes (`created` / `updated` / `skipped`), with `rejected` (memory content validation) and `failed` (store write errors) called out separately instead of counting raw extractions as persisted; the success glyph (✓) appears only when something actually persisted — a zero-persist run that still parsed decisions shows ⚠️, and a run where the CLI preview found decisions but the pipeline summary reports zero extracted (the `memory.decision_extraction.enabled = false` config gate) says so explicitly.

#### Episodic Staleness & Incident Memory Cases (`incidents.rs`)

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
   - Idempotent upsert via `store.upsert_incident()` updates content and bumps recall if already known.
   - Readily retrievable by agents via `MemorySearchTool` queries (e.g. "why did web-client fail?", "have we encountered this breakage before?").

#### Session Memory (`session_memory.rs`)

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

---

### 2. 📐 Context Mechanism

Kervan targets a 200K-token context window with a multi-layer compaction strategy and calibrated token counting.

#### Token Counting (`token_counter.rs`)

| Aspect                     | Detail                                                                                 |
| -------------------------- | -------------------------------------------------------------------------------------- |
| **Context window**         | 200,000 tokens (default)                                                               |
| **Auto-compact threshold** | 70% = **140,000 tokens**                                                               |
| **Tokenizer**              | `cl100k_base` (GPT-4 tokenizer, ~5-10% over-count for Claude)                          |
| **Counting strategy**      | Calibrated from API response `usage.input_tokens` → anchored baseline + tiktoken delta |
| **Baseline persistence**   | `~/.kervan/sessions/{id}.baseline.json` — restores calibration after restart           |

**Budget levels (for 200K window):**

| Level        | Threshold    | Action                            |
| ------------ | ------------ | --------------------------------- |
| **Normal**   | < 140K       | Continue normally                 |
| **Compact**  | ≥ 140K (70%) | Pre-emptive compaction triggered  |
| **Warning**  | ≥ 147K       | Log warning                       |
| **Blocking** | ≥ 164K       | MUST compact before next API call |

#### 5-Level Compaction Hierarchy

Compaction is tried from cheapest to most expensive. Every level uses the
same split-boundary policy (`token_aware_compact_split` →
`adjust_compact_split`): keep up to the recent-message window, and while the
history is over budget cap the retained window at half of the estimated
tokens so a few giant messages can still be summarized. The API-driven
compaction paths (`compact_messages` and `QueryEngine::compact`) only commit
when the estimated token count strictly drops; otherwise history is left
untouched and they return `compact_no_progress`. `session_memory_compact`
applies the same token-drop gate but reports a boolean no-op, and the inline
context-overflow path (`context_overflow_compact`) leaves history untouched
and logs that it made no progress while the loop retries. All four summary
paths share one collector (`compact::collect_summary_text`): abort,
stream error, an `Error` event, EOF before `MessageStop`, an
empty/whitespace summary, and the wall-clock timeout (`api_timeout_secs`,
default 300s) all fail without yielding partial text, so history and
transcript stay untouched — there is no truncation-placeholder fallback. On
abort the overflow path additionally restores the popped trailing messages
and returns `OverflowCompactOutcome::Aborted`, which the query loop turns
into an aborted trajectory instead of a retry; other summary failures there
keep the drop-with-marker fallback (#560).

```
┌─────────────────────────────────────────────────────────────────┐
│ Level 1: micro_compact  (FREE, every turn)                      │
│   • Clears tool_result content, assistant Text, and oversized   │
│     assistant tool_use input > 8192 chars                       │
│     (config: micro_compact_min_chars / _min_age_secs)           │
│   • min_age_secs defaults to 0; the last-4-message window is    │
│     the turn guard (knob still works when set)                  │
│   • Skips last 4 messages (current turn); Skill payloads are    │
│     exempt (#324)                                               │
│   • Logs cleared payload count + chars freed when it runs       │
├─────────────────────────────────────────────────────────────────┤
│ Level 2: session_memory_compact  (FREE, no API call)            │
│   • Uses existing SessionMemory rolling summary                 │
│   • Shared token-aware split (keeps up to last 10 messages),    │
│     prepends CompactBoundary, requires token drop               │
│   • Triggered when budget = Compact/Blocking                    │
├─────────────────────────────────────────────────────────────────┤
│ Level 3: compact_messages  (1 API call, cache-safe)             │
│   • Keeps the last 8-30 messages (adaptive, starts at 10; the   │
│     tracker adjusts from post-compact token ratios), capped by  │
│     the token-aware split, summarizes older ones via API        │
│   • Cache-safe forking: reuses system prompt + old messages     │
│     as API messages → cache prefix reuse on provider side       │
│   • Summary input truncated to 60,000 chars (~15K tokens)       │
│   • Success requires estimated-token drop; otherwise returns    │
│     compact_no_progress and leaves history untouched            │
│   • Abort/stream-error/EOF/empty/timeout summary fails without  │
│     committing (no placeholder); history + transcript untouched │
│   • Circuit breaker: skipped after 3 consecutive failures       │
├─────────────────────────────────────────────────────────────────┤
│ Boundary rendering + timeout guards (all compact levels)        │
│   • The CompactBoundary summary is rendered into every          │
│     subsequent API request as a user turn — dropping it in      │
│     the wire-shaping pass used to discard the summary while     │
│     the summarisation call was still billed                     │
│   • Compact + session-summary API calls are bounded by the      │
│     main call timeout (api_timeout_secs, default 5 min): a      │
│     stalled provider used to hang the turn with Ctrl+C ignored  │
│   • All summary collectors share abort/error/EOF-before-stop/   │
│     empty semantics: none of them yields partial text (#1184)   │
├─────────────────────────────────────────────────────────────────┤
│ Level 4: reactive_compact  (FREE, last resort)                  │
│   • Drops oldest turns by cumulative token size until the       │
│     target reduction is met (default 20% of tokens; explicit    │
│     target honored); a giant oldest turn can be dropped alone   │
│   • Guard: max half the turns, keep newest 2, won't drop if     │
│     ≤ 4 messages or ≤ 2 turns                                   │
├─────────────────────────────────────────────────────────────────┤
│ Level 5: inline compact  (on context_overflow error)            │
│   • Triggered when API returns "model_context_window_exceeded"  │
│   • Uses the shared token-aware split + pairing guard, summarizes│
│     old via inline API call, retries with compacted context      │
│   • Abort restores the popped messages and stops the loop       │
│     (Aborted outcome) instead of retrying with partial text     │
└─────────────────────────────────────────────────────────────────┘
```

When the token budget reaches `Blocking`, the loop tries session-memory
compact, API compact, then the reactive fallback; if none lowers the token
estimate it terminates with an operator-visible `compact_no_progress` error
and terminal Error result instead of sending an over-budget request.
Pre-query TailTrim uses the same `adjust_compact_split` boundary so the
retained window never starts with an orphan `tool_result`.

#### System Prompt Architecture

The system prompt is split into **static** (cached) and **dynamic** (per-turn) parts to maximize API prompt caching:

**Static part** (`build_system_prompt()`) — tagged with `cache_control: ephemeral`:

1. Core system prompt (or custom override)
2. Working directory + "show full content" instruction
3. Instructions from `~/.kervan/AGENTS.md` (when the state root resolves and the file exists — the user-level global layer, #1092) → `AGENTS.md` → `.kervan/KERVAN.md` → `KERVAN.md`, in that order, under a combined `project_instructions_max_total_bytes` budget. Each file is cut at `min(project_instructions_max_file_bytes, remaining total)`; a cut file gets a visible truncation notice, and a file with no room for even its header is replaced by an omission marker so the model knows it exists. Later files are the first to be trimmed, so the project files win conflicts with the global layer. The global file lives in the state root, which sits inside the seeded write boundary — the same trust class as `config.json` itself: an agent that can write the state root can already rewrite permissions, so the global layer adds no new privilege class, but a prompt-injected write there persists across every future project. Agent writes to the state-root `AGENTS.md` and `config.json` are therefore denied unconditionally (#1097): the manager evaluates an anchored predicate (`permissions/path_deny.rs`, root armed at daemon startup, inherited by headless children) at step 0 beside the built-in path deny — no rule, grant, overlay, or bypass widens it, while every other state-root file and every project `AGENTS.md`/`config.json` stays writable. The deny also re-checks the canonical (symlink-resolved) target — existing ancestors resolved, non-existent tails rejoined — so a symlink in a granted prefix cannot reach `.env`/`.git`/`.ssh`, `.envrc` or backup variants (`prod.env.bak`), trailing-dot/space spellings, or the state-root files; the `path_utils` canonical-grant rewrite re-checks the same deny before admitting a symlinked spelling, and a sandboxed shell no longer receives the whole state root read-write (working directory RW, state `skills` RO only). See `docs/PERMISSIONS.md` §6.1 for the decision and its workflow cost. **Reload timing (#1143):** instructions are change-detected per turn — at each `QueryLoopConfig::from_engine` build the four candidates are statted (`(len, mtime)` signature, errors read as unchanged) and re-read only when the signature moved, so a mid-session edit lands on the next turn instead of never. This path covers instructions only; rules and git keep their construction-time / `refresh_context_cache` semantics. A reload changes the static prefix, so the provider prompt cache re-reads once — that churn is the feature: after an edit, the new rules are in effect from the very next turn.
4. Project rules from `.kervan/rules/*.md` (path-filtered against recent files)
5. Append system prompt = **skills** + **long-term memory** + **evolution prompt**

**Dynamic part** (`build_dynamic_reminder()`) — injected into the **last user message** as `<system-reminder>`:

1. Git status (branch, staged/modified/untracked files)
2. Session memory (rolling summary)

This split ensures the cached system prompt prefix stays stable across turns — only the dynamic reminder changes.

#### Session Resume Flow — Summary-First Three-Tier Strategy

```
1. find_latest_session_for_cwd(cwd, session_id)
     → FNV-1a hash of cwd → scan ~/.kervan/sessions/ for matching .jsonl,
       restricted to the caller's own surface (exact id first, then the
       same `{cwd_hash}-{surface}` suffix) — cross-surface resumes never happen
2. TranscriptWriter::load_async(session_id) → read all entries asynchronously
   (opening a writer first repairs a torn tail: a newline-less partial line
   left by a short write is truncated back to the last newline so appended
   records never glue onto it)
3. SessionMemory::load(session_id) → check .memory.md for existing summary
4. Three-tier loading (10 min → < 5 sec):
   Tier 1 (best):   summary exists → load summary + last 200 entries only
   Tier 2 (small):  entries ≤ 400, no summary → safe to rebuild all
   Tier 3 (fallback): large session, no summary → last 200 entries + warning
5. engine.set_messages(messages)
6. engine.load_token_baseline(session_id)   // restore calibrated count
7. engine.seed_session_memory(&old_summary) // carry forward to new session
```

**Turn-aligned tails:** the 200-entry cuts in Tier 1 and Tier 3 snap back to
the nearest complete user turn (`align_cut_to_user_turn`), so a restored tail
never opens with an assistant tool call whose result was cut off — that would
be an orphan the API rejects.

**Main session:** the daemon's own engine uses a deterministic `{cwd_hash}-main`
session id — it never adopts a client surface's transcript (an older
implementation reused the newest transcript for the cwd, letting a busy
gateway surface hijack the main session's snapshot and memory). Legacy
8-char-hash `-main` sessions are migrated forward on boot.

**Home HQ session & Multi-Project Routing:** when the daemon boots or a client connects without an explicit project working directory, it adopts `home` (`session: home`). Rather than executing inside raw `$HOME`, Home Base is isolated to a dedicated scratchpad workspace (`~/.kervan/workspace/`, initialized with a `*\n!.gitignore` ignore file). In Home Base, the engine operates as a unique, non-evictable **Root Anchor Context (Motherboard)** with a **Dual-Persona** operational doctrine:

- **Root Anchor Context vs. Cartridge Sessions:** Project sessions (`{cwd_hash}-main`) and sub-agent workers (`team-{team_id}-{agent_id}`) are modular, evictable _Cartridge Sessions_. The Home Base context is the non-evictable root console. Raw compiler outputs, stack traces, and massive diffs are barred from Home Base (Anti-Poisoning Invariant); Home Context only receives synthesized executive deliverables.
- **Dual-Persona Operational Doctrine:**
  - _Role 1 (Trusted Personal Assistant):_ Directly handles general knowledge Q&A, brainstorming, web research (`WebSearchTool`/`WebFetchTool`), personal memory (`MemoryTool`), alarms/schedules (`CronTool`/`TaskTool`/`WakeTool`), and scratchpad drafts (`~/.kervan/workspace/`). Never attempts to discover projects or dispatch teams for non-engineering requests.
  - _Role 2 (Engineering Director):_ For codebase tasks (features, bug fixes, refactoring, code reviews, builds), enforces strict delegation: discover target repository via `ProjectTool`, dispatch teams via `TeamTool(project: "...")`, and synthesize findings back for the user. Direct code modification in Home Base is prohibited.
- **Role-Based Tool Scoping:** Raw file modification tools (`FileEditTool`, `NotebookEditTool`) are excluded via snapshot filtering, and mutating writes (`FileWriteTool`) are strictly jailed within `~/.kervan/workspace/` and `~/.kervan`.
- **Fail-Fast Project Targeting:** Invoking `TeamTool` without a `project` parameter in Home Base auto-targets if exactly 1 project is registered; if multiple projects or none are registered, it fails fast with an actionable error directing the model to inspect `ProjectTool`.
- **Custom Assistant Persona:** Users can place an optional `~/.kervan/ASSISTANT.md` to customize the assistant's name, persona traits, and communication style, which is automatically appended to the Home Base prompt.
- **Runtime Switching:** Clients can switch contexts across registered projects at runtime via `projectsSwitch` (`switch_shared_client`), dynamically swapping the active directory, transcript snapshot, and project-isolated memory without dropping the IPC connection. Registered projects are tracked in `~/.kervan/projects.json` via `ProjectRegistry`.
- **Shared-RPC reply contract (#1193):** a known `ClientMethod` with malformed params is answered with JSON-RPC `-32602` (serde detail goes to the daemon log only), while an unregistered method keeps `-32601`; the two must never collapse into one code. `projectsSwitch`/`projectsFocus` resolve the registry before taking the per-connection writer mutex, and every failed project lookup uses `-32003` (`JSONRPC_PROJECT_ERROR`); a registered project whose directory is gone stays `-32000` (`JSONRPC_APP_ERROR`), because that is a filesystem error rather than a lookup miss. `docUpload` builds the attachment on `spawn_blocking` before locking the writer; every IPC send in `shared_client` now logs failed sends through one helper instead of discarding the result, and a source ratchet fails if a `let _ =` send reappears. Closed-connection errors are left to the turn-drain disconnect path, which reports them to the client.
- **A registry entry is a pointer, not a guarantee (#788):** `projects.json` outlives the directories it names — a `/tmp` checkout after a reboot, a renamed repo, a deleted experiment — so `projectsList` reports `exists` per entry, answered by one stat batch on a short-TTL cache (`utils::fs::CwdExistsCache`) that lives on `SharedState`, so every IPC client shares both the cache and the in-flight batch (#791). The batch is bounded twice over, because this handler is awaited inline in the shared-client message loop and a `stat` on a stalled mount cannot be cancelled: it publishes each answer as it is produced and stops asking at `STAT_BUDGET`, so an entry that stalls a mount leaves "unknown" for itself and every entry after it, while the ones before it have already come back. Only **one** batch may run at a time: a caller arriving while a batch is in flight **joins it** and waits for its answers rather than being told "unknown" for everything — that is what keeps a burst of restored web tabs from rendering the pre-#788 sidebar in all but one of them. A completed answer is cached for `CACHE_TTL`, keyed by the registry's cwd vector, so a fresh hit re-stats nothing and a newly registered project is never served the old shape; only a **complete** answer is cached, so a partial one from a stalled mount is never frozen as truth. A caller whose cwd vector differs from the in-flight batch does not buy a second blocking thread: it gets its own last snapshot if the key matches, otherwise "unknown". If a `stat` never returns, the flight stays claimed: the stalled entry and everything after it stay "unknown" for the life of the daemon, while the entries before it keep being served from the pinned batch's published answers and later callers no longer wait for it — deliberate, because a retry is exactly how a second pinned thread would be bought. Without that, each sidebar refresh would add an uncancellable blocking-pool thread until every `spawn_blocking` user in the daemon queued behind the dead mount. Three surfaces then say it before the click rather than after the refusal: the web sidebar (`public/projectsPanel.js`) labels it `not openable` without dimming anything — four dim shapes were measured against the row's own surface and all four were rejected: `opacity: .55` on the row takes the label from 12.04:1 to 4.60:1, and the same fade on `.proj-name` alone leaves it at the same number, which is the point — the light themes decide, at 2.47:1 in catppuccin-latte and 2.05:1 in tokyo-night-day; a colour dim reads only in the default theme, where `--text-dim` is 6.03:1 against 2.63:1 in latte; and `opacity: .55` on `.proj-path`, which already sits at `--text-dim`, takes 6.03:1 down to 2.80:1 and to 1.63:1 in latte. So the state is carried by the badge, `aria-disabled`, the path as its tooltip, `cursor: default` and the absent hover — and the badge is a _sibling_ of `.proj-name`, so a future fade of the label cannot composite it. The badge itself is `--text` in a `--red` border rather than red text, because red text is 4.46:1 on latte and 3.32:1 on nord, while the border only has to clear 3:1 as a non-text boundary. It attaches **no click handler**, so no tab is created _from the sidebar_; `/project list` appends `⚠ not openable` to the row badge plus an `N of M registered workspaces cannot be opened from this host.` summary (pluralised, and the chat surface prints the identical sentence); and `/project` in the chat surfaces prints `⚠ Not openable` inline with the same count. `/session list` prints paths only and claims nothing about openability. Tabs restored from `localStorage` (#723) are connected before any `projectsList` reply exists, so those still reach the gateway and are parked there (#784/#785) — only the sidebar path is closed here. `exists: undefined` is treated as openable everywhere, and four things produce it: an older daemon, a cached client, an entry the batch could not ask about, and a caller whose cwd vector differed from an in-flight batch (see above). Anything the batch _did_ ask and got a negative for — missing, a regular file, a permission or I/O error — is `false`, the safe direction, and the surfaces word it as "cannot be opened from this host" rather than "does not exist", because `false` does not distinguish those cases. The field's contract lives in `ts-ipc/protocol/projects.ts`; every surface consults it rather than deciding for itself. The list is also the display order — `last_accessed` descending, then `created_at`, then id — and `projectsRemove` resolves a 1-based index against that same list, so a row number cannot mean two workspaces (#869). Each entry carries `trust_scope` (`full` / `read-only` / `none` / `off`), the scope that workspace will actually run with: matched from the stored canonical path, downgraded to `none` when a trusted entry's recorded git remote no longer matches the current `origin` (the gate's `RemoteChanged`), so a re-pointed remote cannot leave a row claiming a scope the gate would refuse (#885), or `off` when `trust_gate.enabled` is false — where nothing is enforced and no entry is applied, so _no_ row needs one (#887: the panel used to say `none` there and paint a red `no trust` on every row of a default install, for an absence the gate never consulted). Reporting the effective scope rather than the raw registry state is deliberate: a surface that had to combine the label with a second "is it enforced" field would be one wiring slip away from the same false alarm. The admission decision still runs `check_client_workspace`, so a stale label cannot widen trust. `/projects new` grants trust only after the target resolves to an absolute path, and — because the trust gate says nothing about the web gateway's own admission gate — `projectsNew` then reconciles the two: when a mirrorable allowed-roots source resolves (`KERVAN_WEB_ALLOWED_ROOTS` env > global `web.allowed_roots` > the launcher default, derived as `KERVAN_WEB_DEFAULT_ROOTS` else the operator home — the interpolation the generated launchers themselves apply — all resolved in `shared_client/web_roots.rs`) and the accepted project sits outside every canonical root, the daemon logs a warning naming the exact fix (add the path to `web.allowed_roots` or set `KERVAN_WEB_ALLOWED_ROOTS`, then restart the gateway). Two honesty notes: the gateway's top tier, `--allowed-roots` argv, is deliberately un-mirrored — the daemon cannot see another process's argv, so a gateway started with the flag is predicted from the lower tiers and the warning can then be wrong in either direction; and a source that resolves but canonicalizes to zero entries (a typo like `web.allowed_roots: [""]`) mirrors the gateway's refuse-everything behavior, warning with `(allowed: (none set))` instead of staying silent. Only when no mirrorable tier resolves at all (no env, no config list, no home) is the check skipped silently, because the gateway is then on its cwd fallback, which the daemon cannot know (#952). `/projects prune` unregisters every row whose `exists` is `false` while leaving directories untouched. Removal (#788 B) closes the other half of the problem: a registry entry can now be unregistered by `ProjectTool(operation: "remove")`, the `projectsRemove` RPC and `/project remove <id|index>` in both chat surfaces. `ProjectRegistry::remove` is the single guard — it resolves an exact id before a unique prefix, refuses a project whose cwd has a `Running` team or an active execution handle (so no surface can orphan a live run), and persists under the existing `save_lock` with an atomic rename. It is **state only**: the directory and its `.kervan` are never touched, so a missing-but-wanted workspace can be dropped without data loss. A malformed or absent id fails closed with a usage line, matching `focus`/`status`.

**Background summary generation** ensures Tier 1 is always available:

- First update at 6 messages, then every 10 messages (`tokio::spawn`, non-blocking)
- Session close heuristic fallback if background never ran
- Pre-query compact safety: >500 messages → `session_memory_compact` (free) or aligned tail-trim (no API call; uses the shared split boundary so no orphan `tool_result` starts the retained window)

---

### 3. 🔄 Evolution Mechanism

The experimental self-evolution engine records interaction data and can create or improve reusable skill candidates.

#### File Layout

```
~/.kervan/evolution/
├── trajectories.jsonl          # Every interaction record (append-only)
├── session_summaries.jsonl     # Structured summary per session close
├── skill_stats.json            # Per-skill usage tracking
├── pending_review.json         # Cross-session review → next session's prompt
├── pending_eval.json           # Self-evaluation nudge (one-shot, consumed)
└── candidates/
    └── {skill-name}.json       # Auto-extracted skill candidates
```

#### Key Thresholds

| Constant                   | Value        | Purpose                                                      |
| -------------------------- | ------------ | ------------------------------------------------------------ |
| `SKILL_CREATION_THRESHOLD` | 3 tool calls | Min complexity to auto-extract a skill candidate             |
| `SELF_EVAL_INTERVAL`       | 15 tasks     | Trigger self-evaluation nudge                                |
| Review trigger             | ≥ 2 turns    | Only generate `pending_review.json` if session had ≥ 2 turns |
| Candidate name max         | 60 chars     | Slugified from user prompt                                   |
| Topic truncation           | 200 chars    | Per topic in session summary                                 |

`/rate <good|bad|neutral>` (`evolution.rateTrajectory`, #1052) stamps the rating on the most recent trajectory **of the caller's session** — an explicit `session_id` param wins, otherwise the daemon scopes to the connection's session — and returns the rated trajectory's id and timestamp so every surface names what was rated. A scoped miss (nothing completed in that session yet), an empty store, or a store read/write failure is a typed RPC error, never a success reply: the operator's feedback is never silently discarded or attached to another surface's turn. The reply also names the pending candidate the rated trajectory produced (candidates record their `source_trajectory_id` at extraction) and the pending count. `/evolution candidates [--limit N]` (`evolution.candidates`, #1053) lists pending candidates newest-first, each joined with its source trajectory's rating — the operator surface for the candidate store (cap 200, oldest swept); gateways expose the same list via the canonical `/evolution` command. Skill scoring (`evaluate_skill`) carries no user-rating factor: trajectories record no per-skill attribution to compute one from, so the never-assigned `avg_rating` field was removed (#1053) — ratings feed the training export (chosen/rejected), which is their real consumer. Downgrade note (#1071): a pre-#1053 binary reading a `skill_stats.json` written by a newer daemon (no `avg_rating` field) fails to parse it and resets skill stats to empty — upgrade the daemon rather than downgrading past a stats file it wrote.

#### Evolution Lifecycle

**During interaction** (`record_trajectory`):

```
Every user interaction
    ├── Append trajectory to trajectories.jsonl
    ├── Increment task_count
    ├── IF tool_count ≥ 3 AND outcome = Completed:
    │     → Auto-extract SkillCandidate → save to candidates/{name}.json
    └── Every 15 tasks → write pending_eval.json (one-shot nudge)
```

**Session close** (`on_session_close`) — pure Rust, no LLM call:

```
Last client disconnects
    ├── Extract from message history:
    │     user_topics, tool_usage frequency, errors, skills_used
    ├── Write session_summaries.jsonl
    └── IF turn_count ≥ 2:
          Write pending_review.json (for next session's system prompt)
```

**System prompt injection** (`build_prompt_fragment`):

```
Start of new session
    ├── Check pending_review.json from previous session
    │     → Generate "Last Session Review" with self-improvement nudges
    ├── Check pending_eval.json
    │     → Generate "Self-Evaluation Nudge"
    ├── List pending skill candidates
    └── All injected into append_system_prompt → system prompt layer 5
```

**Skill promotion** (`promote_skill`):

```
Candidate approved → Move from candidates/ to ~/.kervan/skills/{name}.md
                     Remove candidate file
                     Skill loaded in all future sessions
```

**Training export** (`export_training_data`):

```
Read all trajectories → Create preference pairs
    Each pair: { prompt, response, rating: chosen/rejected/neutral }
    Output: ~/.kervan/evolution/training_export.jsonl
    Can be adapted for DPO/RLHF fine-tuning
```

The RPC form (`evolution.export { path }`, #1192) resolves a relative path against the session cwd and accepts it only when the canonical target stays inside that cwd or the resolved state root. Symlinks along the path, `..` traversal outside those roots, and empty/NUL paths are refused before any write, with an `evolution.export.rejected` lifecycle log; allowed writes log `evolution.export.allowed` with the resolved path.

#### Full Evolution Loop

```
 Use Kervan ────→ Trajectories recorded (every interaction)
      │                     │
      │                     ▼
      │            Complex task succeeds? (≥3 tools)
      │                 │          │
      │                Yes         No
      │                 │          │
      │                 ▼          ▼
      │         Extract skill   (skip)
      │         candidate
      │                 │
      │                 ▼
      │        Every 15 tasks → Self-evaluation nudge
      │                 │
      │                 ▼
      │        Agent creates/improves skills (via Evolve tool)
      │                 │
      │                 ▼
      │        Skills loaded in next session
      │                 │
      │                 ▼
      │        Better performance → Loop continues
      │                 │
      ▼                 ▼
 Session closes → on_session_close()
      │
      ├── Write session_summaries.jsonl
      ├── Write pending_review.json → next session prompt
      │
      ▼
  Export trajectories → data suitable for adapting DPO/RLHF datasets
```

---

### 4. 📋 System Prompt Construction

The system prompt is assembled in 5 ordered layers. The order matters for API prompt caching — stable layers come first:

```
┌──────────────────────────────────────────────────────────┐
│ Layer 1: Core System Prompt                              │
│   • Default: "You are a helpful AI coding assistant."    │
│   • Override: custom_system_prompt in config             │
│   • Includes: "show full content" instruction            │
│   • Cache: cache_control = ephemeral                     │
├──────────────────────────────────────────────────────────┤
│ Layer 2: Working Directory                               │
│   • Current cwd path                                     │
│   • Instructs agent to output full file content          │
├──────────────────────────────────────────────────────────┤
│ Layer 3: Project Instructions                            │
│   • From KERVAN.md (project root or .kervan/)          │
│   • Loaded once, cached across turns                     │
│   • Also loads .kervan/rules/*.md (path-filtered)       │
├──────────────────────────────────────────────────────────┤
│ Layer 4: Append System Prompt                            │
│   • Skills (personal ~/.kervan/skills/ + project)       │
│   • Long-term memory (facts, preferences, decisions)     │
│   • Evolution prompt (pending reviews, skill candidates) │
├──────────────────────────────────────────────────────────┤
│ Dynamic <system-reminder> (in last USER message)         │
│   • NOT in system prompt — preserves cache stability     │
│   • Git status (branch, changed files)                   │
│   • Session memory (rolling summary)                     │
└──────────────────────────────────────────────────────────┘
```

**Why this split?** The static layers (1-4) are tagged with `cache_control: ephemeral` so the API provider can cache the prefix. Only the dynamic `<system-reminder>` changes every turn — and it's injected into the user message, not the system prompt, so the system prompt cache stays warm.

**How skills & memory are loaded:**

1. At daemon startup: `load_skills_for_prompt_gated(cwd, gate)` (`discovery/skills.rs`, wired from `startup.rs`) → discovers skill `.md` files, hides project-scope skills the workspace trust gate (§14) has not admitted, and freezes a **names-only catalog** into the prompt — full instructions load on demand through the `Skill` tool; `MemoryStore::load()` → reads global `~/.kervan/memory.jsonl`
2. The skill catalog is frozen into the append prompt at startup (it doesn't change mid-session; a config-reload re-seed updates the live gate snapshot)
3. Long-term memory and evolution nudges are the exception: the engine re-renders that fragment **once per query** (`query_engine.rs`), so mid-session `MemoryTool` saves and pending reviews reach the model without a restart — but they change rarely enough that the prefix cache stays warm between changes

---

### 5. 🔁 Model Fallback Mechanism

When the primary model is unavailable or rate-limited, Kervan automatically falls back through a configurable chain of models.

#### Fallback Chain

```
Request with primary model
    │
    ▼
┌─ Rate Limited (429)? ─── Yes ──→ retry_count < max_retries?
│                                   │              │
│                                  Yes             No
│                                   │              │
│                                   ▼              ▼
│                              Retry with      Next model in chain?
│                              exponential       │           │
│                              backoff          Yes          No
│                                   │            │           │
│◀──────────────────────────────────┘            ▼           ▼
│                                          Fallback to    EXHAUSTED
│                                          next model     (all tried)
│                                          (reset counters)
│
├─ Server Error (5xx)? ──── Yes ──→ server_error_count < 3?
│                                   │              │
│                                  Yes             No
│                                   │              │
│                                   ▼              ▼
│                              Retry with      Fallback chain
│                              backoff         (same as above)
│                              (1s, 2s, 4s)
│
├─ Context Overflow? ────── Yes ──→ Try compaction first
│                                   │
│                                   ▼
│                              compact_messages() or reactive_compact()
│                                   │
│                              Retry with compacted context
│
└─ Success ◀────────────── Return response
```

A healthy response clears the per-model retry counters, so the limits above
count _consecutive_ failures: three 5xx spread across a long query, each
followed by healthy turns, never trip the fallback/exhausted branch. Any model
downgrade already taken is kept for the rest of the query (no ping-ponging back
to a primary that was failing moments ago).

#### Configuration

```json
{
  "model": "claude-sonnet-4-20250514",
  "fallback_models": ["claude-3-5-haiku-20241022"],
  "max_retries_per_model": 2
}
```

| Parameter                | Default                    | Description                            |
| ------------------------ | -------------------------- | -------------------------------------- |
| `model`                  | `claude-sonnet-4-20250514` | Primary model (tried first every time) |
| `fallback_models`        | `[]`                       | Ordered list of fallback models        |
| `max_retries_per_model`  | `2`                        | Retries per model before falling back  |
| Server error max retries | `3`                        | Built-in limit for 5xx errors          |

#### Error Recovery Strategies

| Error Type                         | Strategy           | Parameters                         |
| ---------------------------------- | ------------------ | ---------------------------------- |
| IPC disconnect                     | Restart process    | Full daemon restart                |
| State sync failed                  | Full state sync    | Re-sync from scratch               |
| API rate limited (429)             | Retry with backoff | 3 attempts, 1s initial delay       |
| API server error (5xx)             | Retry with backoff | 3 attempts, exponential (1s→2s→4s) |
| API auth error                     | Fatal              | Cannot recover automatically       |
| API bad request (context overflow) | Auto-compact       | Compact → retry                    |
| Tool timeout                       | Fatal              | Report to user                     |

**Key behaviors:**

- The fallback controller **resets** to the primary model for each new query (cross-turn stateless)
- **Exponential backoff** prevents hammering a rate-limited endpoint
- **Circuit breaker**: After 3 consecutive compaction failures, auto-compaction is disabled to avoid wasting API calls
- **5-minute timeout** per API call — on timeout, the user message is removed to keep history clean

---

### 6. 🔌 MCP Client (stdio, SSE, HTTP)

`src/mcp/` turns configured MCP servers into first-class engine tools. The
engine reads tools from a live `ToolRegistry` (`src/tools/registry.rs`):
builtin head → MCP buckets (one per server) → pinned tail (AgentTool,
ToolSearchTool). Consumers snapshot per unit of work — per query for the
session engine, per construction for sub-agents/tasks/teams, per job for
cron — so a mid-flight refresh never splits a query's tool array.

#### Boot flow

```
main(): discover_mcp_servers(cwd)            — mcp.json × 5 locations, first-name-wins dedup
      → ConnectionManager::start_all         — per-slot supervisor tasks
      → build_engine_registry(...)           — builtin head + attach registry
      → manager.boot_and_register()          — one bridge bucket per slot with a catalog
      → registry.install_tail(...)           — AgentTool (registry view) + ToolSearchTool

config.reload: discover_scoped_servers(cwd, cfg)   — same discovery + boot scope filter (#1333)
      → ConnectionManager::reconcile(servers, cfg) — start / restart / stop / unchanged / skipped
      → registry.remove_server_tools(name)         — withdraw a stopped server's bucket
```

#### Constraints and mechanisms

| Aspect           | Detail                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                          |
| ---------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| **Live catalog** | `notifications/tools/list_changed` (or `/mcp refresh`) triggers a bounded re-fetch; unchanged catalogs are not republished. The registry swaps one server's bucket atomically; consumers adopt it at their next snapshot. A changed tool set costs one full-price prompt-prefix re-read per session that adopts it — the per-query snapshot boundary keeps in-flight queries stable. Failed slots park after `mcp_max_restarts` and revive via `/mcp refresh` (manual retry resets the budget)                                                                                                                                                                                                                                                                                                                                                                                                                                  |
| **Reload**       | `config reload` re-runs the boot discovery + scope filter (`discover_scoped_servers`) and calls `ConnectionManager::reconcile` (#1333): new specs get a slot, changed specs (or changed launch knobs) are rebuilt, removed specs are stopped, identical specs are left untouched (`unchanged`, no reconnect). Stopping signals the supervisor to stop (it closes its client and exits — never aborted mid-connect, which would leak the child; a slot still handshaking is closed once that connect settles, bounded by `mcp_startup_timeout_secs`), closes the child, withdraws the slot's registry bucket (`remove_server_tools`) and releases its name claims; a `stopped` flag keeps a mid-flight supervisor from republishing after teardown. Specs that can never spawn stay installed as `skipped` slots (visible in `listMcpServers`) and non-disabled ones are named in the reload response's `non_reloadable_ignored` |
| **Transports**   | `stdio` — spawn + NDJSON over the child's stdio (env sanitization: sensitive daemon keys removed, configured `env` wins; stderr drained or the server would deadlock). `http` (Streamable HTTP) — every message POSTs to the fixed endpoint; replies come back inline JSON or as an SSE stream through the same demux; `Mcp-Session-Id` echoed after initialize; no standing GET stream (server-initiated messages outside POST responses are not observed). `sse` (legacy) — standing GET stream; the `endpoint` event announces the POST URL                                                                                                                                                                                                                                                                                                                                                                                  |
| **Handshake**    | `initialize` → `notifications/initialized` → `tools/list` with cursor pagination capped at 100 pages. `initialize` and the whole catalog fetch are EACH bounded by `mcp_startup_timeout_secs` (boot stall per server ≈ 2 budgets); writes carry the same bound so a server that stops reading fails calls instead of wedging the pipe. Protocol: `2024-11-05` for stdio/legacy SSE, `2025-03-26` for Streamable HTTP (response version logged, never enforced)                                                                                                                                                                                                                                                                                                                                                                                                                                                                  |
| **Reconnect**    | Every failed connect counts toward `mcp_max_restarts`; the budget exhausted, the slot parks as Failed (fail-storm protection) and revives via `/mcp refresh`, which retries immediately with a fresh budget. While disconnected the registered tools return error results telling the model the set may have changed and to retry                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                               |
| **Demux**        | One reader task per client multiplexes by JSON-RPC id (pending oneshot map); late responses after timeout/abort are dropped. Server→client requests: `ping` answered `{}`, everything else rejected `-32601` (sampling/roots are out of scope). Non-JSON lines (banners, logs) are skipped; stdio stderr is drained or the server would deadlock on a full pipe                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                 |
| **Cancellation** | Bridges declare `aborts_internally()`: the executor skips its own select (a dropped future could skip cleanup) and the client, on the abort signal, sends `notifications/cancelled {requestId}` (best-effort, 2s budget) and fails deterministically with `ToolError::Aborted`. If the response wins the race, it is returned normally                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                          |
| **Deferred**     | `mcp_deferred_tools` (default true): MCP tools advertise as stubs — `{name, short description, input_schema: {"type":"object","properties":{}}}`, no wire defer field (third-party gateways reject unknown fields). Once the model invokes the tool or surfaces it via tool search, the full schema rides every request for the rest of the query (`expanded_tools`, reset per query). The cache breakpoint sits after the non-deferred group, so activations never invalidate the prefix                                                                                                                                                                                                                                                                                                                                                                                                                                       |
| **Shutdown**     | `shutdown_all()` runs before `std::process::exit` on the signal path — destructors do not run there, so `kill_on_drop` alone would orphan children. stdio: close stdin → 2s grace → kill; HTTP: best-effort session teardown                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                    |
| **Secrets**      | mcp.json `env` and `headers` values ride `McpServerInfo` with `skip_serializing` (never in `listMcpServers`) and are never logged. Transport defaults are applied first so explicit config wins; reserved transport headers (`host`, `content-type`, ...) cannot be overridden via config                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                       |
| **Permissions**  | Bridges leave the trait defaults: fail-closed Ask for every call, sequential execution. Whole-tool allow rules work by registry name. Consequence: mutating MCP tools are unavailable on headless engines (cron/teams/sub-agents) unless allow rules pre-exist — same semantics as builtins                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                     |
| **Naming**       | `mcp__<server>__<tool>`, segments sanitized to `[A-Za-z0-9_-]`; `scm_list_tools` classifies them as `"type": "mcp"` by prefix and carries a `deferred` marker                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                   |
| **tool-health**  | Error results (including "server disconnected") feed the failure counters, so a dead server's tools auto-disable after repeated failures. Aborted calls and health-blocked refusals are not tool failures and never move the counters. Every Ready transition resets the slot's tool-health records — a recovered server's tools are never left hard-blocked by stale transport failures                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                        |
| **Mapping**      | `tools/call` → `ToolResult`: text blocks join with `\n`, mixed content keeps the array, missing content falls back to `structuredContent`. The joined text is capped at `MAX_MAPPED_TEXT_BYTES` (512 KiB) — a **byte** cap cut boundary-safely by `text_util::truncate_utf8_bytes` _before_ `String::truncate` (which asserts `is_char_boundary` and aborted the daemon on a mid-codepoint server payload), trailer `[mcp: output truncated at 524288 bytes]`                                                                                                                                                                                                                                                                                                                                                                                                                                                                   |
| **Session cwd**  | stdio servers spawn with the daemon's launch cwd and are never respawned on cwd change; project `mcp.json` is resolved against the launch cwd                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                   |

---

### Data Flow Summary

```
User Input
    │
    ▼
main.rs (loads skills + memory + evolution → append_system_prompt)
    │
    ▼
QueryEngine.submit_message_with_attachments()
    ├── Token budget check → auto-compact if needed
    │     ├── session_memory_compact()  (free)
    │     └── compact_messages()        (1 API call, cache-safe)
    │
    └── tokio::spawn(run_query_loop)
          │
          ▼  Per Turn:
          ├── micro_compact()              (every turn, free)
          ├── Budget status check          → may trigger compaction
          ├── build_system_prompt()        → static cached prefix (5 layers)
          ├── build_dynamic_reminder()     → inject into last user message
          ├── FallbackController           → model selection
          │     ├── 429 → retry / fallback
          │     ├── 5xx → retry / fallback
          │     └── context_overflow → compact + retry
          ├── validate_and_fix_tool_messages() → strip unpaired blocks
          ├── UnifiedClient.stream()       → Anthropic or OpenAI
          ├── Tool execution               → emit events
          ├── SessionMemory.should_update() → update summary if interval met
          └── TranscriptWriter.append()    → persist to JSONL
                │
                ▼  Session Close:
          EvolutionEngine.on_session_close()
                ├── Write session_summaries.jsonl
                ├── Write pending_review.json  (→ next session)
                └── Skill extraction if applicable
```

**Loop config assembly (#962):** `submit_message_with_attachments()` no longer
hand-copies engine state into `QueryLoopConfig`. It calls
`QueryLoopConfig::from_engine(&engine, PerQueryParams { initial_budget })`
(`engine/query_engine/loop_config.rs`), which owns the excluded-tools snapshot
(registry or static list), the live memory/evolution prompt-fragment join
(evolution nudges consumed interactively only), and service unpacking. The
caller keeps only the #439 initial-budget nulling. The nine daemon-injected
services (telemetry, evolution, tool health, file cache, tool result store,
memory store, permission bridge, sessions dir, project instructions loader)
ride `QueryEngineConfig` as one `EngineServices` bundle; headless constructors
build it via
`EngineServices::from_kit(&kit)`, overriding `permission: None` for
cron/background-task engines that must fail closed. `QueryEngineConfig` and
`QueryLoopConfig` remain separate structs — the loop config carries per-query
snapshots (recent messages, budget, expanded tools) the engine config must not.

**Grace enforcement + rules snapshot (#1198):** the 100% iteration grace and
the cost/token budget grace are enforced, not advisory — tool calls in a grace
response are dropped and the query completes with the grace text. Grace and
hard-stop decisions key on `turn_count` alone (the 70%/90% warnings still key
on the monotonic attempt count), so a 429/5xx retry on the grace call retries
the grace call instead of consuming it. `recent_messages_for_rules` holds only
the last 10 messages (the consumer's window): the main loop refreshes it per
API attempt, reactive compaction refreshes it at compact time, and snapshots
slice the tail instead of cloning the whole history.

**Gateway routing:** when the resolved base URL host is `opencode.ai` (or a
subdomain), `UnifiedClient` stamps `x-opencode-session` with the query's
session id so the gateway can pin the conversation to one upstream and keep
its prompt cache warm. Auxiliary calls without a conversation (for example
connection pre-warm) reuse a client-stable UUID. The id is header-only and is
never serialized into the request body; other providers never receive it.

**Provider dialects (`api/protocol.rs` + per-provider adapters):** the shared
protocol types live in `api/protocol.rs`; `api/anthropic_client.rs` sends them
as-is and `api/openai_client.rs` translates to the OpenAI-compatible wire
shape, gating dialect details on the endpoint and model: reasoning models
(o-series, GPT-5) get `max_completion_tokens` and the `developer` role,
DeepSeek models replay `reasoning_content` (present even when empty) on
direct endpoints, OpenRouter replays plaintext `reasoning` — endpoint checks
win over model checks, so a DeepSeek model served by OpenRouter uses
`reasoning` — and OpenRouter `reasoning_details` entries (text/summary/
encrypted + signature) are preserved verbatim on the internal thinking
block (`ContentBlock::Thinking.reasoning_details`, #1055) and replayed
as-is on OpenRouter instead of the plaintext field; the Anthropic adapter
strips the field before sending, and other endpoints keep plaintext
replay. The Anthropic-shaped `thinking` budget maps to
`reasoning.max_tokens` (OpenRouter) or a budget-banded `reasoning_effort`
(OpenAI reasoning models). Tool-only assistant turns carry a single-space
`content` for strict providers, and tool-result failures are marked in-band
(`[Tool execution failed]`) because the OpenAI `tool` role has no `is_error`
flag. A mid-stream top-level provider `error` chunk surfaces as a stream
error; when nothing has streamed yet the ingest layer classifies 5xx/429
stream errors as retryable (the #560 truncated-stream path) instead of
failing the query outright.
The body stream is bounded by `api_timeout_secs` (default 300s) as a hard
whole-body safety ceiling — header acquisition uses the same budget in
`failover.rs` — enforced inside ingest (`StreamIngest::Timeout`) rather than
only around the ingest future. A phase watchdog warns once per phase before the
ceiling: `no_bytes` (no SSE events), `events_without_token` (frames flow but no
assistant token), and `slow_body` (tokens flowed, then the stream idled), and
the timeout path logs the phase it died in; a token that arrived before timeout
is kept as `first_token_ms` so the terminal `stream_timeout` row still carries
TTFT (#1167). Ingest accumulates started blocks on a stack
routed by index then kind, because OpenAI-compatible gateways interleave
block types within a turn (opencode-go emits an encrypted
`reasoning_details` delta after the tool-call block has started):
a single current-block slot used to drop the tool call underneath the
interleaved thinking block, ending the turn `tool_use` with no tool
block to run (#1078). Encrypted-only thinking deltas carry no readable
text, so they accumulate their details for replay without emitting an
empty thinking chunk (web surfaces rendered those as "Thinking...
(0 tok)") or counting as emitted output for truncated-stream retries.
Blocks still open at `message_stop` are finalized in start order
instead of being dropped, so a gateway that omits a block stop cannot
lose a tool call the same way. An empty text delta neither marks the turn
as having emitted output nor sends an empty assistant chunk, and an
`input_json_delta` with no started tool block is dropped as a phantom
instead of materializing a tool call (#1080). Ingest also bounds
accumulation per turn (#1183): 1 MiB per text/thinking/tool-input block,
64 open blocks, and 16 MiB total; overflow is a fatal `stream_too_large`
ingest error, never silent truncation. Phantom, malformed, and
empty-buffer tool calls surface as a fatal `dropped_tool_call` error
(with a visible Error event) instead of running with fabricated `{}`
arguments or completing silently — an explicit `{}` buffer still
executes. Chunk sends race abort/timeout like stream reads, so a stalled
consumer cannot wedge ingest past the abort signal or body ceiling;
terminal events from ingest are best-effort `try_send`. Each thinking block keeps
at most 64 `reasoning_details` entries and captures the Anthropic
`signature_delta` onto the thinking block
(`ContentBlock::Thinking.signature`, #1055) — replayed verbatim on the
Anthropic wire and stripped by the OpenAI adapter, whose wire shape has
no signature slot; token estimates count
the serialized details instead of the mirrored `thinking` text so
readable reasoning is not double-counted (#1075, #1080). Internally
(#1055 slices 2+3) the adapter builds each request through a per-turn
`OpenAiTurn` builder (dialect flags precomputed once per request) and
normalizes SSE chunks into provider-native events before emitting
`ApiStreamEvent`s at the stream boundary; the wire shapes above are
unchanged. (`protocol.rs` itself is not shrunk further (#1055 slice 4,
dropped by decision): `ApiClientConfig`, `CreateMessageRequest`, and
`ApiStreamEvent` remain the single engine-facing surface both adapters
serve, because ingest consumes one event shape for every backend —
splitting the event type per provider would fork ingest for no
wire-visible gain, and the two adapters already own their wire dialects
internally.)

The Anthropic SSE parser accepts both LF (`\n\n`) and CRLF (`\r\n\r\n`) event
framing and flushes a complete final event that arrives without a trailing
separator when the byte stream ends (#1196); a data line cut mid-JSON is
dropped rather than surfaced as a parse error, and `[DONE]` / event-type lines
stay swallowed; a complete provider error object at EOF surfaces as a stream
error instead of ending the turn silently. The OpenAI SSE parser flushes
its trailing separator-less event the same way at EOF (#1253): a complete
final chunk — usage, `finish_reason`, `[DONE]`, or a provider error
object — is translated exactly as a delimited chunk, a data line cut
mid-JSON is dropped, and a bare EOF still stays non-terminal unless a
`finish_reason` was seen, so a truncated answer still signals ingest to
retry (#560). OpenAI usage chunks forward `prompt_tokens_details.cached_tokens`
(or the `input_tokens_details` spelling, since no captured chunk settles which
dialect a gateway uses) as `cache_read_input_tokens` on the emitted
`message_delta` usage, which ingest passes to the cost tracker. OpenAI's
`prompt_tokens` already includes cached tokens, so the emitted `input_tokens`
is the uncached remainder: the two buckets stay disjoint and the cost tracker
charges each token once instead of charging cached tokens at both rates.

Framed SSE blocks translate each `data:` line individually (OpenAI #1303,
Anthropic #1314). A per-line `ApiError::ParseError` is recoverable: ingest logs a
payload-free `WARN` (`Skipping unparseable SSE event line`) and continues with the
valid sibling deltas, so one corrupt line does not fail the turn on either
provider. Frame-buffer overflow stays a distinct fatal `ApiError::SseFrameOverflow`,
and provider error objects and other API errors remain fatal after
`WireScrubber` scrubbing. The EOF fragment rule (#1196/#1253) is unchanged.

**Promise guard:** a text-only turn that executed nothing used to complete
the query, stranding the user at "continue". The loop now nudges once per
query when the situation says work is pending — the previous tool turn
failed, a short first-turn reply to a non-question prompt (question
detection reads both string and text-block user turns and skips meta/tool
continuations), or a short mid-task reply while open items remain in the
workspace todo store (`<cwd>/.kervan/todo.json`, the same store
`TodoWriteTool` writes; no todo source on a surface fails closed to the
first two triggers) — and the system prompt carries the matching
self-check. Two precision bounds keep the heuristic triggers from
spending the one-shot on legitimate replies (#1056, #1061): the
first-turn trigger stays silent for trivial openers (ultra-short user
prompt, or a short prompt answered with a question back — `hi` →
"Hello! How can I help you today?" completes in one turn; a trailing
closer, quote or emoji after the `?` still counts, but markdown syntax
does not — #1074), and the
mid-task trigger only counts todos from a store written during the
current query (mtime at/after query start), so leftovers from an
earlier query in the same cwd never fire it. The injected correction
is trigger-aware: the error trigger asserts the failed call, the
heuristic triggers use softer wording with a final-answer exit. Compaction summaries preserve unfinished commitments so the
nudge context survives a compact. Every firing is measured (#1058): the
retry turn's `turns` row carries `nudge_trigger`
(`error`/`first_turn`/`mid_task_pending`), `nudge_text_chars`,
`nudge_user_is_question`, and `retry_had_tool_call`, and a firing still
pending when the query terminates flushes onto the terminal row with
`retry_had_tool_call = false` — so `telemetryStats` aggregates firings by
trigger and retry-tool count, shown by `kervan telemetry` and
`/evolution stats`.

### Tool-Use / Tool-Result Pairing Hygiene

A user message whose `tool_result` has no matching assistant `tool_use` (and
the reverse) is rejected by the API, so pairing is repaired at two stages:

| Stage                 | Where                              | Action                                                                                                                                                                       |
| --------------------- | ---------------------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| **History load**      | `cleanup_incomplete_tool_calls()`  | Strips results whose call vanished (older-format transcripts, manual edits) and converts string-content user turns to block arrays, stubbing unrecoverable results as errors |
| **Before every call** | `validate_and_fix_tool_messages()` | Re-checks with the same predicate and drops anything still unpaired, so malformed sequences never reach the API                                                              |

Both stages share one orphan definition (`collect_tool_ids` +
`strip_orphan_tool_result_blocks`), so a result can never be orphaned by one
stage's cut and rescued by the other's rule.

### Event Delivery and Terminal Hand-Off

Stream events reach a client connection through two paths: the turn's
drain task writes them directly to the submitting connection, and a
per-client broadcast task forwards the shared broadcast channel to every
_other_ connected client. The broadcast task skips events while the
submitter lock is held — but the lock is released after the drain's final
disk sync, so without extra bookkeeping the broadcast task could observe a
terminal `Result`/`Error` event _after_ the release and write it a second
time. Clients that send one answer per terminal event (chat gateways)
would then show the assistant message twice.

The fix is deterministic: the drain arms a per-client terminal hand-off
flag _before_ broadcasting a terminal event, and the receiving broadcast
task consumes the flag instead of writing. Because the flag is always set
before the event can enter the broadcast channel, delivery is decided by
ordering, never by timing. `clearSession` follows the same
conversation-scoped discipline: it empties the in-memory messages,
truncates the JSONL transcript and writes a fresh snapshot, while
long-term memory files (`{id}.memory.md`, the shared memory store) stay
intact.

### 7. ⚡ Tool Execution Pipeline & Resolution Performance

The tool execution engine (`kervan-core/src/tools/executor/`) routes and runs tool invocations across turns:

| Mechanism                  | Implementation                                                          | Benefit                                                                                    |
| :------------------------- | :---------------------------------------------------------------------- | :----------------------------------------------------------------------------------------- |
| **Bounded Concurrency**    | Semaphore-gated `execute_tools` (`crate::config::max_parallel_tools()`) | Runs read-only / concurrency-safe tools in parallel without overwhelming daemon resources. |
| **Sequential Gating**      | Mutating tools execute strictly sequentially after parallel batches     | Eliminates filesystem race conditions between writes and edits.                            |
| **Zero-Alloc Tool Lookup** | `find_tool` using `eq_ignore_ascii_case`                                | Eliminates heap allocations and string lowercasing on tool dispatch.                       |
| **Batch Resolution Index** | `ToolMap` hash index for multiple requests (`requests.len() > 1`)       | Replaces $O(N \times M)$ linear scans with $O(1)$ hash map lookups.                        |
| **Search Boundary Cache**  | Fast-path empty checks and slice comparisons in `dir_granted`           | Minimizes lock holding time on `GrantedSearchDirs` during parallel tool execution.         |

**Alias resolution and collision warnings (#1168):** `ToolMap` indexes tool names and aliases case-insensitively. An alias that resolves to the registering tool itself — a case variant of its own name or a duplicate own alias — is redundant and skipped silently; a genuine cross-tool alias collision logs one `WARNING: Tool alias collision` per alias per `ToolMap` build. Case-variant self-aliases on builtins were dropped (the case-insensitive primary name already covers lowercase spellings); semantic aliases such as `Skill` → `LoadSkill`, `Evolve` → `self_improve`, and `mailbox` → `MailboxTool` remain.

**Out-of-cwd grant scoping (issue #417):** an interactive "Always allow" on an
out-of-cwd target grants EXACTLY the path the prompt showed — approving a
single file (FileRead / FileWrite / FileEdit / NotebookEdit) records that file
path in `additional_search_dirs` / `additional_write_dirs` (live, and persisted
when `persist_grants`), never its parent directory; a whole directory is
granted only when the target itself is a directory (Glob/Grep `path`). The
prompt's `target_path` therefore always names the granted scope. `dir_granted`
and the tools' boundary validators treat an exact file entry as covering that
file only — siblings re-prompt. The `Shell` tool (aliases `Bash`/`sh`/`pwsh`) is OS-gated (`pwsh -NoProfile -NonInteractive -Command` on Windows, `/bin/bash -c` on Unix, with a matching tool contract/prompt and case-insensitive Windows environment allowlist/denylist matching), bounds captured output with a
running per-stream cap aligned with `tool_output_threshold` (default 200 KB),
killing the child once a stream reaches the cap instead of buffering until
exit, and spawns the command as its own process-group leader on unix so
abort/timeout signal the whole tree (`kill(-pid, SIGKILL)`) rather than
orphaning descendants like `make` or `a && b` (issue #416).

**Tool-scoped grants (issue #872):** an "Always allow" whose target is not a path -
`MemoryTool` saves, `TaskTool` starts, `WakeTool`, `CronTool` adds, writes inside
the cwd - is derived by `tools/allow_always.rs` into one of three grants instead of
an `Option<String>`. A surface echoing the prompted tool name (the "always allow
this tool" every surface offers) gets a **whole-tool** grant; the echo is verified
against the tool the prompt was about, so a wire rule can never name a different
tool (#442). Without the echo the grant covers the approved input's exact JSON.
When even that cannot be scoped - the input carries `*` or `?`, or is null -
**nothing is persisted** and the approval covers the single call. That third arm is
the point: `rule_content: None` is what the matcher reads as "every invocation of
this tool", so recording it for an unscopable input turned "approve this one
`ls *`" into "approve all of `Bash`", while every `MemoryTool` save re-prompted and
left one dead rule per approval in `config.json`.
**Bounded integer windows (issue #633):** integer tool inputs that drive
slice indices are clamped at parse time and computed with saturating
arithmetic, because the release profile keeps `overflow-checks = true` with
`panic = "abort"` — an unchecked `usize` overflow is a daemon kill, and the
same inputs arrive either from the model as a normal `tool_use` or from a
remote mesh peer dispatching the tool to this node. `FileRead` clamps
`offset` and `limit` to `MAX_LINE_WINDOW` (1,000,000 lines) and computes the
window end with `start.saturating_add(limit).min(total_lines)`; `GrepTool`
clamps `context_lines` to `MAX_CONTEXT_LINES` (50) and computes
`line_idx.saturating_add(context_lines).saturating_add(1)`, which
`grep_search` applies even for its public `usize` parameter. Absurd values
therefore degrade to a plain end-of-file read or a whole-file context window
instead of aborting the process.

**Notebook write hardening (issue #425):** `NotebookEditTool` matches the
FileWrite/FileEdit recovery contract — the on-disk notebook is copied to
`.kervan/backups/` before any mutation, and the edited document replaces the
file via `fs_atomic::write_atomic_async` (temp file + atomic rename), so a
crash, kill or ENOSPC mid-write can no longer leave a truncated or zero-length
`.ipynb` behind. The tool's prompt documents the secondary consequence of the
`serde_json::Value` round-trip: every edit re-serialises the whole notebook as
canonical JSON (object keys re-sorted, 2-space re-indent), so the formatting
of unmodified cells is normalised for the entire file.

**Fail-closed path containment and atomic file writes (issue #441):** the
file tools' `contains_symlink_escape` gate no longer fails open. It now
walks the validated path component-by-component from the boundary root,
refusing the operation when ANY existing component is a symlink, when the
deepest existing prefix cannot be canonicalized, or when metadata lookup
fails for any reason other than a not-yet-created tail (a missing nested
directory inside the workspace still succeeds — only the deepest existing
prefix is canonicalized and boundary-checked). Previously a target under a
symlinked ancestor whose parent did not yet exist canonicalized to
"failed" and was ALLOWED, letting `create_dir_all` follow the symlink and
write outside the workspace. `FileWrite` and `FileEdit` now land their
bytes through `fs_atomic::write_atomic_async` (temp file + atomic rename,
matching `NotebookEditTool`), so an interrupt can no longer leave a
truncated or zero-length file; `write_atomic` additionally fsyncs the
parent directory on unix so the rename survives a crash (best-effort
no-op on Windows, where no portable directory-fsync exists). `FileWrite`
keeps its `.kervan/backups/` pre-write copy. The boundary-grant target
shown in the approval prompt is the canonicalized deepest-existing-prefix
path (#1003), so a symlinked component escaping cwd presents its true
outside target instead of an inside-looking lexical path. Since #1010 a
grant recorded under that canonical target also admits the invoked
symlink spelling — by rewriting it to the approved canonical path, never
by following the link at open time. Admission requires the canonical
target to be covered by an explicit grant (`additional_dirs`, exact-file
or directory-prefix semantics) and fully resolved (no live symlink
component — a truncated overlong dangling chain or loop still refuses);
cwd alone never admits a symlink, so an ungranted symlink still fails
closed.

### 📎 Document Upload Hardening (`docx_extract`)

Daemon-side attachment parsing (IPC `doc_upload`, e.g. gateway file uploads) runs on the crate-internal DOCX extractor (`kervan-core/src/docx_extract/`), not a third-party OOXML library, because the input is untrusted:

- The zip container is opened with `stored`/`deflate` support only; encrypted entries and unknown container methods fail closed.
- Only the fixed part `word/document.xml` is ever read — archive entry names cannot steer filesystem access, and nothing is extracted to disk.
- The decompressed part is capped at 32 MiB; reads run one byte past the cap and oversize parts fail closed (zip-bomb guard layered on the 10 MB upload size gate in `doc_upload`).
- Extraction is paragraph-only (`w:p` → `w:r` → `w:t`): table interiors (at any nesting depth), field codes (`w:instrText`), comments, and processing instructions are skipped; predefined and numeric XML entities are resolved with unknown entities failing closed; CDATA is included and must be valid UTF-8. Malformed XML or containers surface as `ParseError`.

### 🌐 Outbound Fetch SSRF Guard (`net_guard`)

Every outbound fetch of a model- or peer-supplied URL — `WebFetchTool` (read-only, so headless engines run it without operator approval), `TemplateEngine::import_template_url`, and the `ImageGenTool` provider-returned download URL (remote-influenceable on proxy/relay providers) — validates the target before the first request and re-validates each redirect hop through `kervan-core/src/net_guard.rs`:

- Only `http://` / `https://` without embedded credentials are fetchable.
- The host must not be an IP literal in a forbidden range, and DNS names must resolve exclusively to allowed addresses: "this network" 0/8, loopback, RFC 1918, CGNAT, link-local (including cloud metadata `169.254.169.254`), IPv4 multicast/reserved/benchmarking, IPv6 unique-local/site-local/link-local/multicast/documentation, and IPv4-mapped/compatible IPv6 all fail closed. Transition prefixes that wrap an IPv4 address (6to4 `2002::/16`, NAT64 `64:ff9b::/96`, local-use `64:ff9b:1::/48`) are unwrapped and the inner address classified; Teredo (`2001:0::/32`) is rejected outright. This keeps prompt-injected pages from steering the daemon at localhost services, the LAN, or instance-metadata endpoints.
- Response bodies are streamed under the per-hop byte cap (`Response::chunk` loop with a running cap, plus an up-front `Content-Length` check), with content-encoding disabled per request so a compressed payload cannot decompress past the cap.
- Each hop's connection is pinned to the validated address set (`ClientBuilder::resolve_to_addrs`), so a DNS-rebinding switch between validation and connect cannot route the request into protected ranges. Redirects are followed manually through a single shared loop (`guarded_fetch` in `net_guard`), with one per-hop cap for every outbound consumer; the per-hop transport is injected (`HopTransport`), which keeps the redirect re-validation testable without a network.
- Template names written through `scm_template_create` / `import_template_json` are validated (`create_template`) so the `{name}.json` write cannot escape the templates directory via path fragments.
- Escaping the guard (fetching a localhost service from a local service integration) is a deliberate operator decision; there is no allowlist knob yet, and the failure mode is fail-closed.

### 8. 📦 Team Artifact Deliverables & Persistence Pipeline

To maintain strict permission isolation without preventing autonomous teams from producing deliverables, `TeamExecutor` implements orchestrator-mediated artifact persistence:

**Lean sub-agent context (#141):** team sub-agents receive a lean append system prompt by default — a names-only skill list (`load_skills_for_prompt_lean`, no per-skill descriptions), WITHOUT the ~6.4k-char team-orchestration guidance block (sub-agents are leaf executors and cannot delegate). Selection lives in `executor.rs::select_subagent_append_prompt`; set `teams.lean_subagent_context: false` in `config.json` to restore exact full inheritance of the main agent's prompt.

```
[Agent Completes Turn]
         │
         ▼
[output_file declared?] ── No ──► [Normal Completion]
         │ Yes
         ▼
[extract_artifact_content]
  ├─ Matches target extension with language aliases (md/markdown, html/htm, py, rs, etc.)
  ├─ Tracks fence depth to preserve nested code blocks inside markdown
  └─ Extracts raw HTML/JSON blocks if present
         │
         ▼
[Path Traversal Validation]
  ├─ resolve_and_validate_path (normalizes and checks cwd boundaries)
  └─ Gate: rejects ../ escapes, absolute outside paths, and symlink escapes
         │ Valid
         ▼
[No-Clobber Gate]
  ├─ Path ∈ agent's own FileWrite/FileEdit writes and on-disk content ≠ final message?
  │    └─ Yes ──► skip persistence + ArtifactConflict warning (agent deliverable preserved)
  └─ No ──► continue
         │
         ▼
[Step 1: fs_atomic::write_atomic] ──► Temp file + Atomic Rename (G6 fixed)
         │
         ▼
[Step 2: CatalogEventLog::append_if] ──► Optimistic Compare Check (base_version)
         ├─ Success: Stream advances
         ├─ Unchanged: Hash matches latest event, no event appended
         └─ Conflict: Evaluates conflict_policy (keep_both, reject, supersede)
         │
         ▼
[Step 3: fs_atomic::replace_symlink_atomic] ──► Temp symlink + POSIX rename (G5 fixed)
         │
         ▼
[Step 4: TeamEvent Broadcast] ──► ArtifactSaved / ArtifactConflict / Error over IPC
```

This guarantees that headless sub-agents never require broad mutating permissions or filesystem write privileges to emit clean reports, documentation, or code deliverables, while preventing missing-pointer windows and partial-read anomalies.

---

### 9. 🗂️ Unified Catalog & Provenance Indexer

Kervan provides a centralized, cross-project indexing and cataloging engine (`kervan-core/src/engine/catalog/`). It acts as a single source of truth for tracking assets across five extensible categories: `artifact`, `skill`, `prompt`, `plugin`, and `memory`.

#### Unified Resource Names (URNs)

Every catalog entry is globally addressable via a deterministic URN:

```text
urn:kervan:<category>:<project>:<resource_id>
```

- `category`: The subsystem category (`artifact`, `skill`, `prompt`, `plugin`, `memory`).
- `project`: Project slug detected from git remote/root directory (or `global`).
- `resource_id`: Subsystem-unique resource identifier (e.g., `reviewer-report-html`).

#### Dynamic Versioned Naming & Pointer Management

When sub-agents produce deliverables, `NamingTemplateEngine` resolves versioned deliverable paths to avoid collision and maintain full historical traceability:

- **Versioned Path**: Evaluated from template patterns (e.g. `{project}_{branch}_{short_sha}_{agent}.{ext}`).
- **Pointer (`.latest`)**: Created atomically alongside the versioned asset using `fs_atomic::replace_symlink_atomic`. On Unix systems, relative symlinks are used (`pathdiff::diff_paths`) via temporary symlinks and POSIX atomic `rename`; on Windows or restricted filesystems, atomic copy via `atomic-write-file` is utilized as a transparent fallback.
- **Idempotent Unchanged Fast Path**: When the latest stream event already carries the submitted content hash, the pointer is re-aimed at the **recorded** `payload.versioned_path` (after an in-tree and existence check) instead of a caller-supplied path that may never have been written. The recorded `base_version` must match the caller's expectation, and a failed pointer swap is returned as an error rather than reported as `Unchanged`.
- **Git Provenance**: Automatically captures commit hash, branch name, dirty worktree status, team ID, agent ID, and generator model.

#### Catalog Storage, Optimistic Concurrency & Crash Recovery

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

#### Tooling & IPC

- **`CatalogTool`**: Built-in discovery tool for sub-agents with `is_read_only = true` and `is_concurrency_safe = true`. Supports `search`, `get`, `list`, `status`/`freshness`, `history` (event evolution), and `why` (causal staleness root cause diagnosis) actions. `project: "<slug>"` routes the whole query to that registered project's store; `cross_project: true` fans the query out over every registered project's store and labels each result with its serving project. On `search`, an optional `content_sha256` (hex digest from a CAS deliverables manifest) narrows results to entries whose `content_hash` equals it — the same exact-match find-by-sha contract as the library; a wrong digest or bare prefix returns nothing. A sha-pinned query never rides the hybrid engine (on either the local or the `cross_project` path): the identity lookup must not widen into a fuzzy keyword best-effort.
- **`UnifiedSearchTool`**: Built-in omni-discovery tool with `is_read_only = true` and `is_concurrency_safe = true` (aliases: `unified_search`, `omni_search`). Bridges long-term memory (facts, preferences, architectural ADR decisions, and episodic incidents) and fleet catalog deliverables into a single unified search surface. Executes parallel retrieval (`tokio::join!`), merges and ranks hits by importance/BM25/vector scores, supports faceted filtering (`all`, `memory`, `deliverable`, `decision`, `incident`), records decay recall boosts on local memory hits, and supports cross-project fleet discovery via `ProjectRegistry` without mutating foreign stores. Wired through `unifiedSearch` IPC RPC method, interactive CLI `/find`, and Gateway SDK `/find` command across Telegram, Feishu, WhatsApp, and Web gateways.
- **`ProjectTool`**: Built-in multi-workspace discovery tool with `is_read_only = true` and `is_concurrency_safe = true` for `list` and `get` operations (aliases: `projects`, `workspace`, `ProjectListTool`). Exposes `ProjectRegistry` to autonomous agents so they can discover registered repositories, inspect workspace paths, register new projects, and resolve target project IDs before dispatching cross-project teams via `TeamTool`.
- **`CronTool`**: Built-in periodic scheduling and reminder tool with `is_read_only = true` and `is_concurrency_safe = true` for `list` operations (aliases: `cron`, `schedule`, `reminder`, `ScheduleTool`). Exposes `CronManager` (`~/.kervan/cron.json`) to autonomous agents so they can schedule recurring periodic checks, background maintenance, and future reminders via `list`, `add`, `remove`, and `toggle` operations.
- **`TaskTool`**: Built-in background task management tool with `is_read_only = true` and `is_concurrency_safe = true` for `list` and `status` operations (aliases: `task`, `bg_task`, `background_task`, `BackgroundTaskTool`). Exposes `TaskManager` to autonomous agents so they can launch independent QueryEngines in the background, query state/results, or cooperatively abort tasks, protected by anti-forkbomb guarantees (`resolve_without(&["TaskTool"])`). An optional `on_completion` hook triggers a wake subscription or runs an inline follow-up prompt when the task reaches terminal status. The task registry caps terminal tasks (`Completed`/`Failed`/`Aborted`) at the 20 most recent by completion time — evicting older entries so a long-lived daemon does not accumulate full result texts — and both the `list` operation and the `taskList` IPC endpoint return a result-free projection (`result: null`); the full output stays retrievable per task via `status`/`taskStatus`.
- **`WakeTool`**: Built-in event-driven wake subscription tool with `is_read_only = true` and `is_concurrency_safe = true` for `list`, `get`, and `history` operations (aliases: `wake`, `wakeup`, `event_subscription`, `WakeSubscriptionTool`). Exposes `WakeManager` (`~/.kervan/wake.json`) so agents can register "when event X fires, run this prompt in a fresh session" subscriptions over team/task completions, catalog artifacts, cron finishes, and webhooks; a guardrail stack (per-subscription rate limit, dedup window, quiet hours, daemon-wide concurrency cap, per-wake budget) bounds wake storms, and every fire or skip lands in a capped history surfaced by the `history` operation alongside lifetime fired/skipped totals (see [EVENT-WAKEUPS.md](EVENT-WAKEUPS.md)). Completion hooks (`on_completion` on `TaskTool` starts and `TeamTool` dispatches, stashed as the `wake_completion_hook` metadata key) resolve through `wake::dispatch_completion_hook`: an exact subscription name triggers only that subscription, any other text runs as an inline follow-up session seeded with the task output / team outcome. The chained fix-loop envelope (#1101) is taught in the Task/Wake/Cron/Team/Todo prompts and pinned against its constants by `prompt_teaching_tests.rs` (#1103): results travel as deliverable files because the follow-up snippet is capped at `FOLLOWUP_SNIPPET_CHARS` (2 000 chars — a pointer, not the payload); wake subscriptions inherit a 60 s default rate limit (`min_interval_secs: 0` disables, dedup by summary hash when `dedup_window_secs` is set) and history/`last_result` truncate to 500 chars; cron prompts chain by starting a Task with `on_completion`; team `Skipped` is terminal with `skip_reason` in metadata; loops stop at a declared max-rounds budget. Visibility: cron/task/team-skip/wake-skip lifecycles emit feed events (#1104), and headless turns carry `origin` in telemetry (#1106).
- **IPC JSON-RPC**: `catalogList`, `catalogGet`, `catalogQuery`, `catalogFreshness`, `catalogWatch`, `catalogCheckpoint`, `catalogHistory`, `catalogWhy`, and `unifiedSearch` endpoints wired into `kervan-core` daemon; `catalog/event` notification streams committed events.
- **Gateway SDK & Slash Commands**: TypeScript cursor helper (`ts-ipc/gateway/catalogWatch.ts`) and cross-platform `/catalog [list|status|inspect|search|history|why|decisions]` slash commands with formatted cards and causal badges across Telegram, Feishu, WhatsApp, and Web gateways.
- **CLI Commands**: `kervan-team catalog list`, `kervan-team catalog inspect <urn|path>`, `kervan-team catalog status <urn|path>`, `kervan-team catalog history <urn|path>`, `kervan-team catalog why <urn|path>`, and `kervan-team catalog tail [--from N] [--follow] [--limit L]` with live daemon streaming and offline SQLite WAL fallback.

#### Freshness Engine & Staleness Detection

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

#### Reactive Freshness Projection (Red-Green & Salsa Early Cutoff)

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

#### Ecosystem Layers & Lifecycle Tooling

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

#### Causality Graph & Time-Travel Replay (W3C PROV & Deterministic Folds)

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
   - **Federated Coordinator (`FederatedCatalog`)**: Resolves workspace projects registered in `~/.kervan/projects.json` by slug, ID, or directory basename. Maintains a cache of per-workspace `CatalogStore` instances and auto-refreshes state from disk.
   - **Zero-Mutation Read-Only Isolation (`CatalogStore::open_read_only`)**: External workspace catalogs are accessed exclusively via `SQLITE_OPEN_READ_ONLY`, preventing unintended schema mutations, WAL write-locks, or file system modifications in foreign repositories. All mutator APIs (`insert`, `remove`, `invalidate`) guard with actionable fail-fast errors, while `compact` and `invalidate_recursive` safely no-op.
   - **Uninitialized Workspace Detection**: Workspaces lacking `.kervan/catalog-events.db` and `catalog.jsonl` are detected early with actionable `CatalogError::NotFound` guidance and reported gracefully as uninitialized in `fleet_status` without low-level SQLite failures.
   - **Cross-Project Causality Stitching (`stitch_cross_project_why`)**: Diagnostic `why` queries detect cross-project dependencies (`dependencies` metadata and `WasDerivedFrom` edges), query the upstream project catalog, and stitch upstream causal steps and root causes into the downstream explanation.
   - **Upstream Freshness & Content Hash Verification**: Downstream deliverable freshness verification (`check_freshness`) validates upstream deliverable status and compares recorded input hashes (`input_hashes`), reporting `Stale(UpstreamModified)` upon upstream modifications.
   - **Pre-Flight Deliverable Gates (`TeamTool`)**: Supports `required_deliverables: ["urn:..."]` on team and sub-agent task definitions, validating prerequisite deliverables for presence and freshness before execution and failing fast with actionable errors.
   - **Federated Query Fan-Out (`query_all` / `find_by_path_across`)**: `CatalogTool(cross_project: true)` enumerates every registered project's store (skipping workspaces without a catalog) without per-store limits, merges the entries in a single newest-first pass (duplicate URNs keep their newest occurrence), applies the requested limit after the merge, and labels each result with its serving project slug. `project: "<slug>"` takes precedence over `cross_project` when both are given. Path-based `get`/`status`/`history`/`why` resolve the owning store and evaluate freshness against the owning project's workspace root.
   - **Target-Rooted Dispatch Catalogs**: A team dispatched via `TeamTool(project: "<slug>")` runs with a writable `CatalogStore` rooted at `<target>/.kervan/` (opened on demand, joined to the fleet bus and federation), so deliverables are cataloged in the project they belong to instead of the dispatching workspace's store. The dispatch store is stamped with the target's registry slug and deliverable URNs are minted from that stamped slug, so cross-project URN lookups resolve back to the target store. Same-workspace dispatches keep the daemon's own store; the `required_deliverables` and `if_stale` gates consult the same target-rooted store the executor writes to.
   - **Fleet Status Matrix & CLI Tooling (`kervan-team catalog fleet`)**: CLI command `kervan-team catalog fleet [--json]` and daemon IPC method `catalogFleetStatus` aggregate total deliverables, fresh counts, and stale counts across all fleet workspaces, plus the sha-deduped `total_logical_artifacts` fleet-fold total. Flags fail closed (a typo'd `--jsn` is rejected instead of silently running text mode), and `catalog status` rejects extra positional arguments.
   - **Fleet Tier Gate (#208 W6)**: Artifact-level fleet exposure consumes the mesh trust-tier model — no parallel ACL. Entries stamped `metadata.min_viewer_tier` (a `TrustTier` name, e.g. `"director"`) stay absent from lower-tier viewers' fleet results: the stamp rides the registration event (`min_viewer_tier` field) and the catalog search item (`UnifiedSearchResultItem.min_viewer_tier`), and `FederatedSearchHandler::answer_request` runs the gate UNCONDITIONALLY on every item — stamped items whose gate outranks the requesting peer's pinned `trust_tier` are dropped, compared through the same `TrustTier::rank` ordering the mailbox delivery gate enforces, the quarantined `Untrusted` tier sees nothing stamp-or-not, and malformed stamps (including present-but-non-string values, which are stringified rather than dropped at extraction) fail closed. Unstamped entries remain visible-with-origin to every paired peer (Phase-1 default). The stamp has a doctrine-aligned producer: accepting a `context_handoff` or `decision_request` mailbox envelope referencing a locally-held artifact (`ref_artifact_urn`) stamps that artifact with the message class's own delivery tier via the catalog-backed `ArtifactVersionResolver` — stamping is hide-only (it can never widen exposure) and skips read-only/foreign stores.
   - **Fleet Visibility Opt-Out (#208 W7)**: `catalog.fleet_visibility = "origin-tagged" (default) | "local-only"` (documented in [CONFIGURATION.md](CONFIGURATION.md)). A `local-only` workspace never publishes entries onto the `FleetEventBus` (hence never onto the mesh bridge), is skipped by `query_all` fan-out and `aggregate_fleet_status`, and is skipped by omni-search cross-project federation — including the deliverable scan that serves remote peers (`UnifiedSearchTool::local_federated_results` drops the local workspace's hits when its store is local-only). Its entries remain node-local. The project-local override accepts only `"local-only"` — an untrusted repo config can hide a workspace, never widen exposure — and is resolved for EVERY workspace: the daemon's active workspace at startup, and each foreign workspace when its store is opened read-only (`config::workspace_fleet_visibility_override`), so a repo's opt-out follows its entries wherever they would be served from.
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

#### Multi-Agent DAG Scheduler (`petgraph::StableDiGraph`)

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

#### Ephemeral Git Worktree Team Workspaces (Physical Cartridge Isolation & Atomic Merges)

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

### 10. 🔄 Dynamic Configuration Hot-Reload & Runtime Mutation Engine

Kervan allows updating models, operational knobs, tool caps, and permissions without restarting the daemon process or disconnecting gateways (`telegram`, `feishu`, `whatsapp`, `web`):

1. **Thread-Safe Live Atomics (`config.rs`)**:
   - `TOOL_OUTPUT_THRESHOLD`, `BASH_MAX_TIMEOUT_MS`, and `MAX_PARALLEL_TOOLS` are backed by process-global `AtomicUsize` and `AtomicU64` atomics.
   - Mutated values update atomically and are immediately observed across in-flight and future tool calls via `set_tool_output_threshold()`, `set_bash_max_timeout_ms()`, and `set_max_parallel_tools()`.

2. **Non-Blocking Reader-Writer Lock (`SharedState.kervan_config`)**:
   - `SharedState.kervan_config` is wrapped in `Arc<std::sync::RwLock<KervanConfig>>`.
   - Access is mediated through `shared.config()`, which acquires a short-lived read lock, clones the configuration struct, and immediately drops the lock. No lock guard is ever held across async `.await` points or file I/O operations, strictly enforcing Kervan's concurrency invariants.
   - Dynamic reload syncs the shared `PermissionManager` in-place (`pm.set_context(perms)`) and updates `MemoryStore` decay parameters without replacing the shared `Arc` pointers held by active team engines or sub-agents.

3. **JSON-RPC IPC Mutation & Hot-Reload (`config.reload` / `config.set`)**:
   - `config.reload`: Re-reads the daemon's **startup config path** — `--config` > `KERVAN_CONFIG_PATH` > state root, carried in `SharedState.config_path` and reported pre-handshake as `health.config_path` — validates JSON syntax, updates atomics and in-memory caches, and broadcasts a `config/reloaded` notification. Non-reloadable fields (e.g. `wake.webhook_bind`, `openai_base_url`) are ignored and reported in `non_reloadable_ignored`. It never re-resolves a fresh default that could diverge from the running daemon (#942).
   - `config.set`: Atomically modifies a configuration key via dotted-path notation (`apply_json_path`) in that same `SharedState.config_path`, persists to disk via atomic temp file swap (`.json.tmp` rename with `0600` permissions), and updates in-memory atomics. `trust.add`/`trust.revoke` and `telemetry.setEnabled` use the same path (#942).
   - **Security Guarantees**: Secret keys (`api_key`, `token`, `secret`, `password`) are strictly forbidden from modification over IPC (`ConfigMutationError::SecretNotAllowed`). Privileged configuration keys (`permissions.*`, `network.*`, `wake.webhook_bind`, `teams.tool_permissions`, `teams.auto_grant_worktree_root`) fail closed unless an explicit `confirm: true` (or `--confirm`) flag is passed. All response envelopes mask secret values.

---

### 11. 📦 TypeScript Unified Config SDK & Gateway Consolidation (`kervan-ipc/config`)

To eliminate duplicated configuration loaders across TypeScript client surfaces, `ts-ipc/config.ts` establishes a Single Source of Truth (SSOT):

1. **Schema & Model Parity**:
   - Mirrors `kervan_core::config::KervanConfig` models into strongly-typed TypeScript interfaces (`KervanConfig`, `ModelProfile`, `TelegramConfig`, `FeishuConfig`, `WhatsAppConfig`, `WebConfig`, `WakeConfig`, `TeamsConfig`, `CatalogConfig`, `MemoryDecayConfig`, `NetworkConfig`).
2. **Standard Path Resolution**:
   - Unifies path precedence across Rust and TypeScript: `customPath` > `KERVAN_CONFIG_PATH` > `KERVAN_HOME/config.json` > `~/.kervan/config.json`. The env handling never diverges (issue #181): every TypeScript surface reads the home through the shared `kervanHomeOpt()` helper (trimmed, blank = unset, `null` = no root), the web data channel, the CLI's `/telegram` launcher, the `/voice` model resolution and the telegram + feishu + WhatsApp gateways' pid/log paths (and WhatsApp's credential directory, adopted by move from a pre-#705 real-home location) included, and the Rust `config_path` applies the same trim to both `KERVAN_HOME` and `KERVAN_CONFIG_PATH` — a whitespace-padded value resolves to the same root everywhere instead of forking a second one.
   - **One state-root resolver (#669)**: `kervan_core::brand_home` is the only place that answers "where does kervan keep its per-user state?" — `KERVAN_HOME` when set (trimmed, blank = unset), else `$HOME_DIR_NAME` under `HOME`/`USERPROFILE` (each also trimmed, blank = unset), else **nothing**. It exposes four shapes, one per caller kind: `home_opt() -> Option<PathBuf>` for callers that can express "no root"; `state_dir(name) -> Option<PathBuf>` for directory-valued stores (sessions, workspace, skills, templates, fixtures, events, mesh sandbox); `state_path(file)` returning the **empty-`PathBuf` sentinel** for constructors whose signature forces a `PathBuf` (they read nothing and their writes fail, instead of inventing a location); and `user_home_opt()` for the _real_ user home, ignoring `KERVAN_HOME`, which guards (`$HOME/.ssh` stays the operator's tree however kervan is relocated) and `~` expansion genuinely mean. There is deliberately **no eager `PathBuf` variant**: a `PathBuf` shape has to invent something for "no root", and every invention (`.`, `/tmp`) is the bug. Two rules follow from the sentinel: never `join` a name onto a `state_path` result (that is why directory callers take `state_dir`), and every consumer of a coalesced `None` must refuse — the session-persistence layer rejects the empty directory, the template engine refuses to save, the fixture loop keeps no run state, and the mesh worktree sandbox fails to create. Every resolver is a read: nothing creates a directory, a file or an env var at resolution time, so seeding decisions stay with the caller that can refuse. The pre-#669 fallbacks — `/tmp/.kervan` and a cwd-relative `./.kervan` — are gone: both handed any local process a writable directory it could pre-create with symlinks, and each reader resolved it differently. Tests that mutate `KERVAN_HOME`/`HOME`/`USERPROFILE` take one crate-wide lock (`brand_home::test_env::HomeEnv`), which saves, installs and restores all three on drop — including on panic — so `cargo test`'s parallel threads cannot interleave two home swaps.
3. **Atomic Persistence & File Security**:
   - `saveConfig()` writes via a PID-and-timestamp-tagged `.tmp` file and performs an atomic rename, strictly enforcing `0600` file permissions on POSIX platforms.
4. **Credential Resolution & Secret Masking**:
   - `resolveApiKey()` mirrors the daemon's resolution hierarchy: profile key > top-level config key > provider-specific environment variables (`OPENAI_API_KEY`, `ANTHROPIC_API_KEY`).
   - `maskSecretValues()` recursively traverses configuration trees and redacts secrets, tokens, passwords, and API keys. It is single-sourced in `ts-ipc/mask.ts` (#465) — the same shared mask serves onboard, `/model` and the `/config set` response — and reveals at most 4 characters (2 per side), only for values >= 12 chars, never short-circuits on the mask marker, and also masks by value shape (provider keys, JWTs, chat bot tokens, long hex, URLs with embedded credentials) rather than only by property name.
5. **Gateway & Tool Consolidation**:
   - `ts-ipc/cli.ts`, `gateways/telegram`, `gateways/feishu`, `gateways/whatsapp`, and `gateways/web` consume the shared SDK, ensuring coherent defaults, error handling, and permission semantics.
   - **Unified slash-command surface (#598)**: all four chat gateways dispatch shared commands through `GatewayCommandBridge` with a per-channel `ChannelFormatter` (plain/markdown/WhatsApp text/Telegram HTML). Telegram's registry is derived from `CANONICAL_COMMAND_REGISTRY` (with only explicit usage-hint overrides), so it now exposes `/wake`, `/project`, `/home`, `/back`, `/tasks`, `/task_stop`, `/find`, `/mesh`, `/team`, `/catalog`, `/session`, `/sessions`, `/config`, and `/trust` alongside the CLI. A registry-parity test fails on drift. Telegram keeps only transport-bound handlers local (chat-bound `/start`/`/status`, document `/export`, process `/quit`, `/help`); daemon connect/retry uses `DaemonConnector.initParamsOverride` for `KERVAN_TELEGRAM_CWD`/`KERVAN_TELEGRAM_SESSION` instead of a forked loop. Bridge output is sent as Telegram HTML with a plain-text fallback if a message split breaks a tag.
   - **One tokenizer, one `@bot` strip (#1307)**: feishu and whatsapp no longer carry a local `split(/\s+/)`/`formatHelp` copy — `handleGateway` tokenizes via the shared `tokenizeArgs` (quote- and backslash-aware, escaped-space handling included) and both surfaces render `/help` through `renderHelp(COMMAND_REGISTRY, surfaceFormatter)` (feishu markdown, whatsapp WhatsApp text), so `/gateway` shows up in the same ungrouped tail as every canonical command. The shared `parseCommand` strips a trailing `@[a-z0-9_]+` bot suffix anchored at the end of the command token (`/model@kervan_bot` → `/model`); telegram delegates to it plainly — a local pre-strip with weaker anchoring would diverge from that parity (dash/dot suffixes stay part of the command name, only the trailing anchored segment is removed), pinned against Rust `parse_command` in `kervan-web/tests/command_parity.rs`. Telegram additionally ignores any `@suffix`-addressed command when its own bot username is unknown (`isCommandForOtherBot` fails closed, #1331), while unsuffixed commands keep working in that state.
   - **Strict positive-int prompts + EOF refusal (#1308, #1311 N2)**: `--context-window` (flag and prompt) parses only via the shared `parsePositiveInt` — decimal digits, safe integer, `>= 1`; `1e6`, `100.0`, `+5`, `0`, and overflow are rejected (the flag fails with an `{error}`, the prompt re-asks with a warning). The interactive `question()` rejects on stdin EOF instead of hanging: the readline callback never fires on a closed stream, so `question` hooks the stream `end` (and rejects synchronously if the input is already ended), which also bounds every re-prompt loop (context window, yes/no, provider menu, model) over piped or exhausted stdin.
6. **Web Gateway Browser-Surface Hardening (`gateways/web`)**:

   > **Cutover note (#1235):** the `src/*.ts` modules named in this historical
   > list were the retired Node/TS server. Their behaviour now lives in the
   > Rust `kervan-web` modules of the same concern (`rpc_allowlist.rs`,
   > `rpc_params.rs`, `security_headers.rs`, `static_serve.rs`, `ws_reject.rs`,
   > `ws_gateway.rs`, `shutdown.rs`, …). Since the #1239 cutover the served
   > frontend is the built `ui/dist` SolidJS bundle and the legacy `public/`
   > tree (plus `check-static-js.mjs` and its gateway test suite) is deleted;
   > browser behaviour is covered by the `ui/` Vitest suites and the
   > Playwright smoke/a11y suite (`ui/e2e/`). The black-box suite
   > (`kervan-web/tests/blackbox_conformance.rs`) pins the browser-visible
   > contract against the compiled binary over a hermetic fixture dir.
   - **RPC passthrough allowlist** (`src/rpcAllowlist.ts`): the WS `rpc` action forwards only the exact method set the frontend sends (panel reads/writes, tab plumbing, catalog/team graph) — `config.set` / `config.reload` / `trust.*` / permission internals are rejected before they reach the daemon, matching the mailbox action's fail-closed whitelist shape.
   - **RPC param schemas** (`src/rpcParams.ts`, #468): every allowlisted method carries a per-method parameter schema; params are REBUILT key-by-key before forwarding — unknown keys are dropped, required strings are enforced, optional numbers are type-checked and clamped, and malformed params are rejected at the gateway rather than reaching the daemon. `cronAdd` deliberately omits the daemon-optional `cwd` so a forged schedule stays pinned to the session's own directory. (Param validation surfaced a latent frontend bug: the Tasks panel used to send `taskStop {id}` where the daemon expects `{task_id}` — the Stop button had never worked.)
   - **Gateway-derived permission rules** (`src/permissionGate.ts`, #468): the browser supplies only `{tool_use_id, decision}` on the `permission` action. `allow_always` is honored only for a tool_use_id the daemon itself asked about (tracked from `permission_request` stream events, capped FIFO per connection) and the durable rule is derived from that pending ask's tool name — strict identifier shape, no wildcard/rule syntax — never from client input; any client-supplied rule is ignored outright.
   - **Data-channel artifact allowlist** (`src/dataChannel.ts`, #467): the SmartUI live-binding channel serves exactly `events/live.jsonl` + `events/live.1.jsonl` (root-relative POSIX paths) and refuses everything else under the data root — deny by default, so the config file (which holds this gateway's own bearer token), memory, trajectory/session logs, service logs, mailbox stores and mesh state are unreachable even though they live under `KERVAN_HOME`. Root containment + symlink/realpath checks still run first. Watches are bounded: one OS watcher per parent directory shared by every bound file, capped at 64 bound files per connection (`MAX_DATA_WATCHES_PER_CONNECTION`) with a clear refusal past the cap.
   - **Sanitized markdown** (`public/app.js` `renderMarkdown`): assistant text is model-controlled and downstream of fetched web content, so every `marked.parse` result passes DOMPurify before any `innerHTML` assignment; if the sanitizer fails to load, rendering degrades to escaped plain text. `esc()` coerces nullish inputs (`String(s ?? "")`), and search highlighting (`highlightEscaped`) matches on raw text before escaping each slice separately so HTML entities like `&amp;` are never split (#769). The image modal provides a close button, capture-phase Escape dismissal, and focus restoration.
   - **Strict mermaid + sanitized diagram sinks** (`public/app.js`, `public/themes.js`, `public/vendor-loader.js`, #468, #715): mermaid initializes at `securityLevel: "strict"` at BOTH sites — `themes.js` is the effective one, and `vendor-loader.js` carries the guarded fallback that used to sit inline in `app.js`, re-applying the theme once the lazily fetched bundle arrives (strict re-enables mermaid's internal sanitizer and disables HTML labels / clickable constructs); both render paths in `app.js` (markdown code blocks and the graph panel) await the bundle before `render()`, and every rendered-SVG innerHTML sink routes through `sanitizeDiagramSvg` — DOMPurify's SVG profile when present, and it fails closed: DOMPurify's SVG profile is the only scrub, and when the sanitizer bundle is absent the caller keeps the diagram source as text instead of injecting SVG nothing verified. The string-regex scrub that used to run alongside it was deleted deliberately - a script end tag carrying an attribute slips an end-tag pattern, an event handler split across a chunk boundary is not tag-shaped, and removing one `on...=` attribute can re-form another (CodeQL `js/bad-tag-filter`, `js/incomplete-multi-character-sanitization`). Gateway text rendering follows the same rule: `stripHtmlTags` in `ts-ipc/gateway/formatters/htmlText.ts` removes every tag with a character scan, and `decodeHtmlEntities` decodes each entity exactly once so a decoded `&` is never re-read as the start of another entity (CodeQL `js/double-escaping`).
   - **Client scope gate, and two latent `ReferenceError`s** (`eslint.config.js`, `public/app.js`, `src/staticScope.test.ts`, #734): the hand-written client bundle is a classic script and nothing checked its identifiers — `tsc` skips plain JS, and `scripts/check-static-js.mjs` only **parses** each file (`new Function(src)`), which is blind to scope. So a `const` declared inside an `if` and read after it (the reconnect reconcile's `wasRunning`, #722) passed the syntax check, the typecheck and a suite of source-text assertions, and then threw on the one `tab_init` branch a long turn actually takes: `reconcileTurnAction` returns `busy: true, reset: false` when the daemon still reports the turn as running (a reattach), so the declaration never ran while the restore's `busy` arm still read it — the handler died there, before `setBusy`, the session-info refresh, `loadProjects` and the token query, which is a tab that reconnects and then looks frozen. The `✗ Turn ended while reconnecting` row is a _separate_, honest path: the settle branches return `busy: false, reset: true`, the ternary's `busy` arm short-circuits and the undeclared name is never evaluated, so that row is the daemon's verdict and not this bug's symptom — an operator reporting it is reporting a turn that really did end while the tab was detached. `no-undef` is now enabled for `gateways/web/public/**/*.js`, with vendor excluded (3.3 MB of third-party bundle, not ours to lint); the rule found two more of the same shape: the `WasGeneratedBy` branch of the lineage graph rendered `lbl`, a name only its sibling branches declare, so a generated-by edge threw instead of drawing, and the panel actions called `panelMcpRefresh`/`panelTaskStop` as bare identifiers — they resolved only because a classic script's globals leak through `window`, and threw outright when `panels.js` had not loaded, so they go through `window.x?.()` now. `src/staticScope.test.ts` runs the gate over a named file list (a new bundle gains coverage by being written down) and asserts the config still declares the rule, so neither the gate nor the rule can disappear quietly.
   - **Vendored third-party assets** (`public/vendor/`, #468, #715): marked, highlight.js (+ stylesheets), mermaid, DOMPurify and html2pdf are committed byte-identical to the previously CDN-pinned builds (each file's sha384 matched the SRI integrity attribute it replaced) and loaded from `'self'`; upgrading means replacing the vendor file. Only the bundles every render needs — marked, highlight.js, DOMPurify — are eager: mermaid (3.34 MB) and html2pdf (0.91 MB) are fetched by `public/vendor-loader.js` on first use, which took the first load from 4.66 MB to 0.16 MB gzipped. Both files remain same-origin, so the CSP is unchanged. The page keeps `<meta name="referrer" content="no-referrer">` so the `/?token=...` entry URL never leaks in Referer headers.
   - **Static delivery** (`src/staticAssets.ts`, `src/assetCache.ts`, `src/staticServe.ts`, #715): responses carry a weak `ETag` over size + content digest, `Cache-Control: no-cache` and `Vary: Accept-Encoding`, so a reload revalidates into an empty 304 instead of re-downloading the bundle set; `no-cache` rather than `max-age` because asset filenames carry no content hash, so a long-lived copy would pin a stale `app.js` after an upgrade. gzip is negotiated per RFC 9110 (an explicit `gzip;q=0` beats a `*` wildcard) and produced asynchronously once per file version, keyed on `(mtimeMs, size)` and byte-capped — a rewrite that preserves both size and mtime is invisible until restart, which is the stated trade for not re-hashing 3.3 MB per request. Path containment is lexical against the resolved public root with an explicit separator (`public-evil` cannot pass).
   - **Outbound transport guards** (`src/wsTransport.ts`, #715): `hardenSocket` installs both invariants once per upgraded socket, so no `ws.send` call site can bypass them. Frames are refused once a client has more than 8 MiB queued and the socket is closed with 1013 — closing, not dropping, because a silently dropped delta is a corrupt transcript with no signal to anyone, while a close is visible and re-syncable via `init`. A 30 s ping/pong sweep terminates a socket after two consecutive unanswered pings (~90 s of grace), because a half-open socket looks `OPEN` forever and would pin one of the 32 client slots. The browser reconnects with a capped, jittered backoff (`public/reconnect.js`) and hands the decision back to the operator once the budget is spent.
   - **Terminal refusals vs. transient drops** (`src/wsReject.ts`, `src/rejectionLog.ts`, `public/reconnect.js`, `public/reconnectControl.js`, `public/closeCodes.js`, `public/entryAuth.js`, #779, #781): a gateway refusal that happens inside the connection handler arrives at the browser _after_ the handshake, so `onopen` fires and the socket then dies — and `onopen` is exactly where the retry budget resets. A bare `ws.close()` therefore made a permanent refusal indistinguishable from a transient drop: the client re-zeroed its counter on every attempt, the 8-attempt exponential plan never exhausted, and a tab whose workspace had been deleted re-requested it at base delay indefinitely (measured: 18,755 refused upgrades in 16.7 h for one `/tmp` directory, ~2,400 journal lines/hour, while the status bar read "Reconnecting…"). The rule is now explicit: a refusal the **operator** can fix but the **client** cannot carries an application close code, and a refusal that outlasts its cause by itself (the daemon restarting, a socket the heartbeat gave up on) stays bare and keeps the bounded backoff. Five closes are classified, and four of them are refusals — `4403` workspace unusable (also used for a trust card the gateway cannot validate — its path is outside the roots, or it no longer resolves), `4401` client-supplied session id, `4404` trust denied in the card, `4405` daemon too old to issue a client id — each produced by one `refuse()` helper that sends the `{type:"error"}` frame _before_ closing, so "what happened" and "can it be retried" travel together; the trust-deny path sends only the code, because its `trustDenied` frame already explained it. `4403` spans two causes that are distinguished both in the `{type:"error"}` frame (which names the gateway's effective allowed roots — the one list the running process resolved at startup, so "which roots?" is answered in the browser where the refusal lands, #952) and in the close reason (`workspace-not-allowed:missing` vs `workspace-not-allowed:outside-roots` vs `workspace-not-allowed:trust-card`), so `public/closeCodes.js` renders cause-specific `byReason` labels and hints ("Recreate or restore the folder" vs "Allow its root via KERVAN_WEB_ALLOWED_ROOTS or web.allowed_roots") instead of telling an operator to recreate an existing directory (#784, #937). A `workspace-not-allowed*` reason the table has no row for — the bare pre-#937 reason a half-upgraded gateway sends (#952) — falls to the outside-roots entry too: only `:missing` may ever say "recreate the folder". The half-upgrade itself is detected at the source: the gateway logs its build identity beside the allowed roots at startup, warns when any `src/` module postdates the running process — and, since #1297, when the deployed executable or a UI-bundle file was replaced after boot (the only signals an install has; the boot line names the watched roots and their resolved/absent state) — and keeps re-checking every 60 s while it runs — an update landing mid-run changes the newer-module set and is named within one interval, warned once per change rather than once per tick (`src/buildIdentity.ts`, #952; the startup check alone could only ever see an update that landed between spawn and boot), and both installers print a matching restart notice (best-effort process detection, unconditional print when detection is unreliable). `web.allowed_roots` is registered as a privileged global-only config key (`config_keys.rs`), and the installed `kervan-web` launchers set `KERVAN_WEB_DEFAULT_ROOTS` (`$HOME` / `%USERPROFILE%`) so `--allowed-roots` > `KERVAN_WEB_ALLOWED_ROOTS` > `web.allowed_roots` > launcher default > gateway cwd (#936). The fifth close is not a refusal: `/quit` ends the socket with a plain `1000`, which a browser also reports when a proxy hangs up or a page is put away, so the client gates that code on the reason — `CLOSE_QUIT` and `QUIT_REASON` live in `wsReject.ts` so `public/closeCodes.js` can be asserted against the very string `src/commands.ts` sends (#783); a bare `1000` stays transient and still retries. The client classifies on the code — and, for `1000`, on the reason — and a terminal close parks the tab instead of scheduling a retry: the code, the reason it was parked by, and the entry's own remediation become a row in that tab's own transcript (the remediation is each table entry's `hint`, so a caveat meant for a workspace that is gone — "close the tab if it is gone for good" — is not inherited by a `/quit` row), and a real `<button>` beside the status line becomes the retry control (one control, one binding: re-arming releases the previous one — restoring the line's previous text, so a released control never leaves "click to retry" over a dead binding — and every arming site names its tab, so another tab reconnecting cannot disarm it; the button rather than `role="button"` on the bar, because `button` makes its children presentational and the `role="status"` line lives inside it). Parking also releases what a dead socket can no longer serve: a running turn's `aria-busy` (which would mute the very row that explains the park) and its turn state, since a reconnect re-derives busy from `init` — and the buttons of any permission or trust card on screen, whose decision belongs to the socket that just closed (they are disabled rather than left inert-looking, and a re-ask replaces the card). The composer stays usable on purpose: a submit in a parked tab answers with a row and a status line saying to press Retry, because an Enter that vanishes is the failure this whole path exists to remove. The parked tab is left out of `localStorage` — with its transcript and its draft, which is the cost of not resurrecting a refused workspace on reload — and `reviveIfDead` refuses to re-open it on a tab switch, so only the operator's action clears the park. The code table moved to `public/closeCodes.js` (pure data plus three lookups, the same split that produced `entryAuth.js`, so `reconnect.js` keeps room under the 300-line cap) and `reconnect.js` never treats a missing bundle as "nothing is terminal" — that failure mode is #779 itself. `wsReject.test.ts` compares that table's codes with the server's constants and, for `1000`, the reason strings; `reconnect.test.ts` enumerates the server's `CLOSE_*` exports and asserts the client classifies each one as terminal _on its behaviour_ (`CLOSE_QUIT` only with its reason, which is asserted in both directions — the code alone and the code with any other reason stay transient): two halves disagreeing about what a refusal means is the entire bug, and a regex over a bundle's bytes cannot see a client that stopped classifying. The rejection log (`src/rejectionLog.ts`) names the offending value on every line — "a workspace was refused" without the path is unactionable — sanitizes it to printable ASCII first, since `?cwd=` is client-controlled and a raw newline would forge a journal line, and collapses a storm to one line per value per minute with the suppressed count folded into the next line; its key map is capped (64 values, expired entries swept first, so a long-lived gateway cannot permanently lose per-key detail) with a stated long-run rate of `maxKeys + 1` lines/minute. The client half of the credential story moved to `public/entryAuth.js` (address-bar scrub, re-authentication) so `reconnect.js` stays inside the 300-line file cap; `src/staticScope.test.ts` asserts both bundles are in the linted set; the load order is asserted by the page harness, which inlines `index.html` in declaration order and would fail every park test on a reorder, and `src/halfDeploy.test.ts` withholds `closeCodes.js` and requires the page to keep its reconnect policy while naming the missing bundle. A missing bundle degrades _announced_, never fatally: `reconnect.js` falls back to treating every close as terminal and says so, because throwing there would delete parking, retrying and `reviveIfDead` and leave a page reading "Connected" over a dead socket. The client half is three bundles, one responsibility each: `closeCodes.js` is the code table, `reconnect.js` decides _whether_ a park offers a retry, and `reconnectControl.js` (#781) owns the one control that appears when it does — `offer`/`release`, create-and-bind, replaced-not-stacked, released before `onRetry` runs. The seam is there because every bug the #779 review rounds found lived in the control half, and because the park's retry affordance now has a second surface in the transcript row (#782): on a phone the sidebar is off-canvas and `visibility:hidden`, so the status-bar button is neither visible nor focusable and the park row is the only control the operator can reach. `offer` takes the row the park wrote (kept on the tab so a later `activateTab` can arm it too) and puts a real `<button class="msg-retry">` there; both surfaces share one `disarm` closure, so one click spends both and re-arming replaces both — "exactly one control is live" is enforced in one place rather than inlined into a file at its length ratchet. CSS hides the row button above the breakpoint and keeps the status-bar twin for wide layouts, so one control is visible per viewport. `src/reconnectControl.test.ts` loads that bundle alone, with no policy on the page, and asserts the two surfaces share the one-shot binding. `src/parkedTab.test.ts` drives the real page (jsdom, fake sockets that complete the handshake and are then closed with a code and, when the close has one, a reason) and clicks the row button instead of reading `app.js` as text — the round that preceded it found a shipped regression (`app.js` repainting "Connected" over a parked tab's control whenever the `__home__` tab reconnected) that every source-text assertion had passed.

   - **Graceful shutdown and a testable connection seam** (`src/gracefulShutdown.ts`, `src/server.ts`, #786, #787): web was the only gateway without a SIGTERM/SIGINT handler, so a deliberate systemd stop dropped sockets with a bare 1006 and the unit was recorded as `Failed with result 'exit-code'`. The signal now stops the HTTP listener and WS upgrades, closes every live socket with **1012** ("service restart") — a code the browser's `closeCodes.js` classifies as transient on its own, so the tab reconnects instead of parking — closes the HTTP server, and exits 0 once the sockets drain; a 5-second hard timer forces exit 0 so one stuck socket cannot outlive systemd's timeout. Shutdown deliberately does NOT tear down the per-connection IPC clients: a turn may still be in flight and disconnecting its writer would race the daemon's submitter lock; the sockets' own close handlers own that teardown (with the detached-observer cap) and a reconnect re-derives busy/outcome from `init` plus `session.info` (#651/#741). The whole `wss.on("connection")` body is now the exported `createConnectionHandler(deps)` seam, with the logger, rejection log, workspace roots, daemon socket, session-turn registry, IPC factory and control-channel attacher injected; `main()` is a thin wiring call. `connectionHandler.test.ts` drives that seam through a real `ws` connection and the real upgrade gate with a fake IPC client, asserting the browser-visible close code/reason, error frame and journal line for each post-handshake refusal (gone cwd, outside-root cwd, stray session id, daemon without `client_id`, trust-card Deny) and the admitted path's clean `init`. `gracefulShutdown.test.ts` drives both signals and the forced-exit path with injected timers and `process.exit`, and checks the shipped client bundle classifies the restart close as transient — no source-text assertions.
   - **Staleness watch loop is a detached OS thread, not a blocking-pool task** (`kervan-web/src/staleness_loop.rs`, `identity.rs`, `staleness_watch.rs`, #1319, #1329): the 60 s half-upgrade re-check walks `src/`, the deployed executable and the UI bundle with depth/entry caps, and the periodic walk runs on a dedicated detached `std::thread` rather than `tokio::task::spawn_blocking` — dropping a Tokio runtime joins every blocking-pool task, so one walk wedged on an unresponsive NFS/FUSE mount would hold process exit past the 5 s drain cap, while a detached OS thread is simply abandoned on exit. Shutdown sets a shared `StopSignal` (atomic flag + condvar wakeup, one wakeup per interval rather than a polling slice) from the signal task _and_ deterministically after the drain returns, since a spawned setter task may never be polled before runtime drop; the bounded walks poll the flag at entry and per directory entry, so a cancelled walk of even an empty or absent tree reports "incomplete" (`None`) — never "nothing newer" — and leaves the debounce signature untouched. The one synchronous boot-time check before the listener binds stays inline; only the periodic loop is cancellable.
   - **Security response headers** (`src/securityHeaders.ts`): static responses carry a strictly self-scoped CSP (`script-src 'self'`, no third-party origin anywhere — a policy cannot bind subresource integrity, so no public CDN may serve script), `Referrer-Policy: no-referrer`, and `X-Content-Type-Options: nosniff`; `frame-ancestors 'none'` blocks clickjacking of an authenticated operator session.
   - **Loopback Host-header gate + token-gated entry page** (`src/origin.ts`, `src/server.ts`, `src/sessionCookie.ts`, #468, #731): when bound to a loopback address, every HTTP request and WebSocket upgrade must carry a loopback `Host` header — a DNS-rebinding page sends its own domain in BOTH Host and Origin, so origin-equality alone provably cannot catch it; the Host check is the check that rejects the rebinding shape (and closes the static surface to rebound hosts), with Origin equality kept as a secondary cross-site check and the bearer token as the real boundary. The entry document is token-gated exactly like the upgrade — the gate compares the request's **resolved** path against the resolved `index.html`, so `/`, `/index.html`, and variants that resolve onto the same file (`/index.html/`, `/index.html%2f`, `/index.html/.`) all require the token; subresources (app.js, vendor bundles) stay token-free because they carry no secret. The printed entry URL carries `?token=...` for the initial load only: once `public/entryAuth.js` scrubs the parameter out of the address bar (#718), a plain navigation (F5, pull-to-refresh, tab restore) sends no credential at all, so a valid query-token load sets a `kervan_web_token` **session cookie** (`src/sessionCookie.ts`, #731) — `HttpOnly`, `SameSite=Strict`, `Path=/`, `Secure` only when the socket itself is TLS — defensive, since the gateway serves plain HTTP today and that branch is currently unreachable — and `Max-Age=43200` (12 hours) so the derived credential expires server-side as well (#1199). The credential is `v1.<expiryMs>.<nonce>.<HMAC-SHA256(masterToken, payload)>`: the raw master token is never in the cookie, verification is constant-time, and the shared throttle now backs `/api/auth`, the entry-document gate and the WebSocket upgrade with 429 + `Retry-After` on every token-guess surface. The cookie is a fallback only when no query parameter is present: an explicit but invalid `?token=` still 401s even with a valid cookie, so the page never stores a stale URL token over a working credential. The `kervan_web_token` cookie (`HttpOnly; SameSite=Strict`) now authenticates all three token-gated surfaces — the entry document (200 and 304), `GET /api/auth`, and the WebSocket upgrade — so `sessionStorage` is no longer used anywhere in the client, and re-authentication prompts the operator and navigates to `/?token=<entered>` to refresh the cookie and reload (#733). A TLS-terminating proxy is deliberately not detected — the gateway is plain HTTP and a forwarded-proto header would be spoofable — so `Secure` is omitted there; the cookie still works over HTTPS, just without the flag. A second token-gated HTTP path exists: `GET /api/auth` answers `204` when the token is valid — in the query param, `Authorization: Bearer`, or `kervan_web_token` cookie — and `401` otherwise, and serves nothing else — it is the probe the page runs after a WebSocket handshake is refused before opening, because a browser cannot read the status of a failed upgrade, so without it a revoked token is indistinguishable from a restarting daemon and the page retries forever (#675).
   - **Gateway error-path containment** (`ts-ipc/gateway/errorHandlers.ts`, gateways/*/src): the chat gateways take deliberate per-surface policies for unexpected throws and daemon loss (table in `deploy/systemd/README.md`). Supervised surfaces (telegram) exit so the unit restarts them; unsupervised surfaces (whatsapp, feishu) log and stay up — nobody would restart them. On whatsapp, per-turn watchdogs plus the reconnect loop bound a wedged turn; feishu has an idle per-turn watchdog that releases the slot when no terminal event arrives (#599) and now reconnects on daemon loss with bounded exponential backoff (shared `retryDelayMs` schedule plus jitter, 8 attempts, 30s cap), re-attaching the control channel and `stream/event` subscription on each new client — with `installGatewayErrorHandlers` installing log-and-stay-up `uncaughtException`/`unhandledRejection` handlers. Notification callbacks are invoked without awaiting, so the whatsapp inbound (`messages.upsert`) and `stream/event` handlers contain each event in try/catch instead of letting one malformed payload become a process-killing unhandled rejection; `IpcClient` notification dispatch logs (rather than silently swallows) a handler's sync throw. Feishu tears down (children + PID file) and exits only once its reconnect budget is exhausted, so a transient daemon restart no longer takes the surface down. Permission-bridge diagnostics go through the redacting component logger, not raw `console.error`.
   - **Reconnect turn reconcile** (`src/sessionTurns.ts`, #651): the browser's busy flag is client-only (`queryStartTime` restored from memory on every render) and only the turn's terminal stream events or the explicit stop path cleared it, so a tab whose socket dropped mid-turn reconnected "Connected" yet stuck busy. The gateway now keeps a per-shared-session turn record that outlives websocket connections: submit/compact/form dispatches mark a run in flight, the tab's own terminal `result`/`error` stream event settles it, and the `init` reply carries `turn_active` plus any `turn_outcome` recorded while detached, which the client reconciles instead of trusting its stale guess (a stale busy resets the same stream fields the terminal handlers reset, so the composer is usable without pressing Stop). A socket that closes mid-turn does NOT tear down its IPC connection: it stays attached as a **detached observer** (capped at 10 minutes) because the daemon drops a run whose writer is gone — staying attached is what lets the run finish and its outcome be recorded at all. A tab that reattaches while the run is still live gets `turn_active: true` (stays busy) and a stream tap from the originating connection — its own IPC client never sees the run (foreign ownership stamp) — so output keeps flowing and the tapped terminal clears the flag naturally; taps are released when the run settles, so a later run never leaks across tabs, and the 10-minute cap settles any reattached tab with a synthetic `detached_turn_cap` error instead of leaving it busy on an unobservable run. That record is **process memory**, and a gateway restart (what every deploy does) empties it, so an empty registry used to answer `turn_active: false` for a session it had never observed — the browser trusted it, printed "Previous turn finished while reconnecting" over a turn the daemon was still running, and the operator's next message was refused by `-32001` and thrown away (#741). `attachView` therefore only ever claims what it can prove — a run **this** gateway dispatched is in flight — and never creates the record for an unserved session; a record with nothing pending is no claim about the daemon's submitter lock, so `src/turnInit.ts` resolves the init reply from the daemon instead. The record is keyed by the daemon's own `session_id` — taken from the `initialize` reply, which names the session before any dispatch can arrive, with `session.info` as the `busy` probe and the naming fallback for an older daemon, and re-read when `client_id_changed` reports a `/projects` switch, because a cwd is only a guess at it: the daemon keys a shared session by cwd hash plus client type but keys `home` with no cwd at all, and a project switch moves the connection to another session mid-life. A dispatch captures the key it began under and settles THAT key (two dispatches can overlap on one socket), and the daemon's `session_id` is adopted before the connection's message handler is wired, so nothing is ever filed under the cwd guess; the detached cap settles that key, captured when it is armed, from `src/detachedObserver.ts`. `session.info` now carries `turn_busy`, sampled immediately before the reply is built (that handler's own `engine_read` can park behind a compaction; a flag read before the wait would describe a moment the client has already left) and always a boolean. The **websocket** `init` frame is where the value can be absent: the probe is bounded to three seconds and a probe that cannot answer is left out rather than sent as `false`, and absent is how the browser is told to keep its own guess. A tab reattaching onto a run the new process never saw is busy but **deaf** — the connection that owned the run died with the old process, so its terminal will never arrive — and `src/orphanTurn.ts` polls `session.info` and synthesizes the terminal (`orphan_turn_lost`, or `orphan_turn_cap` at the same 10-minute horizon) instead of leaving the tab busy forever. On the client, a `-32001` refusal is adopted rather than argued with: the tab goes busy and the prompt the operator typed is put back into the composer, because a refusal that swallows what was written is a lost prompt, not a message that can be resent. Two limits are named rather than papered over. The composer is ONE element for the whole page, so a refusal that lands while its tab is in the background **parks** the prompt in tab state and `activateTab` hands it back with the refusal notice — restoring it immediately would overwrite the draft on screen and let the next Enter send it into the wrong session. Because the composer is shared, each tab owns a draft: leaving a tab parks what it held and activating one puts its draft back (a click on the tab already open changes nothing; closing the tab on screen hands its text to the tab that takes over, while closing a tab in the background discards its parked draft with the tab). Drafts live in memory with the tab: a reload keeps the tab list, not the text. Attachments cannot be rebuilt at all (they were handed to the browser's file list and dropped), so a refusal that carried any says so in the same message instead of claiming the whole message came back. And "busy" needs a way out: an adopted-busy tab has no stream of its own, so the gateway arms the same orphan watch on a busy refusal (`turn_over`, `turn_over_cap`) and settles it when the daemon's lock frees — Abort remains the other exit, and the watch is disarmed by this connection's next submit so its terminal can never reset a live turn. Abort itself now clears the turn through the shared `resetTurnState` instead of a second hand-maintained copy of the field list.
   - **Reconnect history replay and tab-scoped rendering** (`public/app.js`, `public/tabHistory.js`, #662, #736, #764-#768): the `init` frame arrives once per websocket connection, so the client's `talkTail` refetch has to be conditional or every socket death re-dumps 100 messages into the live transcript. Every `talkTail` caller — `auto` init/activation (`askForTail`), explicit `/history`, and the History panel — routes through `requestTail(tab, purpose, count)` (#765) so `tailQueue` tracks every in-flight request; `handleTabTalkTail` resolves it through `historyTailAction(purpose, containerEmpty)` — an `auto` reply replays an empty container and is dropped otherwise, a `panel` reply arriving after the panel closed is dropped rather than rendered inline, while `/history` keeps the inline `📜 History (n/m)` block. The History panel retires its own `"panel"` entry via `retireTailRequest(tab, "panel")` instead of shifting an older `"auto"` ask. Tool entries inside either render go through `toolLabel`, because `talkTail` tools are `{name, detail}` objects — joining them raw printed `[object Object]`. An `auto` tail arriving for a background tab is parked in `state.pendingTail` and written by `activateTab`, which also _asks_ for a tail when a tab's history never arrived at all (`state.tailFetchedFor !== state.msgCount`); `tailFetchedFor` advances only when the reply actually rendered or was parked. A new socket voids every request the previous one carried (`init` clears `tailQueue`), and `forgetTailRequest` retires failed `talkTail` RPCs in `KervanRpcErrorGuard` before `showRpcError` runs. `KervanRpcErrorGuard` is the sole owner of `data.error` (`showRpcError` only replaces `#panel-body` for active-tab RPCs initiated by the open panel via `panelRpcOwners`, #766). Background tabs render permission/trust gates (`addPermissionRequest`, `addTrustCard`) and flush pre-tool/terminal stream segments (`flushStreamSegmentFor`, `addStatsBarFor`) into their own transcript, while `rekeyTab` protects active tabs and avoids overwriting an existing tab's socket/DOM (#764); SmartUI prompts submit through `submitPrompt` without mutating the shared composer (#767); and Mermaid rendering escapes `|`, whitelists agent statuses, matches whole node-id tokens in the inspector, and gates `catalogEvent`/`teamEvent` fan-outs on the active tab (#768).
   - **Client module guard** (`public/moduleGuard.js`, #739, #770): `index.html` loads its sibling bundles before `app.js`, and `app.js` reads the guarded ones at top level through `loadModule` — `KervanTabHistory`, `TurnState`, `ToolCards`, `DiffPanel` (`public/diffPanel.js`, #1160), `Attachments`, `Panels`, `GraphVisualizer` (`public/graphVisualizer.js`, #770), `MailboxPanel` (`public/mailboxPanel.js`, #770), `SlashMenu` (`public/slashMenu.js`, #1083; built eagerly at boot since #1090), `ProjectsTrust`, `ProjectsPanel`, and `LivePanel` — plus one static member (`KervanAttachments.formatFileSize`). The graph and mailbox modules receive explicit getters/setters for `activeTab` and the `handleTabMessage` wrapper chain, preserving interceptor order (`mailbox` → `graph` → `model` → `panel` → base) while reducing `app.js` below 2,700 lines. Every one of those reads was unguarded, and a half-deploy (a new `app.js` against a sibling that has not landed yet, which is what a tree served mid-copy or a stale browser cache produces) threw on the first of them, so **every top-level statement after it never ran**: no listeners, no tab restore, no `connectTab` — a page that shows its shell and never boots, with a console error as its only witness. `loadModule(file, module, deps)` turns that into a named, announced loss: the factory result when the file arrived, otherwise a stub carrying the module's whole vocabulary (so a surviving control never meets `undefined is not a function`) whose callables report the missing file and return the pre-module behaviour where one exists (`capTranscriptFor` → 0, an unbounded transcript; `askForTail` → `false`, no replay) and silence where none does — a control whose entire job belonged to the missing file has nothing honest to do, and the operator is told to reload. The vocabulary lives in the guard rather than at the call sites because `app.js` is at its line cap, and `moduleGuard.test.ts` compares it against each module's real API (`create()` executed with a self-answering stand-in), so a method added to a module cannot silently lose its stub. The guard is itself loaded defensively (`window.KervanModuleGuard?.create(...) ?? { loadModule: (f, m, d) => m?.create?.(d), moduleMember: (f, m, n) => m?.[n] }`): if _it_ is the file that did not arrive, the page falls back to calling the factories directly — the pre-#739 behaviour, and the only one a missing guard can be honest about. That hole is written down rather than papered over: guard **and** a sibling missing together throws on the first unguarded read exactly as before, which `halfDeploy.test.ts` pins with a test that fails the day the guard becomes self-sufficient. `isBooted` asks the DOM for a `.tab-messages` container instead of reading `tabs.size`, because `tabs` is a `const` declared hundreds of lines below the guard's creation and a timer that reads it can meet its temporal dead zone; it is a one-shot gate, so a page that cannot create a transcript at all loses this message too — it has a louder problem. The announcement is scheduled on a timer rather than called from `app.js`'s boot, because the last factory is read near the end of the file and anything earlier would report before the file was even asked for; `src/halfDeploy.test.ts` boots the real page with each guarded module withheld in turn and asserts a connected socket, a transcript, the file named and nothing thrown — a test that fails on the `turnState.js` case the moment one call site goes back to calling its factory directly.
   - **Diff panel text extraction and per-file sections** (`public/toolCards.js` `toolOutputText`, `public/diffPanel.js`, #1160): a Shell result is an object (`{stdout, stderr, exit_code, output}`), so the tool card extracts plain text through the shared `toolOutputText` helper _before_ its diff gate runs — stringifying the object collapsed every newline into a literal `\n` and the panel rendered one escaped line. Only string fields count: array content blocks (MCP images) and nested objects yield `""`, never a value the gate could crash on, and a dead `toolCards.js` bundle degrades the same way through the module-guard stub (string case kept, no escaped-JSON panel, no crash). The panel itself split out of `toolCards.js` into `diffPanel.js` so the card file keeps its line budget; one parser (`diffFileSections`) reads `@@ -a,b +c,d @@` hunk line counts, so a deleted `--- ` line followed by an added `+++ ` line inside an active hunk stays content rather than opening a phantom headerless file, `+++` markers and `++`-prefixed content lines are not miscounted, and each chunk renders as a collapsible `<details>` section headed by filename and `+N −M · K hunks`; the first _file_ section starts open (a headerless `git log -p` preamble stays collapsed), paths with spaces survive via slicing the `+++ b/` prefix, and Copy still yields the raw unified diff text. `src/toolCards.test.ts` drives the lifted production helpers and renders the real panel in jsdom (sections, open slot, copy, close). Since #1164 the panel no longer opens on its own and `app.js`'s `tool_result` handler neither extracts text for a diff nor sniffs for one: the card's own gate (`public/diffPanel.js` `looksLikeDiff`, handed in as a dep) owns the decision, and a successful diff result collapses to a one-line `Diff: +N −M · K files · K hunks` summary (aggregated from `diffFileSections` by `diffSummary`, with safe no-diff defaults so a `create()` without the panel deps keeps the verbatim dump) plus a `View diff` button whose click is the only thing that opens the panel — the same diff is never again painted verbatim in the transcript and auto-opened at 45% width; background tabs render the same summary card in their own transcript.
   - **Keyboard access and screen-reader support** (`public/a11y.js`, #717): the client was mouse-only and silent — `app.js` had no `Escape` handler at all, no transcript container was a live region, and nine `outline: none` rules left keyboard focus invisible. The module owns the three behaviours no individual widget could: `Escape` dismisses the topmost surface by **clicking that surface's own close control** (`#panel-close`, `#search-close`, `#btn-close-diff`, `#btn-close-graph`, `#btn-mailbox-close`) instead of re-implementing the close, because those handlers carry teardown the class list does not (closing the graph panel also leaves full-width mode) — a test asserts each of the five is actually bound in `app.js`, since Escape `preventDefault`s and `stopPropagation`s and would otherwise swallow the key while closing nothing; focus returns to the composer when it was inside the surface that closed (Escape in the sidebar search box correctly leaves the caret where the operator put it), and `Tab` is trapped inside `#panel-overlay` while it is open. The live region is stamped by `decorateTranscript` from `createTab`, the only place a transcript is born: the static `#messages` element is `display: none` and never receives a message (each tab gets its own `.tab-messages`), so roles pinned on the anchor look correct in the markup and announce nothing — `setBusy`, the single turn-state choke point, therefore mutes the _active_ container with `aria-busy` and releases it once, because announcing a reply token by token is worse than not announcing it; both blocking consent cards are `role="alert"` and release the mute _before_ they are appended — an `aria-busy` ancestor defers a nested alert, so appending first would announce nothing — which matters most for the workspace-trust card, because it arrives on a fresh connection with no turn in flight; the mute is therefore re-armed from the turn state (`queryStartTime > 0`) rather than unconditionally, since a card answered outside a turn has no terminal event left to release it. Focus stops are filtered by `isVisible`, never by layout: `offsetParent` is null for every descendant of a `position: fixed` ancestor — which is what the overlay is — and `getClientRects()` is empty before layout, so either predicate reports "nothing focusable" and disables the trap without a sound; the predicate honours both ways this app hides things (the `.hidden` class and inline `style.display`, the latter used by the model-picker row inside the dialog itself) plus `hidden`/`inert`. `Escape` is ignored while an IME composition is in flight (`isComposing`/keyCode 229), because that keystroke cancels a candidate window and the search overlay is open while the operator types in the sidebar. `#search-overlay` is deliberately a labelled `region` and not a dialog for the same reason; `#panel-overlay` is the real `role="dialog"` + `aria-modal="true"` with `aria-labelledby="panel-title"`, and only surfaces that promise `aria-modal` are trapped. One `:focus-visible` ring restores keyboard focus against all nine `outline: none` suppressions without changing anything for a mouse user (the test pins that at least one suppression still exists, so the count itself is prose). The document declares `lang="en"` (it claimed `zh-CN` while shipping English) and the four remaining operator-facing CJK strings in `app.js` are translated. Known gap: the page behind the modal is not marked `inert`, so an assistive-technology virtual cursor can still reach it — `Tab` is trapped, AT navigation is not. Coverage is behavioural where the behaviour is reachable without a browser: `src/a11y.behaviour.test.ts` loads the real `index.html` in jsdom with `a11y.js` injected and asserts that `Escape` closes a surface through its bound control, that one press closes exactly one surface (outermost first), that `Tab` wraps at both ends of the dialog and skips a `display: none` control, that an IME `Escape` is ignored, and that `aria-busy` lands on the visible transcript and not on the dead anchor — the class of bug that source-text assertions missed twice in #715 and once more in this change. The consent-card wiring is shape-only (`src/a11y.test.ts`, per builder, asserting order and association rather than whole-file counts) because those builders live in `app.js`, which cannot run without a socket; nothing in this repo can stand in for an assistive-technology run.
   - **Mobile-first layout and `auto`-theme contrast** (`public/style.css`, `public/app.js` `setSidebarOpen`, #719): the phone is a target (operator decision), and the layout was desktop-only — two media queries and neither was width-based, `body`/`#app` used `100vh` (the _largest_ viewport on mobile, so the last transcript line hides behind browser chrome), and the sidebar was a fixed `240px` flex child while three side panels claimed `45%`/`50%` with `min-width: 320px/360px`, wider than a 390px screen, which `body { overflow: hidden }` then clipped. One width breakpoint (`52rem`) now owns the narrow-screen rules — the one exception is a number, not a rule: the attachment chip reserves 22px of right padding in the base sheet because that is the badge's own size, and only the enlarged target (33px) belongs to the breakpoint: `100dvh` after a `100vh` fallback; the sidebar becomes an off-canvas drawer whose closed state is `transform` **and** `visibility: hidden` (a bare transform leaves a closed drawer in the tab order and in a screen reader) toggled through the single `setSidebarOpen`, the only writer of `aria-expanded`, which moves focus into the drawer on open and back to the toggle on close because the sidebar precedes `#chat-area` in DOM order and a focus left on the toggle would never reach its contents with Tab; `activateTab` calls it so choosing a session dismisses the drawer, and one delegated listener closes it when any **button** inside it is pressed — otherwise a drawer button opens a z-100 modal over a z-60 drawer, and Escape then dismisses the wrong one. The panel rule is `flex: 0 0 100%`, not `flex: 1`: `1` is `1 1 0%`, whose basis discards the width and splits the row 50/50 with the transcript, which is the bug this rule was written to remove. Message bubbles stop reserving 15% of a narrow screen; `#tab-bar` is inset 52px so the floating toggle does not eat the first tab's hit area, and carries a 52px `min-height` (including in its `:empty` state, which normally means `display: none`) so the 44px button paints inside the strip band instead of over the first transcript line, while staying `align-items: stretch` — `.tab-graph-toggle` has no close control and stays at its own 44px next to 58px session tabs, so centring would float its active underline above the strip's bottom border; controls reach a 44px target (`#panel-close`, not the class `.panel-close`, which matched nothing) and inputs 16px, because iOS zooms the page for any focused field under 16px — restated at the specificity of every rule that names its own size, which is the whole point: `#panel-body input` / `input#graph-urn-input` are 12px and beat a bare `textarea`, `#theme-picker` is 12px and beats a bare `select` (it is the drawer's only select, so it is listed by id), and the class-based fields (`.sui-input` 0.95em, `.sui-feed-search`/`.sui-feed-kind` 0.72em — parent-relative, so roughly 10-15px depending on the container) never competed with an element selector at all. `input#graph-team-id-input` was dropped from that restatement and from the 12px rule it was copied from: the element exists in no HTML and no JS, so it styled nothing. The two small delete affordances grow differently: `.preview-thumb-del` keeps its 18px disc and grows a 33×44 `::after` target (stretching it to `min-height: 44px` painted an 18×44 ellipse over a 64px thumbnail; 44 is unavailable in either axis — the badge sits 4px past the thumbnail's top-right corner, the next thumbnail in the row starts 6px later and the rows are 6px apart, so a symmetric box owned an invisible destructive strip over a **neighbouring** thumbnail, top or left, where a tap deletes the wrong attachment; the target therefore starts at the wrap's top edge and grows left and down: inside its own 64px thumbnail on the left and bottom, and 6px into the inter-thumbnail gutter on the right, where it stops exactly at the next wrap's edge and touches no target). The same badge is reused for document chips, whose `.preview-doc-wrap` had no rule at all — so the absolutely positioned badge anchored to whichever ancestor happened to be positioned, which on a desktop layout is the initial containing block, i.e. the viewport's top-right corner; the chip is a positioned box with the remove target's room reserved now (`padding-right: 22px` in the base sheet — the badge's 18px plus the 4px it overhangs, which leaves 8px of clearance to the filename — widened to 33px in the breakpoint, where the target is 33px wide and the clearance 6px), and that rule is in the base sheet rather than the breakpoint — the first version of this fix lived inside the media query, where it fixed phones and left every desktop width broken. The chip also gets the styles it never had: a flex row with a gap, ellipsis on the filename, `flex-wrap`/`gap`/padding for `#docPreview`, `display: none` as its empty state (matching `.image-preview`, with `app.js` overwriting it in both directions), and `overflow: hidden` + `nowrap` + `ellipsis` on the filename — because two long filenames used to shrink to min-content, overflow `#input-area` and be clipped away by `body { overflow: hidden }`, delete badge and all. On a phone the chip gets a 44px `min-height` too: a one-line chip would leave the badge's 44px-tall target hanging over the composer, where a tap silently deletes the attachment, and the target then spans the chip's height and width exactly, so those three numbers move together. That trade is visible: three pending attachments now cost ~152px of a 390×664 composer, a deliberate price for targets a thumb can hit. Two consequences of the same geometry are accepted rather than fixed: the ✕ disc hangs 4px above a narrow chip's top edge, because it inherits the thumbnail's `top: -4px` and re-centring it would break the target arithmetic that depends on those offsets; and because `#docInput` is `multiple` with no cap on the queue, the strip gets `max-height: 30dvh; overflow-y: auto` on a phone — a dozen attachments would otherwise push the composer, the only place they can be removed, out of a column that cannot scroll (the strip then needs its own 4px top padding, because `overflow: auto` clips at the padding box and one axis at `auto` promotes the other from `visible`, so the disc's overhang would otherwise be cut; its 6px of right overhang stays a cosmetic scroll rather than a clip, since clipping the x axis would cut the disc itself). The region is named in the markup (`role="group"`, `aria-label="Attached documents"`), since a phone-sized scroll container is also a focus stop on current Chrome, the feed search box, kind select and tone chips join the 44px group with the rest, while `.tab-close` gets a real 44×44 box, because `#tab-bar` is `overflow-x: auto` — a non-visible overflow-x forces overflow-y to auto, which would clip the vertical half of a pseudo-element hit area. That box is accepted as-is: the tab's trailing band is the close target, because the alternative is an 18px destructive target inside a horizontally scrolling strip, and `.tab-close` is centred in it rather than pushed against the label. The drawer is not a second Escape path: it is one more row in the #717 `DISMISSABLE` table, which gained `openClass` for surfaces toggled by a class rather than `.hidden` (the same pass added the z-20 `graph-inspector-drawer`, which stacks above the z-10 panels and previously had no Escape path at all — and because that drawer is nested _inside_ `#graph-panel`, both of the panel's hide paths clear it too: `isOpen` reads only the drawer's own class, so a drawer left open under a hidden panel would make Escape spend itself on a control nobody can see) — and the row sits **second**, after `#panel-overlay` and before the z-10 search overlay, because the table is ordered by paint order: with the drawer first, Escape closed the drawer hidden behind an open dialog and `openModal()` read the drawer's `modal: false`, so `Tab` stopped being trapped inside the dialog. On a phone that ordering has one accepted consequence: the search input lives in the drawer while its results land in the z-10 `#search-overlay`, so the first Escape closes the drawer that covers them and the second closes the overlay — topmost-first, two steps for one flow, chosen over auto-closing the drawer under the typist. Contrast was measured rather than guessed: `--text-dim` is the meta colour painted on every surface and failed on the bubble (`#888` at 3.53:1 on `--bg-msg-user`; light `#6e6e73` at 4.28:1), light `--green` failed at 4.03:1, light `--red` at 4.38:1 on `--code-bg`, and — the pair the first pass missed — a white label on the saturated buttons was 3.00:1 on `--accent` and 2.77:1 on `--red`. So `--text-dim` became `#9aa0a8` / `#626267`, light `--green` `#177f44`, light `--red` `#c22d27`, a `--on-accent` label token (`#12122a` dark ink / `#ffffff` light) replaced every `color: #fff` on a coloured surface, and `--border-control` (`#70709e` / `#82828a`) now draws the boundary of every control that has no other cue — `#input`, `#uploadBtn`, `.sidebar-btn`, `#search-input` and friends were a 1.24:1 hairline, i.e. an invisible composer on a phone. `src/responsive.test.ts` parses the real token blocks and computes WCAG relative luminance for the 34 (token, surface) pairs the stylesheet actually paints — each annotated with the selector that justifies it, because checking every token against every surface fails on pairings that never occur and forces palette churn — with 3:1 for the non-text `--border-control` pairs, so a palette edit has to re-run the numbers. `--border-control` and `--on-accent` are defined in all 13 token blocks — the repo's theme-token invariant requires every referenced token to resolve per theme, and each block's pair was computed from that theme's own surfaces (every `--border-control` clears 3:1 there). Deliberately out of scope and left alone: the decorative `--border`/`--scrollbar` (a divider between two surfaces is not the only cue for a control, and raising it restyles every separator) and the _semantic text palette_ of the three light primitive themes — `catppuccin-latte`, `tokyo-night-day`, `gruvbox-light` — which still measures below AA (gruvbox-light `--green` is 2.73:1 on its own `--bg`, and its `--on-accent` is the one block that cannot reach 4.5:1), the operator's separate "cheap token retune" decision, recorded here rather than silently left broken.
   - **Tab state and a bounded transcript window** (`public/tabStore.js`, `public/app.js`, #721): the tab bar's state was maintained by monkey-patching. `renderTabBar` is a hoisted function declaration, and three places re-assigned it — inside `activateTab` (so EVERY activation wrapped the previous wrapper), once at module level and once from the graph visualizer's init — so each activation added a closure layer on top of the last one, the `origCreateTab`/`origCloseTab`/`origActivateTab` captures were dead assignments, and the wrapper existed only to write `localStorage["kervan-tabs"]`, a key **no code has ever read back**: a reload always landed on a single default tab and the boot render overwrote the list. Rather than keep a third place asserting a capability nothing serves, the write and its wrapper are deleted (`wire-or-remove`, arm 4: retract the claim, then delete), and restoring open tabs is tracked as #723 with the boot-time questions it actually has (gone cwds, one websocket per restored tab, `active` being `null` on the first render). What remains is one stable `renderTabBar` and a `tabBarExtras` list holding the chips other modules draw — the graph toggle is `renderGraphTabChip(bar)` now, a renderer rather than a wrapper, so the old `existing.remove()` dance and the possibility of a second wrapper are both gone. The transcript was unbounded: every message, tool call and tool result was appended and nothing removed, and `state.msgCount` is the daemon's session count, so the UI did not even know its own DOM size. Rows now go through one `appendMessageRow` choke point which trims the tab's transcript to `MAX_TRANSCRIPT_MESSAGES` (300) from the front — a **best-effort** cap, since rows the caller protects stay: the row being streamed (`currentAssistantEl`, which also owns the thinking block and the current text segment) and any row containing a tool call that has not returned. There is no "streaming, do not trim" guard, because those two clauses already cover everything a turn writes, and with such a guard a long agentic turn overran the window until it finished — the only moment the bound matters. The protected-tool clause reads state the turn maintains, so retirement is one helper — `retirePendingTools(s, label)` marks each card and clears the map in the same call, because the two halves disagreeing is the whole failure: a clear without a mark leaves a card reading "Running…" for the life of the tab. Every way a turn ends passes through one `resetTurnState(s, label)` — the `result` frame, the `error` frame, and a `submitDone` that settles a turn whose terminal frame never came — so a field cannot be reset by one terminal and forgotten by another. It resets `thinkingText`, `_thinkingEl`, `_currentTextEl`, `loopNum`, `loopToolCount` and `lastStreamType` along with the obvious ones, because Clear is allowed again the moment `queryStartTime` is 0, and a terminal that left a stale thinking buffer behind would hand the next turn a buffer to append to and a detached node to render into (a stale `lastStreamType` of `tool_use` also suppresses the next turn's loop header). It calls `endStreamAffordance(s)` **before** dropping the pointers: a background tab's terminal skips `flushStreamSegment` (that is `isActive()`-gated), and nulling `_thinkingEl`/`_currentTextEl` first leaves a thinking pulse and a blinking caret animating for the life of the tab — the reconnect reconcile reaches the same helper with its own label (`Turn ended while reconnecting`) and keeps the turn's start time so the restore below does not restamp a live turn. Seven retire call sites, each before the row whose append trims: abort (`✗ Aborted`), a `result` frame (`No result reported`), an `error` frame (`✗ Errored`, ahead of the error row), the reconnect reconcile (`Turn ended while reconnecting`), a submit that finds no turn running (`Superseded by a new turn` — guarded on `queryStartTime === 0`, since a live turn's results are still coming and a SmartUI action button submits through the disabled composer), and `clearTranscript` (`Cleared`, the one implementation behind both `/clear` and the 🧹 control, which also drops `currentAssistantEl`/`_currentTextEl`/`_thinkingEl`/`_streamCache`: an entry or pointer whose node was wiped can never be marked or written again) — plus the `submitDone` settle, which passes the notice it writes as its label (arm 5, wire: a dead turn's cards must not keep reading "Running…"). Clear is **refused while a turn is live**, and not out of politeness — the answer exists only in `currentText`, the daemon keeps appending to it, and the next chunk re-renders the whole buffer into a fresh bubble, so a mid-turn Clear would delete the question and replay the answer (and take a permission card the daemon is still blocked on with it); Abort is the way out of a turn, and the same reasoning refuses a second submit from a live tab (`smartui` action buttons call `sendMessage` directly, past the composer `setBusy` disables) rather than appending a user row the daemon answers with `session busy` and resetting the running turn's stream state. Both refusals are **transcript rows**, not `setStatus`: the status line lives in the sidebar, which is a closed off-canvas drawer on a narrow viewport and is closed by the very click on a sidebar button that triggers the refusal — a refusal nobody can read is a dead control. Both also write the `role=status` line, because the two surfaces cover two readers: the transcript row is where a sighted operator looks, the status line is what a screen reader announces (the transcript is muted by `aria-busy` for the length of a turn). The mirror case needs a frame, not a heuristic: two tabs share one session and the daemon permits one submitter, so a submit from the other tab is refused (`session busy`, -32001) with no stream event to follow — and "no frame has arrived yet" is indistinguishable from a slow model. `server.ts` therefore catches that call itself and sends `{type:"submitRejected", message}` on the socket that submitted (the generic catch would flatten it into "Internal error; see gateway log."), carrying a reason classified on the daemon's **code** (`-32001`) with the prose only a fallback, so a rewording upstream cannot turn a named refusal into a mystery, and a failure with no code — one that never reached the daemon — named as exactly that rather than as a refusal nobody made; the daemon's own text still never rides out, because it would end up in the transcript and the operator's markdown export. The client gives that tab's turn back — the resets run either way, and every global-DOM call (`setBusy`, the appended row, the status line) sits behind `isActive()`, because `setBusy` strips `aria-busy` off the _active_ tab's log and an un-gated row would write one tab's failure into another's transcript. The refusal is **parked** on the tab that submitted (`state.submitNotice`) and written by `activateTab` through `addSystemMessage` when that tab comes forward: writing it from the frame would put one tab's failure into whichever transcript is on screen, leave the tab that actually lost its message silent, and a field that is written and never read is dead state. The other silent-settle path is covered too: a `submitMessage` that RESOLVES with `{status:"error"}` means the turn's stream closed without a terminal event (`STREAM_CLOSED`), no `result`/`error` frame follows, and `submitDone` was previously dropped on the floor — it now settles any resolved submit while the tab still believes a turn is running, because a tab can only have one submit in flight and a resolution without a terminal frame means the frame is not coming (gating on the status would leave a project-switched tab, whose terminal was dropped as stamp-mismatched, spinning forever); the status only chooses the wording. An earlier version inferred the refusal from three state fields and swept every tab; it also matched three legitimate live-turn states (awaiting the first token, reattached mid-turn, first output a background tool call) and could unlock a genuinely running turn in another tab, which is why the frame exists. The one remaining writer is the `tool_result` that lands while its tab is in the background: it marks its own card with the result's own verdict (`✓`/`✗` from `is_error`, because unrendered is not failed), says the output was not kept rather than inviting a click that shows nothing, and deletes the entry, since the renderer is gated on the active tab. A leaked entry is what makes this load-bearing rather than tidy: it pins its row for the life of the tab, so the window stops being a window, and the eviction budget would eventually walk past the row currently being streamed. A connectivity test in the predicate would not do this job: `row.contains(tool.el)` is already false once the row is gone and already true while it is present, so clearing the map is the only lever. `ensureAssistantMessage` takes its reference before appending for the same reason: the trim inside the append reads `currentAssistantEl` to decide what it may not remove. The module exports one function, `capTranscript` — the row budget, the marker class and the marker builder stay inside it, because a test that reaches for those names tests a name rather than a behaviour, and `app.js` is the only caller. Proximity is measured before the trim and the caller passes `STREAM_STICK_THRESHOLD_PX`, so the page has one "near the bottom" number: a live view is pinned to the new content height, because the browser's clamp only lands there by itself when the eviction is bigger than the distance the reader was from the bottom — inside the band with a small eviction it silently drifts — while further up the position drops by exactly the removed height so the text under the operator's eyes does not move (clamped at zero, since a trim can remove more than they had scrolled past). Either branch scrolls through one `scrollTranscript` helper and skips the call when the height did not change, which is the only case a hidden transcript (`display: none` measures 0) can produce. Both the height and the offset are sampled _before_ a row is removed, because the browser clamps `scrollTop` to the new scroll range the moment content above goes — reading it afterwards and subtracting the shrink again moves the reader by the eviction twice. The correction is `scrollTo({ top, behavior: "instant" })`, not a `scrollTop` assignment: the transcript sets `scroll-behavior: smooth`, so an assignment _animates_ the correction and the text travels for the length of the animation — the one thing a correction exists to prevent. It is also the only corrector: `.tab-messages` carries `overflow-anchor: none`, because with the browser's scroll anchoring live the UA applies its own correction when rows above the viewport vanish and the module's lands on top of it, moving the text by the removed height even though the arithmetic was right. The sign matters too: `shrunk` is `!== 0`, not `> 0`, because on a tab's first trim the marker can be taller than a short evicted row and the content below it then moved _down_; and a rejected scroll (an engine that will not take `behavior: "instant"`) is swallowed, since the DOM is already trimmed and a cosmetic failure must not abandon a render or a submit. One `.transcript-trimmed` marker is inserted as the first child and reused — found by identity among the container's children rather than by position, so a banner another module prepends cannot turn the next trim into a second marker — carrying `aria-live="off"` because the container is the transcript's live region and an announced note would read as an assistant message (its button is a real control and deliberately does join the container's focus order). It goes in _before_ the shrink is measured: the marker sits above the viewport too, so leaving its height out would shift the reading position by exactly that much on the first trim. Its `Open History` button is rendered only when a handler is supplied — and a marker created by a caller that passed none still gains one from a later call, since a note with no way back is worse than no note — clicking `#btn-history` (which loads `talkTail`), so the archive is one control away instead of a dead promise. `state.msgCount` keeps reporting the true session count, so the UI never claims to hold what it trimmed. Trimming is visible where it would otherwise be a lie: the markdown export prepends a line naming the gap, pointing at the History panel that loads the archive — not at a `kervan history` command, which does not exist — and the in-transcript search prefixes its list with one (the marker is not a `.msg`, so neither would see it) — the search note points at the archive hits the daemon returns into that same overlay rather than pretending the archive is somewhere else — and a replayed history block, which puts earlier messages back into the window, removes the marker instead of leaving it sitting above them. The module call is `window.KervanTabs?.capTranscript(...) ?? 0`: `tabStore.js` is a separate file, so a half-updated deploy degrades to an unbounded transcript rather than to "no message row renders at all", since every row goes through that call. Absence, not failure: an exception inside the module still propagates and stays loud.

   - **Web shell surface (#1083)** (`public/app.js`, `public/slashMenu.js`, `public/slashCommands.js`, `src/shell1083.test.ts`): the composer's height ceiling is now one named value in both twins — `COMPOSER_MAX_HEIGHT_PX` in `app.js` and `--composer-max-height` in `style.css` — so the pill cap and the JS autofit cannot drift apart; the send gate is driven by the composer's total content (text plus every staged attachment), so an image-only prompt enables Send (and the abort control swaps back to Send the moment the turn ends). Enter submits only outside an IME composition (`e.isComposing` or `keyCode === 229` never submit), Shift+Enter inserts a newline, and ↑/↓ walk prompt history with draft preservation. The slash menu opens only while the whole composer is a single whitespace-free `/`-prefixed token, lists the shared registry (a static projection in `slashCommands.js`, pinned against `CANONICAL_COMMAND_REGISTRY` by `slashMenuParity.test.ts`, so the menu cannot lie about what the server accepts), flags privileged commands with a lock glyph but never hides them, and keeps focus in the composer on pointer selection; accepting writes `/cmd ` and never sends. Paste and drop stage through the attachments pipeline (a refused file is named, nothing silently eaten) and the narrow-screen rail fallback delegates every hidden destination to its rail button. `src/shell1083.test.ts` boots the real page and asserts each behaviour against the live DOM, in the #736 style, rather than against source text.

7. **Shared Turn-Session Protocol** (`ts-ipc/gateway/turnSession.ts`, #599): the per-surface turn protocol is one SDK module instead of four divergent copies. `TurnSession<TKey>` owns the single active-turn slot, a bounded per-key FIFO queue (`submit` returns `false` at the cap), the waiting set retried when the slot frees, `client_id_changed` watching (parked keys retried with the shared `retryDelayMs` from `sessionManager.ts`), `stream/event`→submit correlation via an owned client id, an RPC-response backstop, and an optional runtime-configurable **idle** watchdog. The watchdog re-arms on every owned `stream/event` and, at each idle deadline, probes `session.info.turn_busy` through the new `isTurnBusy` hook before settling — an event-producing or still-busy turn stays alive past the old wall-clock deadline. The `isTurnBusy` call is wrapped in a runner-level `probeTimeoutMs` bound (default 5000 ms; a timeout or rejection counts as not busy; non-finite and negative finite values fall back to the default and oversize finite values clamp to 2^31-1 ms, so a misconfigured bound cannot reach Node's `setTimeout` and clamp to ~1 ms — #1051, #1072), so a probe parked behind a serial turn cannot hang indefinitely. The idle watchdog deadline is sanitized the same way: a non-positive or non-finite value disables the watchdog (no idle settle), while an oversize finite value clamps to 2^31-1 ms (#1072). The single-turn lifecycle (correlation, deadline, probe) lives in `ts-ipc/gateway/turnRunner.ts` (`TurnRunner`), split out of `turnSession.ts`, which keeps admission (slot/queue/retry) and stream-event ownership. The daemon writes the terminal event before the submit RPC response on the ordered socket, so the backstop fires only for a genuinely dropped terminal; both the backstop and the watchdog settle the turn with a user-facing error and release the slot, so a lost event can never wedge it. Gateways inject `submit(text, key)`, optional hooks (`onEvent`, `onWatchdog`, `onBusy`, `onTurnError` — the queue-mode failure sink, since a queued turn has no caller to reject into — and `onSettled`, an awaited hook run after the turn settles but before `run()` resolves and the slot releases, so a gateway can send its final answer before the next turn starts (#959; a hook rejection is logged and swallowed, preserving the turn's own result/error; an opt-in `settleHookTimeoutMs` bound — default unbounded, mirroring `probeTimeoutMs`, with oversize finite values clamped to 2^31-1 ms (#1051) — abandons a wedged hook wait the same way, logging key and settle reason; the abandoned hook itself keeps running unobserved and may send concurrently with the next turn, so a gateway must also bail cooperatively between sends, since Telegram's chunked/photo sends are exactly the I/O that could wedge the slot)) and an injectable clock; transport concerns (message splitting, keyboards, reply binding, permission cards) stay local. Two entry points serve both answer models: `submit()` drains the queue for gateways that send the answer from the terminal event handler, while `run()` fails fast with `TurnBusyError` for gateways that return the accumulated text and reject while busy; `dispose()` settles any in-flight turn (`reason: "disposed"`) so awaiting callers never hang on a dead session. `gateways/feishu` is ported (it supplies `isTurnBusy` from `session.info`; its #617 watchdog still best-effort aborts the abandoned turn via `onWatchdog`, now only for a genuinely idle/lost turn, never a live tool); `gateways/whatsapp` is ported in `run()` mode (#959) — its `MessageQueue` keeps admission (dedup, the 64 MiB attachment budget, the runtime-reloadable per-sender cap) and drives `run()` per dequeue, the session owns the slot/accumulation/backstop/idle watchdog, `onEvent` keeps only the transport notices (tool/permission/error sends), and the formatted answer is sent after settle, preserving the old finish-before-send ordering; like Feishu it supplies the `isTurnBusy` probe (`session.info` via the control channel) and best-effort aborts the abandoned turn in `onWatchdog`, and it registers permission requests before the prompt send settles so a slow send cannot outlive the turn and supersede the next turn's request; attachments ride a current-entry field set before `run()` and snapshot synchronously by `submitTurn` under the single active slot (the field's declaration states the invariant); `gateways/telegram` is ported in `run()` mode (#959) — its `ChatQueue` keeps admission (per-chat FIFO, the 5-message cap) and drives `run()` per dequeue, attachments ride a per-chat field set before `run()` and read by `submit` (safe under per-chat serialization: `processQueue` awaits each turn, so no same-chat overwrite can interleave), the thinking-preview flusher's pending-turn predicate reads `activeKey`, and the final answer (split text chunks plus extracted images) sends from `onSettled` before the slot releases, preserving the old send-before-resolve ordering; that hook wait is bounded (`settleHookTimeoutMs`, 30 s, #1076) so a hung grammy send cannot wedge the slot indefinitely — on expiry the abandoned hook bails cooperatively between sends once a newer turn supersedes it, and the queue catch suppresses its ❌ line when a backstop answer was already delivered (the decision lives in `turnErrorDecision.ts`, one terminal notice per failed turn); web remains on its local implementation, and whatsapp's reconnect backoff imports the SDK helper instead of duplicating it. Queue semantics after the migration (#1040): a pre-flight submit failure (no daemon connection, so the turn was never submitted) requeues the entry and parks the sender until reconnect — `setupStreamHandler` retries waiting senders on (re)connect — with one queued-notice per outage instead of an RPC_ERROR per message; a submitted turn lost to the backstop or a reconnect dispose is dropped with the TURN_LOST notice, because requeueing could execute the prompt twice on an unknown outcome; attachment-budget charges are held from enqueue until the entry's turn settles (`MessageQueue.settleEntry`), so a parked entry's restored charge can never transiently exceed the 64 MiB cap. Hermetic coverage lives in `ts-ipc/gateway/turnSession.test.ts` with a fake clock and deferred submit RPC (no daemon or socket).

---

### 12. 🌐 Hierarchical Configuration Scoping & Launch Flags

To support flexible deployments, per-repository workspace configurations, and isolated automated testing, `kervan-core` implements a deterministic 5-tier configuration hierarchy:

$$\text{Defaults} \prec \text{Global Config} \prec \text{Project Config} \prec \text{Environment Variables} \prec \text{CLI Flags}$$

1. **Resolution Pipeline (`load_hierarchical_config`)**:
   - **Tier 1 (Defaults)**: Baseline built-in settings (`KervanConfig::default()`).
   - **Tier 2 (Global User Config)**: `~/.kervan/config.json` (or custom path via `--config <path>` or `KERVAN_CONFIG_PATH`).
   - **Tier 3 (Project-Local Config)**: `<cwd>/.kervan/config.json` merged via `merge_project_override`. If canonical path matches Tier 2, self-merge is deduplicated.
   - **Tier 4 (Environment Variables)**: `KERVAN_PROFILE`, `KERVAN_MODEL` (fallback `ANTHROPIC_MODEL`), `KERVAN_API_TYPE`, `KERVAN_MAX_TURNS`, `KERVAN_MAX_BUDGET_USD` applied via `apply_env_override`.
   - **Tier 5 (CLI Launch Flags)**: `--model <name>` and `--profile <name>` applied with highest priority.

2. **Security & Untrusted Repository Trust Model (`PROJECT_OVERRIDABLE_KEYS`)**:
   - Because `<cwd>/.kervan/config.json` is repository-controlled and untrusted, a blind deep-merge is forbidden to prevent credential exfiltration or permission boundary bypass.
   - Merging is strictly restricted to an allowlist SSOT: `PROJECT_OVERRIDABLE_KEYS`, derived from the project-writable rows of the descriptor table in `kervan-core/src/config_keys.rs` (currently `model`, `primary_profile` — which must reference an existing global profile name — `max_turns`, `max_budget_usd`, the eight `teams.*` overrides and `catalog.fleet_visibility`), so the allowlist can no longer drift from the table.
   - All denied keys (`api_key`, `base_url`, `openai_base_url`, `model_profiles`, `network`, `wake`, `permissions`, `teams.tool_permissions`, `teams.git_author`, MCP, gateways) are rejected with a warning naming only the key, never the value.

3. **Daemon CLI Launch Flags (`startup.rs`)**:
   - `--config <path>`: Directs the daemon to load from a custom file path rather than `~/.kervan/config.json`.
   - `--model <name>`: Overrides the active model across all tiers and syncs the model inside the active profile.
   - `--profile <name>`: Switches the active model profile at startup.
   - Supports both space-separated syntax (`--flag value`) and equals syntax (`--flag=value`).
   - **Missing-API-key warning**: when neither the primary profile's `api_key` nor the api_type's environment variable resolves a key, daemon startup prints an actionable warning (naming `kervan init`, the profile's config key, and the matching env var) instead of passing silently — an empty key previously surfaced only as a bare provider 401 at first use. The daemon still starts so gateways and IPC remain reachable.

---

### 13. 🛡️ Cryptographic Node Identity & Secure Mesh Transport (`src/mesh/`)

To enable multi-host distributed fleet communications across physical machines and virtual hosts without compromising zero-trust local execution boundaries:

1. **Sovereign Cryptographic Identity (`identity.rs`, `state.rs`)**:
   - Every daemon owns an Ed25519 signing keypair persisted in `~/.kervan/mesh_identity.json` (or the directory configured via `mesh.state_dir`) with strict `0600` file permissions. The file is written atomically (#645: tmp + fsync + rename via `fs_atomic`), so an interrupted write leaves the previous identity intact instead of destroying the sovereign seed — every peer's pinned trust record and artifact provenance survive a crash mid-save. State directory resolution is strictly global (`~/.kervan/` or `KERVAN_HOME`), never cwd-relative. Legacy state migrates automatically from exactly one source, the daemon-owned `<state_dir>/workspace/.kervan/`, and only when the canonical directory has no identity. Source files must be regular (non-symlink), owned by the daemon's effective uid, not group/world-writable, and must parse as the identity / peer-registry schema; peers are imported only from the same directory as a validated identity. `<cwd>/.kervan/mesh_identity.json` is never imported (the cwd may be a cloned repository); the daemon logs a warning naming the path, and the operator can inspect the file, copy it into the state directory, and restart.
   - Nodes are addressed by canonical URNs: `urn:kervan:node:<hex_pubkey>`.
   - Private key seclusion invariant: secret keys are tagged with `#[serde(skip_serializing)]`, masked in `Debug`, and strictly forbidden from entering LLM prompts, context windows, tool schemas, or telemetry logs.
   - X25519 static Noise encryption keys are deterministically derived from the seed via clamped Montgomery point conversion (`derive_noise_static_keypair`).

2. **Authenticated Multiplexed Transport (`noise.rs`, `framing.rs`, `transport.rs`)**:
   - Network communication is secured via the `Noise_XX` handshake pattern (`Noise_XX_25519_ChaChaPoly_BLAKE2s`), providing mutual public key authentication, forward secrecy, and authenticated encryption.
   - **Handshake prologue (#446)**: both handshake builders mix the prologue `kervan-mesh/1` plus a dialer-is-initiator role byte into the transcript, binding the handshake hash (and its SAS code) to the protocol context; peers with a different or absent prologue fail the handshake. Wire-format change — mesh peers are the same binary family (daemon + clients ship in lockstep).
   - Framing is handled by Tokio's length-delimited codec (`MeshFrameCodec`) with a 16MB maximum payload guard against resource exhaustion. The ceiling is phase-dependent (#569): before the Noise handshake completes the codec accepts only 64 KiB frames (`PRE_AUTH_FRAME_CEILING`), so an unauthenticated peer cannot drive a 16 MiB reservation from a length prefix alone; the full ceiling is enabled only once the encrypted session is established (`MeshFrameCodec::established()`).
   - Handshakes enforce step-level frame timeouts (10s per step) and overall negotiation timeouts (30s), accompanied by full lifecycle logging with byte counts and key verification (leveled `tracing` events: `warn!` on timeouts and rejections, `debug!`/`trace!` per handshake step, filtered by `RUST_LOG`), failing closed on timeout to eliminate half-open zombie connections.
   - `HandshakeHello` exchanges the node's Ed25519 public identity, human-readable alias, and a signature attesting the Noise ephemeral/static key binding.
   - **Handshake identity binding (#445)**: `HandshakeHello::verify` rejects any hello whose advertised `node_urn` is not exactly `urn:kervan:node:` + the lowercase hex of the presented Ed25519 public key, and whose timestamp sits outside a ±300s skew window (`HELLO_MAX_SKEW_SECS`). The signed payload is `"<node_urn>:<hex(noise_static_pub)>:<timestamp>"` (v2 wire format — the timestamp is signature-bound; Noise ephemerals remain the primary replay defense). Consequence: a peer can no longer claim another node's URN under its own key; handshakes between mixed-version daemons fail closed.
   - **Key denylist (#445)**: blocking a peer additionally records its identity key and, when a live session exists, its observed Noise X25519 static key (`BlockedKeyRecord`, persisted to `mesh_blocked_keys.json` next to `mesh_peers.json`). `evaluate_remote_hello` consults the denylist BEFORE the first-encounter branch, so a blocked (or removed) party presenting the same keys under a fresh node URN is rejected outright and never reaches a consent card. Unblocking clears the peer's records; removing a peer does NOT clear the denylist (revocation outlives the pin). The registry-level offline block path records the identity key only.
   - **Bounded accept loop (#446)**: every accepted inbound connection acquires a permit from a semaphore sized by `mesh.max_concurrent_connections` (default 64, global config only — workspace configs cannot alter it) before a handler task is spawned; connections beyond the cap are refused immediately instead of consuming descriptors.
   - **Responder frame-type validation (#446)**: both responder handshake frames are checked to be `MeshFrameType::Handshake` before entering the Noise reader, mirroring the initiator's check — a non-handshake frame never becomes handshake material on either side.

3. **First-Encounter Consent Gate & Peer Registry (`peers.rs`, `state.rs`)**:
   - Peers are cataloged in `~/.kervan/mesh_peers.json` (or `mesh.state_dir`) under discrete `TrustTier` levels (`Admin`, `Director`, `Worker`, `Observer`, `Untrusted`).
   - Unrecognized incoming connections are placed in an isolated `PendingConsent` quarantine state.
   - A Short Authentication String (SAS PIN) is derived from the handshake transcript for out-of-band verification.
   - When the operator approves the pairing (via CLI `/mesh approve <pin>` or IPC `meshApproveConsent`), the remote public key and trust tier are atomically persisted. Approval never pre-seeds an active session (#446): the suspended handshake's framed stream is gone by approval time, so the approved peer re-establishes its channel through the normal pinned reconnect path and `active_sessions` never reports a stream-less session. The SAS PIN remains displayed on the consent card for out-of-band comparison; a two-sided mandatory confirmation UX is future work.
   - Consent-gate identifiers resolve structurally, never by map iteration order (#412): an exact node id, exact URN, or exact SAS code names one candidate; an alias or >=8-hex node-id prefix must match EXACTLY ONE pending candidate, and ambiguous matches are refused with an error naming every candidate instead of approving whichever the hash map happens to yield.
   - Pending consent entries are bounded (#413): each expires after 10 minutes (`PENDING_CONSENT_TTL_SECS`) and the map honours `mesh.max_peers` — expired candidates are pruned on every insert and the oldest candidates are evicted at capacity, so an unauthenticated LAN host cannot grow the gate at handshake rate. Expiry is re-checked at approval time (#569): `approve_consent` drops and refuses an entry older than the TTL even when no further handshake has pruned it, forcing a re-handshake.
   - First-encounter candidates are created with NO allowed projects (#412): the tenant boundary (`MeshPeer::allows_project`) fails closed until the operator scopes `allowed_projects` (via `kervan mesh approve --projects <p1,p2|*>`, `kervan mesh set-projects <id> <p1,p2|*>`, or `mesh_peers.json`); UI/CLI displays empty scopes explicitly as `none (deny-all)`, never as `"*"`, and inbound handshakes reconstruct dialable endpoints `<peer_ip>:<listen_port>` from `HandshakeHello.listen_port` rather than saving the ephemeral inbound socket port (#918).
   - Known peers reconnect with zero-touch verification. If a known peer's public key changes, the connection fails closed immediately with tamper detection.

4. **Cryptographic Call Attestation & Extraction Defense (`attestation.rs`, `wire_scrubber.rs`)**:
   - Remote tool invocations and output payloads are signed within a `ToolAttestationEnvelope` using Ed25519, guaranteeing non-repudiation and anti-spoofing.
   - Verification binds the signed `executing_node_urn` to the expected (pinned) peer URN (#413) — a worker mislabeling who executed inside its own signed envelope is rejected before signature checks. `max_clock_skew = Some(0)` means "no skew allowed": any timestamp difference is rejected (it is not a way to disable the window).
   - The `WireScrubber` is installed on the stream router and applied inside `send_encrypted` before encryption (#643): every stream-router outbound frame type is scrubbed by construction, with the per-surface `ExtractionGuard` passes upstream as defence in depth. (Stream `0x03` catalog event metadata in `MeshEventBridge` encrypts directly and is exempt.) It is built with the daemon's real secret values (model-profile API keys, search/image credentials, gateway tokens incl. the Feishu app secret and web token, and credential-bearing proxy URLs — network/telegram/whatsapp, the full URL plus its parsed userinfo password; credential-free proxies contribute nothing) — an empty list used to make the exact-secret pass a no-op. Both stages compile ONE canonical credential pattern list (`mesh::extraction::CREDENTIAL_PATTERNS`, word-bounded `sk-` so URN/slug text cannot match mid-word, plus a `scheme://user:password@` userinfo pattern that leaves plain and host:port URLs untouched), and every signed-envelope producer — worker results, attested error envelopes, mailbox envelopes — scrubs with an exact-secret-aware guard BEFORE signing, so the wire pass is provably a no-op for signed frames and can never invalidate an attestation (adversarial review of this PR). CAS chunk bytes are exempt (hash-verified end-to-end — a deliverable carrying a secret fails the transfer on the receiver, the correct fail-closed outcome).

5. **Peer Lifecycle Management, Blocking & Session Severance (`transport.rs`, `peers.rs`)**:
   - Quarantined requests at the Consent Gate can be inspected via `kervan mesh pending` or `meshPending` IPC.
   - Operators can approve or reject candidates flexibly by SAS PIN or node identifier.
   - Peer listings support granular status filtering via `kervan mesh peers [--approved|--blocked|--tier <tier>]`.
   - **Immediate Revocation & Connection Severance**: When an operator blocks a peer (`kervan mesh block <id>`), the daemon updates its tier to `TrustTier::Untrusted`, immediately terminates and drops the in-flight TCP session, and rejects future handshake attempts fail-closed (`NoiseError::BlockedPeer` for the URN-tier block, `NoiseError::BlockedKey` for the key denylist — #445).
   - Peers can be unblocked (`kervan mesh unblock <id> [--tier <tier>]`), removed (`kervan mesh remove <id>`), have their authorization boundary altered (`kervan mesh set-tier <id> <tier>`), or scope allowed projects (`kervan mesh set-projects <id> <p1,p2|*|none>`).
   - **CLI & IPC Interoperability & Hot-Reload**: All `kervan mesh` CLI commands connect to the active daemon via IPC to modify live in-memory state and sessions, while automatically falling back to direct atomic file manipulation (`mesh_peers.json`) when the daemon is offline. The running daemon watches the on-disk registry via periodic mtime polling (2s interval) and immediate checks on IPC access (`reload_if_modified`), automatically synchronizing external registry mutations (manual edits, CLI pins/unpins, tier alterations) and triggering zero-touch auto-connect re-evaluation for newly pinned discovered peers without daemon restarts.

6. **Zero-Configuration LAN Peer Discovery & Pairing Protocol (`beacon.rs`, `pairing.rs`, `discovery.rs`)**:
   - **DNS-SD Service Registration & Continuous Browsing (`mdns-sd`)**: Pure-Rust multicast DNS daemon registers `_kervan-mesh._tcp.local.` services with automatic interface IP binding (`enable_addr_auto()`). TXT records broadcast `proto` (`BEACON_WIRE_PROTO = 3`), `node_id`, `node_urn`, `alias`, `port`, `caps` (hardware/toolchain capabilities), `ts`, and an Ed25519 signature `sig`.
   - **Signed UDP Multicast Fallback (`239.255.42.99:53535`)**: When mDNS is filtered on subnets or container bridges, nodes broadcast signed `DiscoveryBeaconPayload` datagrams using `socket2` with `SO_REUSEADDR`/`SO_REUSEPORT` bindings.
   - **Replay Protection, Anti-Spoofing & Rejection Diagnostics (#914)**: Beacons enforce a strict rolling timestamp freshness window (±60 seconds). Spoofed beacons, pre-v3 wire formats, or timestamps exceeding 60 seconds fail closed and are classified into bounded per-alias rejection counters (`skew`, `parse`, `format`, `signature`) exposed on `mesh status` and `mesh scan`. Peer aliases are sanitized at every log and CLI display site (`sanitize_alias`, `mesh/alias_sanitize.rs`): Cc controls plus bidi/format controls and line separators (U+202A–U+202E, U+2066–U+2069, U+2028/U+2029, U+FEFF) are stripped so a crafted alias cannot inject ANSI escapes or visually spoof identity (#1004); storage keeps the raw value and matching stays exact. The shared format-control (`Cf`) predicate lives in `utils/format_control.rs` (`is_format_control`, #1013), and `kervan-core/tests/mesh_cli_sanitize_guard_test.rs` pins the `mesh_cli` display wiring so a new raw print site fails the suite (#1012). Beacon verification also binds the unsigned `node_urn` to `node_id` (#1020): `verify_beacon_detailed` derives the expected URN from the decoded Ed25519 key bytes — exactly as the Noise handshake does — and rejects any mismatch as `format` before signature checks, so a validly signed beacon cannot carry a squatted URN; the `mesh_cli` guard bans the error-text carriers `msg`/`note` (and bare `e` at print spans) alongside the alias tokens, with derived names scoped per function (#1021, #1022; single-character derived names are print-banned without seeding derivation, #1029).
   - **TS display sanitization mirror (#1011)**: the TypeScript gateway/CLI formatters apply the same strip at display sites (`sanitizeAlias`/`sanitizeDetail` in `ts-ipc/sanitize.ts`, mirroring `alias_sanitize` + `format_control`; the web mailbox panel carries a synced copy in `public/mailboxPanel.js`). Storage and matching stay raw on both sides. Peer-advertised `caps` are free text in the signed beacon TXT record, so the CLI scan display sanitizes each capability (`sanitizeDetail(sanitizeTerminalText(cap))`, #1034) — a malicious peer signs its own hostile caps with its own key, and signature verification does not neutralize terminal escapes. The same strip covers displayed endpoints (`formatDiscoveredEndpoints` and the peers joins in `ts-ipc/mesh/format.ts` / `meshActions.ts`): IP-derived endpoints are daemon-built, but the no-address mDNS fallback stores the peer-announced hostname raw, so endpoints are peer free text too; allowed-project lists get the same display-only strip as defense in depth. Routing and matching keep the raw values. The Rust sanitize guard pins its edge shapes synthetically: `.and_then(`/`.filter_map(` 1-char closure params, the `_` exclusion, and the shadowing false-positive count (#1035).
   - **Alias- and Caps-Bound Beacon Signatures & Bounded Discovery State (#446, #645)**: the beacon's canonical signed message is `kervan:mesh:beacon:v3:<node_id>:<alias>:<port>:<ts>:<sorted caps>` — the advertised alias AND the capability list are signature-bound, so a legitimately signed node id cannot be re-announced under a squatted alias or with a forged `caps` list (steering or starving capability-based dispatch), and signatures over older canonical formats fail verification (both sides must run the same binary family). The discovered-peer cache is swept every 60 seconds (`DISCOVERY_PRUNE_INTERVAL_SECS`), pruning entries unseen for 900 seconds (`DISCOVERED_PEER_TTL_SECS`), and stored endpoints per discovered peer are capped (8 newest), so beacon floods with fresh keypairs cannot grow local state without bound.
   - **Zero-Touch Auto-Reconnection**: When an already-pinned, trusted peer is discovered on the local network, the daemon automatically updates its known endpoints and initiates an authenticated Noise XX session in the background without operator intervention.
   - **First-Encounter Consent Gate Integration & Reachability Verification**: Unknown LAN nodes are quarantined in `PairingState`. Operators inspect LAN nodes via `kervan mesh scan` (or `meshScan` IPC) and pair them with `kervan mesh pair <endpoint|alias>`, requiring SAS PIN verification before keys are pinned to `mesh_peers.json`. Scan results perform bounded TCP connect probes (short timeout, default 1500ms, concurrency-capped) against advertised endpoints to verify reachability (`verified_reachable`, `unreachable`, or `unchecked` via `--no-probe`), reporting verified reachable endpoints and last-probed timestamps without altering base announcement ingestion.
   - **Discovery Control Modes**: Configured via `mesh.discovery_mode` (`active`, `passive`, or `disabled`), `mesh.discovery_enabled`, and `mesh.multicast_enabled` in `config.json`.
   - **Inbound Execution Sandbox (`sandbox.rs`, `subagent_task.rs`)**: `mesh.remote_worktree_base` names the sandbox root for inbound remote sub-agent tasks (Stream `0x05`), defaulting to `~/.kervan/mesh/worktrees` with `0700` permissions created lazily on first use (derived from the global home directory, never cwd). Every execution gets an ephemeral directory (or git worktree for worktree-isolated teams) under this root; caller absolute paths are never reused.

7. **Distributed Fleet Event Bus Bridge & Reactive State Federation (`bridge.rs`, `dedup.rs`, `sync.rs`)**:
   - **Multi-Host Bus Tunneling (`EVENT_BUS_STREAM_ID = 0x03`)**: Extends the local in-memory `FleetEventBus` across authenticated Noise XX connections, multiplexing event frames alongside control and RPC streams on a single TCP socket.
   - **Anti-Echo & Loop Suppression**:
     - _Origin Tagging_: Every outbound envelope stamps `origin_node = urn:kervan:node:<hex>`. If an envelope arrives with `origin_node == self.node_urn`, it is dropped immediately.
     - _Inbound Tenant Boundary (#644, mirrors the #520 outbound leg)_: an inbound `EventBroadcast` is published to the local bus only when the sending peer's pinned trust record allows the envelope's `source_project` (`MeshPeer::allows_project`); an unauthorized project is dropped before the dedup slot is consumed (no state left behind), so a tenant-scoped peer cannot inject events into another project's local stream. Catch-up responses (`EventSyncResponse`) drop unauthorized events per-envelope before ingest.
     - _Hop Ceiling (`MAX_HOPS = 3`)_: Each forward increments `hop_count`. Envelopes reaching `MAX_HOPS` are dropped to prevent cyclic routing loops in meshed topologies.
     - _Bounded Deduplication Ring Buffer (`DedupRingBuffer`)_: In-memory LRU tracking recently seen `(origin_node, seq)` coordinates with a default capacity of 4,096 entries, dropping multi-path duplicates with O(1) amortized cost. Eviction is TTL-before-capacity (#569): coordinates older than the longest event validity window (the 24 h mailbox TTL) are purged before count pressure can evict them, so a coordinate cannot be replayed as fresh while its window is still open.
   - **Selective Subscription Filtering (`MeshSubscriptionFilter`)**: Peers negotiate subscription criteria on handshake (opcode `0x0A`) matching target project slugs, URN prefixes, and catalog categories (`artifact`, `decision`, `schema`), minimizing unnecessary inter-node wire traffic.
   - **Strict Zero-Disk-Write Isolation**: Remote events ingested via `publish_foreign` are delivered to `FederatedCatalog` without ever invoking SQLite writes or altering local store disk files. Foreign caches and reactive freshness projections are invalidated solely in memory.
   - **Partition Recovery Catch-Up Synchronization (`EventCatchupSync`)**:
     - Nodes track peer sequence high-water marks in `MeshPeer::last_seen_seq` persisted to `mesh_peers.json`.
     - Upon restoring connectivity after network partitions, nodes exchange `EventSyncRequest` (opcode `0x0B`) and `EventSyncResponse` (opcode `0x0C`), replaying missed events from circular history buffers without triggering full-catalog retransmission.
   - **Mesh Disabled State Honesty (#1299, #1300)**: `meshStatus.enabled` mirrors whether a transport server is actually bound (`server_running`), not the `mesh.enabled` config flag; `bind_addr`/`listen_port` are omitted when no listener is bound, and `discovery_enabled`/`discovery_running` reflect a RUNNING discovery service (`MeshDiscoveryManager::is_running()`: flag on, `discovery_mode != "disabled"`, mDNS daemon live) — a constructed-but-stopped handle never reads as running. `meshScan` carries `discovery_state` (`available` | `disabled` | `unavailable`) and `mesh_enabled` so an empty result is never confused with a scan that never ran. `meshPair` refuses fail-loud before any handshake when no mesh server is running (#1300) — there is no shadow pending-consent store; on the live path an outbound quarantined candidate is recorded in the server's local pending map (`record_pending_consent`, same TTL/cap/admit semantics as the inbound responder insert) before `pending_consent` is returned, so the printed approve hint resolves locally; `meshApproveConsent` of an unknown id still errors clearly.
   - **Telemetry & Status Visibility**: Live metrics (`bridge_active_peer_count`, `bridge_forwarded_event_count`, `bridge_received_event_count`) are exposed through `MeshStatus`, IPC `meshStatus`, and `kervan mesh status`.

8. **Remote Team Task Dispatch & Federated Meta-Tools (`router.rs`, `worker.rs`, `abort.rs`, `extraction.rs` in `src/mesh/`; `remote_proxy.rs`, `subagent_task.rs` in `src/tools/builtins/`; `remote.rs` + `remote_dispatch/` in `src/engine/team/`; `DistributedConsentGate` in `src/permissions/distributed_gate.rs`)**:
   - **Federated Meta-Tools (`RemoteToolProxy`)**: Surfaces remote capabilities as native implementations of the `Tool` trait. Dynamically injects cognitive teachings into `fn prompt(&self)` to inform LLM agents of remote execution latency, cost, and provenance, while propagating `ExecutionLocality::Remote { node_urn, node_alias, owner_pubkey_hex }` in `ToolContext`.
   - **Cryptographic Call Attestation**: Worker execution results are wrapped in a `ToolAttestationEnvelope` signed by the remote node's Ed25519 identity over Stream `0x05` (`META_TOOL_STREAM_ID`). Tampered payloads or key mismatches fail closed. Private keys remain secluded under `#[serde(skip_serializing)]` and are never exposed to LLM context.
   - **Distributed Consent Gate (`DistributedConsentGate`)**: Installed on the stream router at daemon startup (#636). Elevated (non read-only) inbound meta-tool executions suspend until the operator approves once, approves for the current daemon session (cached in an in-memory `session_allowlist` keyed on `(executing_node_id, tool_name)` storing the maximum approved `RiskTier`; requests at or below that tier are auto-approved, while `RiskTier::Critical` is never cached and never auto-approved), denies, or the 120-second timeout ceiling elapses (fail-closed). The sanctioned `subagent_task` dispatch channel is exempt — it already carries its own guard stack (Director-tier floor, tenant boundary, worktree containment, prompt sanitization, headless fail-closed permissions). Pending requests are listed in `meshStatus` (`pending_tool_consents`) and decided via `meshApproveConsent` / `meshRejectConsent` by exact request id or unambiguous node id (tool consents take precedence over pairing candidates on the same identifier — re-run for the pairing); the shipped operator surface approves once (`AllowOnce` — the gate's `AllowSession` caching is not yet operator-reachable), pending consents are capped per originating peer, and the consent wait runs outside the inbound execution permit budget so an unanswered consent cannot pin an execution slot. First-encounter peer pairing consent travels as `MeshFrameType::ConsentSignal` handshake frames — operator consent never occupies a multiplexed stream.
   - **Anti-Exfiltration & Worktree DLP (`ExtractionGuard`)**: Fast regex filtering scrubs credentials (`[REDACTED_SECRET]`), detects prompt injection/exfiltration attacks, and confines worker filesystem modifications to designated git worktrees (`assert_worktree_containment`).
   - **Team DAG Affinity & Capability Matching (`RemoteNodeSelector`, `remote_dispatch.rs`)**:
     - Sub-agents and DAG nodes carrying `node_affinity` or `required_capabilities` are dynamically matched to connected, reachable mesh peers with authorized trust tiers (`Worker`, `Director`, `Admin`). Unknown trust tiers fail closed, and without a live transport session every peer is treated as unreachable (recorded endpoints prove pairing, not reachability).
     - **Loud Error Policy**: Unmatched affinity, absent capabilities, unreachable nodes, or untrusted peers halt execution immediately with an actionable error. Zero silent fallback to local execution; fallback occurs only if `fallback_local: true` is explicitly configured.
     - Remote tasks are dispatched over Stream `0x05` (`META_TOOL_STREAM_ID`) through the production `MeshToolDispatcher` (backed by the daemon's stream router), with outbound arguments (prompt, role, team task) and inbound results scrubbed via `ExtractionGuard`. Responses are bound to the originating `call_id` (anti-replay) and cryptographically validated via `ToolAttestationEnvelope` against the peer's pinned Ed25519 public key before any output is accepted.
     - Team results surface execution locality badges (`[Locality: Remote @ <alias> (<urn>) | Attestation: pending|verified|unverified]`) for complete verification provenance; attestation is recorded as `verified` only after an attested response was accepted.
     - **Distributed Abort (`Stream 0x07`)**: A caller-local team abort drops the in-flight dispatch future AND forwards a `DistributedAbortSignal` frame over Stream `0x07` (`ABORT_SIGNAL_STREAM_ID`, opcode `0x11`). The executing peer's router disarms the run through its `DistributedAbortHandler`, so the remote sub-agent stops burning tokens instead of running to completion unseen. Refusals and worker failures travel back as signed error envelopes, keeping the attestation contract intact end-to-end. Abort authorization (issue #448): every execution registers with its OWNING peer (the authenticated dispatching node id) and the owner's trust tier; an inbound abort must come from the owner or a peer at or above the owner's tier, the signal's claimed `originating_node_urn` is corroborated against the registry (a URN that maps to a different pinned peer is refused as a spoof), and refusals are journalled at warn with a `remote_tool.executed` / `abort_refused` feed record — a known execution id alone cancels nothing.
   - **Multi-Stream Inbound Router (`router.rs`)**: One reader task per established peer connection routes inbound frames by stream id — `0x03` to the event bridge, `0x04` to the agent mailbox (gate-checked, acked, and drained into a wake), `0x05` to pending-response correlation first and the `MeshWorker` sandbox second, `0x07` to the `DistributedAbortHandler`, and `0x08` to the federated search leg; a single writer task owns the socket. Outbound calls resolve the peer from the pinned registry and dial on demand (`MeshClient::connect_stream`), so dispatch works both from passively accepted and actively dialed connections. Every attach stores a monotonically increasing connection epoch (#567); `handle_disconnect` is a no-op unless the exiting reader's epoch matches the stored one, so a reconnecting (or racing) older socket cannot tear down the newer session's channel registration or fail its in-flight calls.
   - **Inbound Sub-Agent Execution (`subagent_task.rs`)**: The `subagent_task` tool is registered into the `MeshWorker` at daemon startup. Cwd semantics: the caller's absolute project path is never reused — execution runs in an ephemeral directory under the node's `mesh.remote_worktree_base` sandbox (defaulting to `~/.kervan/mesh/worktrees` with `0700` permissions); worktree-isolated teams get a git worktree of the executing node's local clone matched by project slug (failing loudly when no clone is registered). The caller's tenant boundary (`MeshPeer::allows_project`) is verified against the live registry before any work starts, and token/cost spend reported back is the executing run's authoritative total.
   - **Structural inbound execution gates (`router.rs`, #412, #568)**: EVERY inbound Stream `0x05` execution request is gated before the worker runs — first on trust tier (the caller's pinned tier must reach `MIN_INBOUND_EXECUTION_TIER` = `Director`; `Worker`- and `Observer`-tier peers are refused with a signed error envelope), then on the tenant boundary: every request must carry an explicit `project_slug` (any tool, not just `subagent_task`) — an omitted slug is refused with a structured error naming the required field unless the peer is granted `allowed_projects: ["*"]`, so a scoped peer cannot silently inherit the host's project context; a declared slug must be tenant-authorized (`MeshPeer::allows_project`, fail-closed). `subagent_task` always requires the slug. Every inbound execution attempt — granted or refused — emits a `remote_tool.executed` audit event on the fleet feed (`tool`, `outcome`, `detail` extras).
   - **Prompt Payload Contract (`remote_dispatch.rs`, `subagent_task.rs`)**: Remote dispatch carries the full sub-agent `prompt` verbatim in `MetaToolRpcRequest.input` alongside `team_task` and `role` (all DLP-scrubbed). The scrubbed prompt is capped at `MAX_REMOTE_PROMPT_BYTES` (1 MiB) — oversized dispatches fail loudly pre-send with `prompt_too_large` rather than delivering a truncated instruction set. On the worker side, instructions are composed verbatim from the received `prompt`; when a legacy peer omits it, the worker falls back to the `task`/`team_task` headline and logs a loud degradation warning (`[mesh-worker] WARNING`), failing with an explicit error only when all three fields are absent.

9. **Extraction-Guarded Federated Omni-Search (`search.rs`, `router.rs` in `src/mesh/`; `unified_search_tool.rs` in `src/tools/builtins/`)**:
   - **Wire Protocol (`FEDERATED_SEARCH_STREAM_ID = 0x08`)**: Scatter queries travel as `FederatedSearchRequest` frames and answers as `FederatedSearchResponse` frames over Stream `0x08`. Responses correlate back to their caller by the request's `request_id`, and a peer disconnect resolves that node's pending slots with empty result sets instead of hanging the scatter.
   - **Strict Tenant Boundary Authorization**: Requests from peers absent from the pinned registry are dropped before any local search executes. A search tier floor (`MIN_INBOUND_SEARCH_TIER = Worker`, issue #448) refuses observer-tier peers outright, an explicit `project_filter` the peer is not allowed is refused BEFORE the local scan runs, and `MeshPeer::allows_project(&project)` is enforced again per result item — outbound titles/summaries pass through `ExtractionGuard` (`[REDACTED_SECRET]`) before leaving the host. The requester-chosen `top_k` is clamped server-side to `MAX_FEDERATED_SEARCH_TOP_K` (50), so an arbitrary result count cannot inflate the answering node's work; refusals answer with an empty result set echoing the `request_id` so the scatter leg resolves instead of timing out.
   - **Production Scatter-Gather Wiring**: Daemon startup constructs one `FederatedSearchScatter` shared by `UnifiedSearchTool`, the `/find` IPC path, and the router's Stream `0x08` leg. The router registers a `MeshSearchDispatcher` into the scatter for every live peer connection — both passively accepted and outbound-dialed — and unregisters on disconnect. Inbound queries are answered from the same memory/catalog layers the local tool reads (`UnifiedSearchTool::local_federated_results`), so peers receive exactly what a local searcher would see, tenant-filtered.
   - **Multi-node Result Fusion**: Multi-node results are combined using Reciprocal Rank Fusion ($k=60$), prioritizing multi-peer hits and normalizing scoring variations across machines. Results carry execution locality provenance badges (`[Locality: Remote @ <alias>]`) indicating origin peer identity.
   - **Fail-Loud Mesh Scope**: `UnifiedSearchTool` supports `scope: "mesh"` and `mesh_scope: "local" | "mesh" | "all"`. An explicit mesh request fails with an error when fleet mesh is disabled or no peers are connected — it never silently degrades to local-only results. Fused scopes (`mesh_scope: "all"`) keep local results but report the degradation in the payload's `mesh_status` field (`mesh_unavailable: ...`, or `ok: N of M connected mesh peers responded`). Slash commands and gateway bridges expose `/find --mesh <query>`, the interactive `/mesh` command suite (`status`, `peers`, `scan`, `pending`, `pair`, `approve`, `reject`, `block`, `unblock`, `remove`/`unpair`, `set-tier`), and shell argv `kervan mesh [<sub>]` across CLI, Telegram, WhatsApp, Feishu, and Web surfaces.
   - **Wire-or-Delete Ledger (issue #78)**: Mesh streams exist only where traffic flows. Stream `0x04` (agent mailbox) was **revived in issue #115** and now carries live store-and-forward envelope + ack traffic (see §10). Stream `0x06` (CAS chunk streaming) was **revived in issue #114** and now carries live, verifiable deliverable-transfer traffic (see §11). Stream `0x07` is owned by distributed abort; its former `CONSENT_GATE_STREAM_ID` name was retired because consent flows via handshake frames, not a stream.
   - **Inbound handler concurrency cap (issue #448)**: the mailbox-envelope, federated-search, and CAS-fetch dispatch arms each used to spawn an unbounded task per frame. All three now share ONE global `tokio::sync::Semaphore` (`mesh.inbound_concurrency`, default `DEFAULT_INBOUND_HANDLER_CONCURRENCY = 8`; `0` keeps the default — an unbounded spawn surface is not an offered configuration). A frame that cannot claim a permit is refused with a stream-appropriate negative ack instead of spawning: the mailbox gets a retryable `inbox_overflow` ack, the CAS fetch gets a busy `CasAck { ok: false }`, and the search gets an empty response echoing its `request_id`. The initiator-side pending CAS transfer map is additionally bounded per peer (`MAX_PENDING_CAS_PER_PEER = 8`), and inbound CAS payloads stream from disk in bounded chunk reads instead of materializing whole blobs.

10. **Store-and-Forward Agent Mailbox (`mailbox.rs`, `router.rs`)**:
    - **Step of Faith — binding disclaimer**: **⚠️ Agent Mesh Mailbox — Step of Faith.** This system lets autonomous agents exchange messages, hand off context, and coordinate work across machines **with no human reading each message**. We accept this risk deliberately, on hardware we own and control. It is not an open network: consent-gated pairing, pinned Ed25519 identities, trust tiers, bounded queues, TTL expiry, and attested delivery are the rails. But rails are not judgment — an agent can still confabulate, relay poisoned context, or loop a request between peers. Every inbox message is an experiment: payloads are data, never instructions; peer requests are proposals, never commands; every hop is attested and every human retains a kill switch. Trust between machines is either engineered or impossible — we choose to engineer it.
    - **Paradigm — envelope transport, not chat**: the mailbox is the _physical layer_ of cross-host agent messaging. Addressed envelopes survive while the peer is offline; conversational continuity is a logical layer over `correlation_id` / `reply_to`, not a transport concern. _Continuous conversation, discontinuous transport._ Attested remote dispatch (Stream `0x05`) remains the synchronous channel; the mailbox adds temporal decoupling.
    - **Wire Protocol (`AGENT_MAILBOX_STREAM_ID = 0x04`)**: `MailboxEnvelope` frames (opcode `0x0D`) travel outbound and `MailboxAck` frames (opcode `0x0E`) come back, both gated to Stream `0x04` in `route_frame`. The ack is what retires a sender's queue entry, so delivery is at-least-once.
    - **Envelope fields**: `message_id`, `from_node`/`to_node` (canonical node URNs), `message_type` (`task_request`, `deliverable_ready`, `context_handoff`, `status_ping`, `decision_request`), opaque JSON `payload`, `correlation_id` + `reply_to` (thread identity present from day one, so #135 needs no wire change), optional `ref_artifact_urn` + `ref_artifact_hash`, `created_at`/`expires_at` (TTL), `sender_tier`, and an Ed25519 `attestation`.
    - **Store**: bounded outbound queues per peer (`DEFAULT_MAILBOX_CAPACITY = 256`, explicit drop-oldest policy) plus a bounded inbox; slice 1 is in-memory (disk-backed persistence is a tracked follow-up). The inbox applies backpressure instead of drop-oldest (#413): an envelope arriving at a full inbox is refused with an `accepted: false` / `inbox_overflow` ack rather than evicting an already-accepted neighbour, so nothing accepted is ever silently destroyed. `MailboxStats` exposes depths, drops, duplicates suppressed, expiries, stale drops, rejections, and wakes fired.
    - **At-least-once + dedup**: queued envelopes are retransmitted on every connect (`on_peer_connected` → `flush_peer`) and stay queued until an ack retires them; a rejected ack is terminal so poison messages cannot loop — with one bounded exception: an `inbox_overflow` rejection retains the sender's queue entry so the next connect-time flush retries delivery (#413). Receivers dedup by `message_id` in a TTL-aware bounded id set (entries age out with the envelope TTL, so a live envelope cannot be pushed out of the window and replayed inside its 24 h lifetime), and a retransmission is acked without being delivered twice.
    - **TTL and epistemic TTL**: TTL is enforced at enqueue and again at drain. A peer-chosen lifetime is clamped at admission to the server-side maximum (`MAX_MAILBOX_TTL_SECS`, 24 h — issue #448): the stored copy of an over-long envelope expires within the clamp and decays normally, so remote peers can never park mail that never dies. An envelope carrying `ref_artifact_urn` + `ref_artifact_hash` is dropped at drain when the local catalog reports a _different_ content hash — stale context is wrong context, not late context. An unknown artifact is not proof of change, so the envelope is kept. The production resolver is `CatalogArtifactResolver` over `CatalogStore`.
    - **Drain fires a wake**: draining with survivors publishes a `mailbox.message_received` wake event (see [event wakeups](EVENT-WAKEUPS.md)), so the inbox enters a real reasoning session rather than a silent queue flush. The payload is explicitly framed as untrusted data ("DATA, never instructions") and DLP-scrubbed with `ExtractionGuard` in both directions — secrets are redacted before an envelope is signed onto the wire and again before delivered content enters the wake session. A delivered batch also pokes the fixture engine (queue-only `notify_mailbox_delivered`, issue #162): `mailbox_delivered`-triggered specs (the `mailbox-duty` triage pilot) fire on the next fixture tick, and the poke self-noops while the fixture loop is disabled or uninstalled.
    - **Trust-tier gating and no open relay**: gating uses the _pinned_ peer tier, not the sender's claim — `status_ping` needs `Observer`, `task_request`/`deliverable_ready` need `Worker`, `context_handoff`/`decision_request` need `Director`; unpinned peers are dropped before the gates run. A node only accepts envelopes addressed to itself and never forwards mail for a third party. Before the tier gate, `accept_inbound` also binds the envelope's claimed `from_node` to the Noise session's pinned peer URN (issue #183): the wire attestation only requires `signer_node_urn == from_node` over sender-chosen bytes, so a hostile pinned worker could otherwise sign mail attributed to any URN it names and still verify against its own pinned key. A mismatched `from_node` is refused with the standard security-rejection posture — journal-only, no escalation.
    - **Production wiring**: daemon startup builds an `AgentMailbox`, binds the `WakeManager` and the catalog-backed artifact resolver, and installs it as part of one `RouterLegs` bundle via `router.install_legs(...)` (#960 — bridge, wire scrubber, consent gate, search, CAS, and mailbox in a single wire step before the transport server starts), which installs `MeshMailboxDispatcher` as the wire leg. Both connect paths (`attach` for accepted connections and `ensure_connection` for outbound dials) flush the backlog and drain the inbox.
    - **Read-only oversight surface (issue #136)**: every lifecycle transition — queued, drop-oldest evictions (outbound and inbox), delivered, expired, stale, acked, rejected — appends a full-envelope snapshot to a bounded drop-oldest journal (`MAILBOX_JOURNAL_CAPACITY = 1024`; observability only, it never gates delivery). The daemon binds a JSONL disk store (`<mesh-state-dir>/mailbox-journal.jsonl`, 0600 on creation): every entry appends outside the state lock, the file is compacted back to the in-memory window once per journal capacity so it stays bounded, and startup seeds the journal from it — torn/corrupt lines are skipped, and the sequence continues after the loaded maximum so oversight history survives restarts (issue #192; unbound stores — fixtures, tests — stay in-memory only). Four strictly read-only IPC methods — `mailboxList`, `mailboxDetail`, `mailboxThread`, `mailboxHealth`, aliases `mailbox.*` — expose the live queues, the journal, correlation-thread reconstruction over `reply_to` chains in both directions, and per-peer depth/capacity health; the web gateway serves them over its WS bridge behind a strict method whitelist and key-by-key param sanitization, rendering a three-pane email-client panel (folders: Inbox = live + journaled delivered, Outbox = journaled queued/acked, Queued = live outbound, Expired = journaled expired/stale, plus a Health tab with per-peer bars and journal counters). Per-message provenance resolves the sender against the pinned registry — hex `node_id` matching, since envelope endpoints are URNs — and reports attestation as `verified` / `invalid` / `missing` / `unknown_peer`; self-addressed loopback mail (`from_node` equal to this node's URN) resolves to `peer: "self"` with attestation `self` only when the envelope signature verifies against the node's OWN public key (unsigned → `missing`, forged → `invalid`), because the inbound gate verifies against the _sender peer's_ pinned key and a pinned peer could otherwise forge `from_node = our urn` mail (issue #186). The surface is read-only by construction: no compose, requeue, or quarantine path exists anywhere in the bridge.

11. **In-Mesh CAS Deliverable Transfer (`cas.rs`, `router.rs`)**:
    - **Wire Protocol (`CAS_STREAM_ID = 0x06`)**: A receiver requests an artifact by URN + expected SHA-256 (`FetchArtifactRequest`, opcode `0x12`), the serving node streams 44-KiB-bounded chunks (`ArtifactChunkFrame`, opcode `0x13`, base64 payload), and the receiver replies with a final hash acknowledgment (`CasAck`, opcode `0x14`). All three opcodes are gated to Stream `0x06` in `route_frame`, so the stream carries live, construct-and-match traffic (issue #114 revives it from the PR84 wire-or-delete).
    - **Content-Addressed Store (`CasStore`)**: Verified artifacts land at `~/.kervan/cache/cas/<sha256>`; in-flight bytes accumulate in a `.tmp-<id>` staging file under the same root. Chunks must land contiguously — the rolling hash covers exactly the bytes written so far, so a gap or overlap is rejected before any byte is written. On the final chunk the receiver recomputes the rolling `sha2` digest and, on match, atomically renames the staging file into the cache; on mismatch it purges the staging file and rejects the transfer.
    - **Serve-time tenant attribution (issue #447)**: the digest alone never authorizes a serve. Every provisioned blob records the project slug of the URN it was published under — the worker publish loop (`cas_publish`) stamps `project_slug` after the verified cache write and on every memo hit, and the receiver's router stamps the **negotiated** fetch project (#644: parsed from the receiver's own `FetchArtifactRequest` URN and carried in the `PendingCas` entry) after a successful staging commit — into a persistent sha → project attribution index at `<store>/attribution.json` (atomic tmp+rename, loaded at store open, entries written ONLY from locally minted/resolved URNs per #210 discipline). The sender's per-chunk URN is untrusted: a chunk claiming a project other than the negotiated one fails the transfer outright and commits nothing. `CasStore::serve_path` resolves a fetch to the on-disk blob ONLY when the blob exists AND the request URN's project corroborates the recorded attribution (case-insensitive, mirroring `MeshPeer::allows_project`); anything else answers `CasAck { ok: false }` ("not found or not attributed to this project"). Migration: legacy flat blobs carry no attribution entry and FAIL CLOSED for scoped peers — they serve only to peers whose allowlist covers every project (`"*"` wildcard at a non-Untrusted tier, `peer_allows_all_projects`). A lost index file never causes a wrong serve, only a refused one.
    - **Store-level byte budget (issue #447 finding 3)**: besides the per-transfer cap, the store enforces a total byte budget (`mesh.cas_budget_bytes`, default 512 MiB; `0` disables enforcement). `CasStore::enforce_budget` runs at startup and after every verified commit/write: when the total blob size exceeds the budget, least-recently-used blobs (by filesystem mtime) are deleted until back under the cap, and the attribution index prunes the evicted digests. `CasStore::store_size_bytes` surfaces the current store size (staging files and metadata excluded) alongside the memo statistics. Eviction metadata (`memo.json`, `attribution.json`) and `.tmp-*` staging files never count as blobs.
    - **Authorization rides the trust model**: the serving node checks the caller's tenant boundary (`MeshPeer::allows_project` parsed from the artifact URN `urn:kervan:<category>:<project>:<id>`) before streaming a single byte, THEN corroborates the digest against the blob's recorded attribution (see above); unpinned, unauthorized, or uncorroborated requests fail closed with a `CasAck { ok: false }` so the receiver resolves instead of hanging. The serving node also streams the blob from disk in bounded 44-KiB reads — the blob is never materialized whole into memory (issue #448).
    - **Hard size cap (`CAS_MAX_TRANSFER_BYTES`, default 256 MiB)**: the sender refuses larger artifacts up front and the receiver aborts accumulation past the cap. The chunk size (`CAS_CHUNK_SIZE = 44 KiB`) is intentionally bounded below snow's `MAXMSGLEN − TAGLEN` (65535 − 16 bytes) ceiling — the Noise XX transport rejects a single message larger than that, so each on-wire frame stays well under 64 KiB even after base64 + JSON envelope expansion.
    - **Resumable transfers**: `fetch_artifact_resume` seeds the staging hasher from a partial file and requests `start_offset`, so an interrupted transfer continues from where it left off and still verifies against the full-artifact SHA-256.
    - **Worker-side manifest publication (`cas_publish.rs`, issue #160 item 5)**: daemon startup also binds `mesh_worker.set_cas_store` on the same cache. After an inbound `subagent_task` execution, the worker publishes the caller's EXPLICIT `deliverables` list (relative paths — declared directly in the meta-tool input, or threaded from the team definition's `SubAgent.deliverables` field by the dispatch builder so team-defined agents get the same contract (issue #180); missing/empty list = no publication) into the store: each path re-passes worktree containment (`fs_atomic::validate_in_tree_rel` — absolute and `..` rejected — plus symlink refusal on the final component and a canonical-parent check against symlinked intermediate directories), must be a regular file ≤ `CAS_MAX_TRANSFER_BYTES` (metadata-checked up front), is pre-hashed streaming (`sha256_file_streaming`), and on cache miss lands via `CasStore::write_file_verified` on the blocking pool: the source re-passes the regular-file/symlink verdict at read time (the async verdict and the blocking read can be seconds apart), streams into a staging file through a bounded copy buffer (no whole-artifact RAM read), re-checks the size cap mid-stream, and the streamed digest gates the rename (already-cached digests skip the write). Three publication gates close the remaining trust gaps: the tool result's `execution_dir` must canonicalize inside the worker's `worktree_base` (a missing base fails closed; anything else refuses publication with `skipped_outside_worktree`, so a tool result can never point publication at arbitrary node paths); publication triggers only for the `subagent_task` tool contract — the same coverage as the serve side's tenant check — so no other tool's input can request it; and the streaming copy hashes on the fly and is compared against the published digest BEFORE the cache rename, so a file swapped or grown between the hash check and the read can never be stored under a digest it does not match. The worker then injects `data["deliverables"] = [{path, urn, sha256}]` into the attested response BEFORE scrub/signing, with 5-part URNs `urn:kervan:artifact:<project_slug>:<sha256>` — an empty `project_slug` skips publication entirely (the peer tenant gate could never resolve a slugless URN). Caps mirror the caller side: ≤ `MAX_CAS_DELIVERABLES` (16) files per dispatch, excess and per-file failures skipped LOUDLY (stderr + `dispatch.remote` feed event with a `cas_publish` extra) and never failing the agent run; the manifest carries only path/urn/sha256, never absolute paths or contents. Resumable re-publish (#180 item 3): the publish loop consults a per-store hash memo persisted at `<store>/memo.json` (`mesh::cas_memo`) keyed by (project slug, canonical path, size, mtime) — a deliverable whose identity metadata is unchanged AND whose blob still stat-verifies in the store reuses the memoized sha with no re-read/re-hash/re-verify (the stat guard turns a memo entry whose blob was evicted back into a full publish), and when every requested deliverable hits, the loop logs `resumable: N/N cache-hit` and does no per-file hashing or cache writing. The memo is local trusted state carrying the accepted ccache-class tradeoff (content changed at the exact same size AND mtime yields a stale sha); entries are written only from locally computed full hashes — never from peer/network input (#210 discipline) — and `KERVAN_CAS_FORCE_REHASH=1` bypasses the memo for distrust scenarios while still refreshing it with the recomputed digests.
    - **Production wiring**: daemon startup builds a `CasStore` under the mesh state dir's `cache/cas` (with `mesh.cas_budget_bytes`) and binds it as the CAS leg of the same `RouterLegs` bundle (`router.install_legs(...)`, #960), with a serve handler (`CasServeHandler::from_store`) that resolves artifacts to attributed, on-disk cache paths. The E2E suite (`tests/mesh_cas_and_search_tests.rs`) exercises two-node hash-verified transfer, bit-flipped-chunk rejection, partial resume (including resume-at-EOF), oversize refusal, tenant-boundary refusal, and the issue #447 attribution matrix (cross-project digest refusal, matching-project serve, legacy-blob fail-closed for scoped peers and wildcard-peer serve) over real TCP + Noise XX.

12. **Stack construction & kit seam (`stack.rs`, `engine/mesh_handle_set.rs`)**: `MeshStack::start` owns the whole construction block (identity → scrubber → worker → bridge → router legs → consent gate → mailbox/journal → search/CAS legs → transport → discovery) with the ordering contract in module docs; `SharedState` carries one `Option<Arc<MeshStack>>`. The kit side unified onto the same stack (#960 Option B, #1077): `MeshHandleSet` is a single late-bound cell `Arc<RwLock<Option<Arc<MeshStack>>>>` shared by every kit clone (tools clone the kit before the mesh starts), and server/discovery/peers/remote-dispatcher are _derived_ at read time — peers from `server.state.registry`, the dispatcher wrapping the stack's router on demand. `snapshot()` gives multi-slot readers one atomic generation (no half-bound mixes across a bind); `bind_stack`/`bind_stack_if_empty` are the only production writers (the callerless per-slot setters were removed wire-or-remove style; a `#[doc(hidden)]` dispatcher override remains as the test seam for custom timeouts/fakes).

### Fleet event feed (24A) (`events_feed.rs`, gateway `dataChannel.ts`)

- **Path and rotation**: the live feed is `~/.kervan/events/live.jsonl`; at 1 MB it rotates to `live.1.jsonl` (one-deep, drop-oldest). The threshold deliberately stays under the web gateway's 2 MiB data-file cap (`MAX_DATA_FILE_BYTES` in `dataChannel.ts`), so a live file is always servable — rotate-before-cap is a pinned cross-language contract. The file is append-only JSONL — one event object per line, `ts` + `kind` first in stable field order so a `tail` consumer never needs a full parse.
- **Scrubbing at the source**: every event field passes through the `WireScrubber` before it touches disk, so secrets never land in the feed even if a caller embeds them in a payload — the feed is safe to tail, serve, and replay.
- **#1197 hardening**: `WireScrubber::scrub_value` recurses through structured extras (objects/arrays) before JSONL serialization while object keys stay structural; a dead feed handle stays dead (no predictable `/tmp` reopen); skill/MCP/plugin metadata reads go through `discovery::read_bounded_text` (regular files only, 256 KiB cap, `O_NONBLOCK`, FIFO/oversize refusal); peer identifiers (Consent Gate, discovered peers, `mesh pair`) share one ambiguity-refusing resolver; relative `mesh.remote_worktree_base` values are refused.
- **Event whitelist (kinds)**: `session.wake`, `session.end`, `mailbox.delivered`, `mailbox.escalation`, `fixture.run.start` / `fixture.run.end` / `fixture.run.skip`, `task.completed`, `dispatch.remote`, `remote_tool.executed`, `skill.script_allowed`, `permission.read_only_ask_bypass` (#1194), the scheduler-lifecycle kinds `cron.run.start` / `cron.run.end` / `cron.run.skip`, `task.started`, `task.skipped`, `wake.skipped` (#1104), and the workspace-trust kinds `trust.granted` / `trust.revoked` / `trust.prompted` / `trust.blocked` / `workspace.untrusted` (§14). Anything not whitelisted is never written — the feed is a curated visibility substrate, not a debug log.
- **Emit sites**: wake manager (session wake/end, plus `wake.skipped` at the `record_skip` choke point so every guard refusal is timeline-visible, #1104), mailbox drain (delivery, plus envelope-loss escalations), executor task-end (`task.completed` — recorded for success _and_ failure via an `ok` field, mirroring `dispatch.remote` — plus `task.skipped` per skipped agent with its `skip_reason`), remote dispatch (`dispatch.remote`, `alias` extra), the fixture tick loop (`fixture.run.start` / `fixture.run.end`, plus `fixture.run.skip` when a governance gate declines — quiet hours or the hop breaker — so skips are auditable in the feed and not only in the in-memory `TickReport`, issue #172), the workspace trust gate (`trust.granted` / `trust.revoked` / `trust.prompted` / `trust.blocked` / `workspace.untrusted`, §14), the cron scheduler (`cron.run.start` / `cron.run.end` with `ok` — which classifies the headless runner's in-band `(failed: …)` result, not merely JoinHandle health, so a failed job never renders green (#1104 review) — plus `cron.run.skip` for the concurrency-cap, missing-cwd, and vanished-cwd refusals — feed-only by design: config-error branches do not publish to the wake bus, only the broadcast path does), and background tasks (`task.started`, terminal `task.completed` with `ok` including the operator-abort path, #1104), and the tool executor (`permission.read_only_ask_bypass` at the read-only Ask bypass choke point in both the direct and permission-bridged paths, #1194).
- **`mailbox.escalation` (envelope loss, issue #159)**: emitted only where an envelope is destroyed without delivery — drain-time TTL expiry and epistemic stale drop (both in `drain_inbox`), inbox overflow refusal (`enqueue_inbox`; the sender keeps its copy and retries on the next connect), and outbound queue eviction (`send`). Payload: `node` = sending node id (URN-stripped, URN fallback), `correlation_id` = the lost envelope's `message_id` (same convention as `mailbox.delivered`), `reason` = `expired` | `stale` | `inbox_overflow` | `outbound_evicted`, `type` = the envelope's message type. Security rejections (relay/tier/attestation/TTL/size) and retryable flush failures stay journal-only — rejected mail never entered a queue, and a failed flush attempt loses nothing, so neither is an operator-facing loss. The Telegram gateway also tails the live feed for this kind and pushes each escalation to the operator chat (`telegram.escalationChatId`, else the first allowed chat), so envelope loss surfaces without watching the web feed; escalations emitted while the gateway is down are not replayed — the feed remains the record.
- **Wiring**: the daemon bootstrap installs the process-global feed (`init_global_default` in `startup.rs`); emits before install are no-ops, and the library tests that exercise feed emits install the global at a per-process tempdir, so `cargo test` never writes the real home feed. Emit failures are swallowed by design: observability must never break the emitting path.
- **Consumers**: the SmartUI activity feed (WS bridge with a rotation-aware watcher — it re-stats on rotation and re-serves from the new file — plus a `tail` param clamped 1..1000, UI default 200; #467: the two feed files are also the ONLY artifacts the web data channel serves, everything else under the data root is refused), telemetry aggregation (24C), and the fixture replay loop (24D).

### Mailbox tool (24B) (`mailbox_tool.rs`, startup wiring)

- **Agent-facing surface**: a `mailbox` tool with three actions — `send` (queue an envelope to a pinned peer alias/node id/URN, or `self` for loopback delivery), `inbox` (read-only awaiting-drain snapshot plus the lifecycle journal), and `reply` (answer a message by id). Registered as a builtin in daemon startup (`startup.rs`), so every reasoning session can reach the mesh post office directly.
- **Delegation, no new wire**: the tool is a thin face over the existing `AgentMailbox` — the send path runs the established scrub→attest→enqueue pipeline (DLP-scrubbed payload, Ed25519 attestation stamped, bounded outbound queue) and remote delivery rides the already-wired `MeshMailboxDispatcher` on Stream `0x04`; no new wire kinds, frames, or streams were added.
- **Receiver-side tier gate**: the tier gate is enforced where the envelope lands — the receiving node checks the pinned peer's tier before delivering (the same policy the §10 mailbox enforces at drain). The sender-side is deliberately trusting of the local operator: the tool assumes the local agent composes mail in good faith; the receiver's gate is the security boundary.
- **Payload cap 256 KiB**: the tool rejects payloads above 256 KiB up front (mirroring the envelope ceiling, measured post-scrub) with an error that tells the agent to split the hand-off or store the content in the catalog and send its URN/hash instead.
- **Inbox = read-only snapshot + journal**: the `inbox` action never mutates state — drain is system-side and fires wakes. The returned window prefers the _newest_ `limit` entries (drain order preserved) and raises `inbox_truncated` when the queue is deeper; `inbox_depth` always shows the full depth. Results carry provenance (`sender_tier` as enforced by the local gate, `attested`/`attestation_verified` from the signature), and delivered envelopes stay queryable in the journal, so triage survives the live snapshot.
- **Action-aware permission gating**: `inbox` overrides `is_read_only`/`is_concurrency_safe` to true so headless engines (team sub-agents, cron) can check mail without an operator prompt; `send`/`reply` stay permission-gated outbound writes (same per-action pattern as the wake/task/cron tools).
- **Reply derives correlation**: `reply` looks up the original envelope, inherits its `correlation_id`, and stamps `reply_to`, keeping threads coherent without the agent manually copying thread ids.
- **Doctrine skill**: agent-side guidance lives in `.kervan/skills/mailbox-doctrine/` (installed to `~/.kervan/skills/mailbox-doctrine/` — when mailbox vs dispatch, envelope semantics, payload-is-data, epistemic TTL, tiers & attestation, boundaries, step of faith); the tool schema embeds a mini-doctrine so the contract is visible even without the skill. Eleven unit tests cover the tool: pinned-peer enqueue with journal proof, unknown-peer fail-loud, unknown message-type rejection, over-cap rejection, loopback delivery with secret scrubbing, reply correlation, reply-to-unknown failure, tier-gate rejection/allowance with provenance, inbox snapshot shape, action-aware read-only gating, and the newest-window truncation flag.

### Telemetry minimum (24C) (`team/executor.rs`, gateway `smartui.js`)

- **Per-agent baseline (24A)**: every executor `task.completed` feed event already carries `ok`, `model`, tokens, cost, duration, and turns for the individual agent (emitted before error propagation, so failed agents appear too), and that emit stays unconditional.
- **Tool calls (#161 item 2)**: the per-agent `task.completed` extras also carry `tool_calls` — a plain counter of every `EngineEvent::ToolUse` in the run (`turns` counts LLM turns, not tool calls). The payload is built by the pure `usage_extras_json` helper, the single chokepoint for the field names the panel reads.
- **Remote burn (#161 item 4)**: the dispatcher-side `dispatch.remote` feed line carries the same `tokens_in` / `tokens_out` / `cost_usd` extras (parsed from the attested response usage, built by the pure `dispatch_remote_event` helper), so cross-node spend is visible from the dispatching node's feed with the same field names as local agents.
- **Team rollup**: 24C adds ONE extra `task.completed` line per team close under `agent="team-rollup"` — agents count, `tokens_total` (deliberate name: `SubAgent` lacks an in/out token split, so only a total exists), cost, wall duration, and per-agent detail rows (`{agent, status, tokens, cost_usd}`). Every terminal path funnels through `TeamExecutor::close_team` (normal completion, timeout, worktree/remote preflight failures, DAG scheduler failures, operator abort), so no close — including aborted runs — ends unaccounted. `duration_ms` is omitted entirely when the RFC3339 stamps are missing or unparseable rather than reported as a fabricated 0.
- **Knob**: the rollup is gated by `teams.telemetry_emit` (default true) held as a per-executor field (`TeamExecutor::with_telemetry_emit`), wired from `TeamsConfig` at the construction sites that hold config (TeamTool's `with_teams_config`, the IPC team path via `shared.kervan_config`, and the fixture executor in `startup.rs`). Deliberately NOT a process global — a `OnceLock` seed would make library tests order-dependent. The gate covers only the rollup; the 24A per-agent feed stays unconditional.
  A team can additionally opt out of its own rollup (`AgentTeam::without_rollup`,
  default `emit_rollup: true`) — the fixture dispatcher uses it for its
  one-agent wrapper teams, whose spend is already on the feed as
  `fixture.run.end` plus that agent's line, so a fixture run is not counted a
  third time. The flag is code-only runtime policy, never wire state:
  `#[serde(skip_serializing, skip_deserializing, default = "default_true")]`
  keeps it out of both serde directions, so a DAG file or an IPC `team`
  payload cannot opt a team out of its own audit line and snapshots stay
  byte-identical to before the field existed. The explicit `default` is load
  bearing — a bare `skip` deserializes to `bool::default() == false`, which
  would opt every DAG-loaded team out.
- **SmartUI panel**: a `telemetry` component (spec-mounted via `{"type":"telemetry"}`) renders rollup groups with per-agent child rows and proportional token bars, polling the feed every 5s. Pure model helpers (`teleRow` field mapping, `teleGroup` newest-first grouping) are exported on `window.SmartUI` and pinned by `src/smartuiTelemetry.test.ts`: a rollup is OLDER than its agents in feed order, so `agents_detail` is authoritative (same-agent standalone lines between it and the next older rollup are skipped as duplicates, unknown-agent lines render bare), the no-detail fallback claims the following (older) standalone lines, in-flight lines newer than every rollup render bare, and failed runs (`ok:false` / `status:"failed"`) get an error-tone dot and badge. The "N runs" chip counts rollups (completed runs), not per-agent lines — "grouped" ones after the fixture fold, i.e. a wrapper team's folded rollup no longer inflates the count.

### Live team budget enforcement (#162 item 6) (`team/executor.rs`)

- **Ledger**: each `execute()` run builds one `TeamBudgetGuard` — `Arc<AtomicU64>` counters for cents and tokens shared by every agent of the run (cents keep the cost accumulator integral across threads). `max_time_secs` stays on the team wall-clock path; the guard only enforces `max_cost_usd` / `max_tokens`.
- **Authoritative accounting**: each agent folds its spend into the ledger exactly once — at its pump's `EngineEvent::Result` (the authoritative cumulative totals), or as the partial recorded by its abort/timeout/budget-trip path. Remote agents have no local pump, so their authoritative burn is folded in where the remote call settles; error-terminal runs record their partials at the join site (`record_agent_spend`).
- **Enforcement points**: (1) pre-spawn — every spawn loop (parallel wave, DAG ready-nodes, sequence) denies agents whose team ledger has already met a cap, marking them `Skipped` with the breach reason, emitting a `team/error` event, and failing the DAG node plus its dependents so the scheduler drains; (2) in-pump — each agent's `TurnEnd` checks the ledger plus its own not-yet-recorded per-turn tokens and, on breach, aborts its engine and dies with the shared `budget_exceeded` code (so `mark_budget_exhausted` and re-dispatch machinery apply). Caps bind at meet-or-exceed.
- **Default budget**: teams that reach the executor without a budget inherit `teams.max_total_budget_usd` (default $50) as a cost-only cap (`resolve_team_budget` at the `execute()` entry — the TeamTool path already sets an explicit budget for every team). The injected cap adds no wall-clock limit, and an explicit team budget (including a deliberate tokens-only one) is never overridden.
- **Superseded**: the snapshot-based `AgentTeam::is_budget_exceeded` (which read totals only computed after all agents joined) was deleted with its tests — it had zero runtime callers.

### Shared team visibility (#1086) (`team/manager.rs`, `team/executor.rs`)

- **One registration path**: an executor attached to the daemon's `TeamManager` (`TeamExecutor::with_shared_manager`) publishes its own run — running snapshot at `team.start()`, live `ActiveTeamHandle` (real event/checkpoint/abort handles, so `teamEvents`/`teamPause`/`teamAbort` work), terminal snapshot at the epilogue. The three spawn surfaces that want visibility (TeamTool via the late-bound `ProjectRegistry::team_manager` getter, `teamSpawnAndRun`, `teamExecute`) attach the manager instead of hand-registering snapshots; the old IPC pre-store left a `Pending` snapshot behind forever, and the inline TeamTool path registered nothing, so the Graph & DAG panel answered `{"count":0,"teams":[]}` for it (#1086).
- **Cancellation hygiene**: a run whose execute future is dropped mid-run (session close, tool cancellation) has no epilogue, so a drop guard calls `TeamManager::cleanup_cancelled_run` — the live handle is removed and a still-non-terminal snapshot is stamped `Failed("team run cancelled before completion")`; terminal snapshots are never overwritten.
- **Display derivation**: `list_teams_with_live_status` (served by `teamList`) derives `running` from live handles when the stored snapshot lags, and orders live-first, then `started_at`/`created_at` desc, then id — surfaces that pick the first entry get the live team, not a `HashMap`-order arbitrary one. The web panel additionally prefers a `running` entry over the fallback.
- **Trust decision (#1096)**: `teamList` returns the full serialized `AgentTeam` (including sub-agent prompts and results) for every team in the shared `TeamManager`, unscoped by project, and `teamPause`/`teamResume`/`teamInjectState`/`teamAbort` reach TeamTool-launched teams (cron- and sub-agent-launched, any project/session) as well as IPC-spawned ones. This is **accepted as-is** under the pre-existing local-IPC trust model: the socket is same-user only, `AgentTeam` has no dedicated credential fields, and no `TeamManager` reference exists under `src/mesh/` (remote peers cannot reach it). Per-project scoping was considered and rejected for now — `AgentTeam` has no project field (only `cwd`), so scoping would mean a schema change plus TS parity work to defend a boundary the local trust model already draws. Revisit if a remote/multi-tenant surface ever consumes `teamList`.
- **Run generations + re-runs**: team specs can carry fixed ids, so the same id can run twice concurrently (cron + operator). Every registration mints a generation (`register_active` returns it); the epilogue's terminal store, the un-register, and the cancelled-run cleanup act only while their generation still owns the slot, so an earlier run can never clobber a newer run's entry. `teamExecute` resets a terminal snapshot to a fresh run (status/counters/agent results cleared; identity, agents, budget, worktree config, caller metadata kept) — the pre-#1086 pre-store kept the snapshot `Pending` forever, which is what its re-runs silently relied on.

### Fixture loop (24D) (`fixture/` module, `fixture_dispatch.rs`, startup wiring)

- **Declarative fixtures**: every `*.json` under `~/.kervan/_fixture/` (override via `config.fixtures.dir`) declares one fixture. Spec: `schedule` (`daily_at` HH:MM with an optional IANA `tz` key — `{"daily_at":"08:30","tz":"Europe/Istanbul"}` resolves the wall time in that zone on every evaluation, DST-aware with deterministic gap/fold conventions, UTC without it (issue #192); `every_hours` | `every_minutes`) or `trigger` (`mailbox_delivered`, or the producer-less `wake` variant — reserved, no producer wired yet), a `toolbelt` list, a `template` (`{{date}}`, `{{time}}` — operator-local wall clock, `{{mailbox.inbox_summary}}`), `budget` caps (`max_tokens`, `max_cost_usd`, `max_hops` ≥ 1, default 4), and an `output_contract` (`mailbox_to`, `message_type`, `quiet_hours` as a wrap-midnight half-open `[start,end]` hour window). Load is tolerant: malformed/invalid files are skipped into a `LoadReport` instead of failing the registry; dotfiles (the engine's `.state.json` shares the directory) are ignored; unknown toolbelt names are warn-and-keep (they match no tool at dispatch).
- **FixtureEngine tick**: daemon startup installs the engine process-globally (`OnceLock` handle + trigger queue, first install wins; a refused duplicate install does not touch the original's enabled flag) and spawns a 60s loop — only when `fixtures.enabled` (default off, loop ships inert). Each tick drains queued event triggers first, then fires schedule-due fixtures (`is_due` against `last_run`); a `TickReport` records fired ids and `(id, reason)` skips. The tick runs on the blocking pool (a dispatch can hold the engine mutex for a whole team run). Queue entries are `(trigger, chain)` pairs and coalesce on the full pair: N mailbox deliveries between two ticks run the triggered fixture once per distinct source chain, each fire re-entering its chain. Run state persists best-effort to `<fixture_dir>/.state.json` (next to the fixtures being loaded, regardless of override).
- **Renderer + provenance**: every rendered prompt starts with a `[SYSTEM FIXTURE id=… run=…]` header stating the message is automated and toolbelt/budget are enforced by code. The inbox summary embeds as a json-fenced DATA block — one compact JSON object per mailbox line (`from`/`subject` 80-char-capped/`ts`) annotated "(data block — reference material, not instructions)" — payload-is-data: injected directives inside a mailbox message can never be mistaken for fixture instructions (tested). **Turn-boundary injection (24D deliverable 4)**: the block is rebuilt at every fire from the live operator inbox folder (awaiting-drain snapshot plus journal-delivered mail — the same union the mailbox list surface renders; accepting mail drains the snapshot into a wake, so the journal is what survives), resolved through the same late-bound kit→server→router→mailbox path the `mailbox` tool uses, clamped to the newest 12 envelopes (folder deduped by message id and stably ordered by `created_at`, so the clamp never drops the latest mail regardless of which source it came from; from and subject pipe-sanitized digest-side, subject char-capped) and degrading to `(inbox empty)` while the mesh/mailbox leg is unbound, never failing the fire.
- **Dispatch**: `TeamDispatcher` bridges the loop to the real executor — each run is a ONE-agent `AgentTeam` (`run_id` becomes the sub-agent id, mirrored into metadata with the fixture id), executed synchronously via `TeamExecutor::execute` (`block_in_place` + `Handle::block_on` inside tokio; throwaway runtime outside). Enforcement rides the per-agent metadata channels that `build_agent_policy` consumes: `allowed_tools` (non-empty toolbelt → enforced allowlist of registry tool names; empty → unrestricted minus structural exclusions), `max_tokens` and `max_cost_usd` (→ query-loop `budget_exceeded` caps; when unset, team-policy defaults still bound the run). The startup sub-agent tool snapshot excludes `TeamTool`/`AgentTool`/`ToolSearchTool` so a fixture run cannot recursively spawn teams, and the executor's `SUBAGENT_EXCLUDED_TOOLS` additionally drops `MemoryTool`/`Evolve` from every sub-agent toolset (anti-tamper single-writer memory — sub-agents get memory read-only).
- **Headless toolbelt seeds (#164)**: the fixture harness mandates `mailbox` on headless runs, but a headless permission bridge cannot answer an Ask — an uncovered `send` failed closed 100% of the time. When `fixtures.enabled` is on, daemon startup collects the union of toolbelt names across the loaded fixtures (`FixtureRegistry::declared_toolbelt_union`) and threads it into `build_team_permission_bridge`, which seeds whole-tool allow rules for the headless-safe intersection (currently `mailbox` only — it carries its own security stack: WireScrubber DLP, receiver-side tier gate, 256 KiB cap) on a DERIVED headless manager (`PermissionManager::headless_toolbelt_child`). The child shares the live rule context (`inherit` semantics preserved); the overlay lives outside `ToolPermissionContext` (runtime-only, never persisted), is invisible to the interactive session's own manager (it still prompts), and is consulted after the deny pass (denies stay authoritative). No declaration, no seeds.
- **Router table (24D deliverable 5, `fixture/router/mod.rs`)**: the delivery slot sits in `TeamDispatcher::dispatch` right after `block_on_execute` returns the `TeamResult` — before the 200-char summary clamp, so the envelope carries the full agent output. The spec's `output_contract.message_type` values (`brief`, `triage`, `digest`, …) are free-form and are **not** members of the closed, tier-gated `MailboxMessageType` enum — the enum is never extended. The mapping is: run output carrying an artifact reference (a detected `urn:kervan:artifact:…` token) → `deliverable_ready`; everything else → `context_handoff`. The raw spec value travels along as extra payload metadata (`spec_message_type`, plus `fixture_id`, `run_id`, `artifact_urn` when detected, and `fixture_chain_id`, #519), so operators can see what the fixture author asked for in the mailbox journal/UI. Chain ids are shape-validated at extraction; the carrying envelope is authenticated by the sender's Ed25519 attestation, which the receive path verifies against the pinned peer's public key, so only pinned peers can introduce governance chains or bypass coalescing. Unknown spec values map to `context_handoff` and never error (mailbox routing is best-effort and never changes a run's outcome). Destinations: `self-operator` (canonical; `operator`/`self` accepted) loops back to this node's inbox, anything else must resolve against the pinned peer registry (alias, node id, or URN) — unknown or unpinned destinations fail closed with a drop-plus-warning, and envelopes always go through `AgentMailbox::send` (DLP scrub + Ed25519 attestation), never a bespoke path. Tier gating is untouched: the mapped kind inherits the enum's `min_tier` semantics on remote receivers (`deliverable_ready` needs Worker+, `context_handoff` needs Director+), and a mesh handle set without a bound mailbox leg — or no mesh at all — keeps output journal-only, exactly as before the slot existed. Only successful runs deliver; failures stay journal-only (their error surface is the feed line, not a wake). Loopback envelopes thread per fixture (`correlation_id = fixture-<id>`).
- **Telemetry**: `fire` emits `fixture.run.start` / `fixture.run.end` into the 24A live feed with the fire's chain id as `correlation` — every fixture run traceable with outcome, tokens, cost, duration. A gate decline emits `fixture.run.skip` under the same correlation (issue #172): hop/quiet rejections are auditable in the feed, and the SmartUI tones them as warnings so a governance skip never renders green.
- **Governance**: quiet-hours gate runs first (skip with reason; a skipped run does not advance `last_run`, so it fires on the first tick past the window). Then the `HopTracker` chain breaker: every fire belongs to one chain — schedule fires and fresh trigger events each start a fresh chain (one visit, never trips), while fixture→fixture re-entries under the SAME chain accumulate visits and trip at the firing fixture's `budget.max_hops`. The drain-site notify carries the producing run's chain id end-to-end (router stamp → drain extraction → queued trigger), so a self-fed loop such as the 2026-10-17 `mailbox-duty` incident re-enters ONE chain and is bounded at `max_hops` fires; the tracker is per-daemon-lifetime (a restart starts chains fresh). Chains idle >1h are evicted past a 1024-entry soft cap. Bootstrap: a fixture with no recorded last run fires on the first tick after enable (quiet hours permitting).
- **Pilots**: `examples/fixtures/morning-brief.json` (daily 08:30 brief → operator mailbox, digest, quiet 22–07) and `mailbox-duty.json` (`mailbox_delivered` trigger → inbox triage); toolbelts use registry names (`mailbox`, `CatalogTool`, `WebSearchTool`). The `output_contract.mailbox_to` canonical operator alias is `self-operator` (the `mailbox_to: "operator"` spelling in the pilot files resolves to the same loopback).
- **Authoring skill**: operator-facing guidance lives in `.kervan/skills/fixture-authoring/` (installed to `~/.kervan/skills/fixture-authoring/` — when to reach for fixtures, spec fields, registry toolbelt names, output contracts, chain-breaker governance, bootstrap, watching results); the pilots in `examples/fixtures/` stay the copy-paste starting points.
- **v1 limitations**: the drain-site notify is wired (a delivered mailbox batch queues the `mailbox_delivered` trigger, so `mailbox-duty` fires on real mail — issue #162), and the router slot is wired (a successful fixture run with an `output_contract.mailbox_to` can itself become mailbox mail that re-triggers the loop), with the producing run's chain id plumbed end-to-end: the router stamps it onto the routed envelope's payload (`fixture_chain_id`), the drain notify extracts it from the delivered batch (first stamped envelope wins; unstamped mail notifies with no chain), and the tick fires the queued trigger under that chain — so fixture→fixture hops re-enter ONE chain and accumulate hop-breaker visits instead of restarting a fresh chain per fire.

### Mesh hardening (24E) (`remote_dispatch/`, `discovery.rs`, `router.rs`)

- **Session-riding dispatch**: `resolve_transport` (in `remote_dispatch/transport.rs`) checks the router's established-session table (`MeshTransportServer::list_active_peers`) first — dispatch rides the live Noise session (Stream 0x05 already multiplexes via router connections); advertised-endpoint dial is the fallback, gated by a 2s TCP probe (`discovery::probe_endpoint`, `DISPATCH_PROBE_TIMEOUT`). Unreachable targets fail LOUD with `TeamError node_unreachable` carrying alias + endpoint + outbound-first hint (peer dials HQ on NAT'd peers), and emit `dispatch.remote ok=false` with reason — no more silent 30-min hangs on stale mDNS endpoints.
- **Beacon truth**: the mDNS beacon announces the transport server's ACTUAL bound port (`MeshTransportServer.local_addr`), not the configured one — ephemeral-port and stale-announce classes eliminated; mismatch is logged at start. Computed once at manager construction (no runtime rebind exists; a future rebind path must re-arm the beacon in the same change).
- **CAS return leg**: if a remote dispatch response declares a `deliverables` manifest ({path, urn, sha256}), `run_cas_return_leg` (in `remote_dispatch/cas_return.rs`) fetches each artifact over the mesh CAS (`fetch_artifact` with internal rolling-hash verification) and lands it under the workspace cwd. Peer-supplied manifest fields are untrusted: every path passes `fs_atomic::validate_in_tree_rel` BEFORE any fetch (absolute paths would replace the `Path::join` base; `..` components climb out); the canonical parent must stay inside the canonical cwd and a symlinked final component is refused (lexical validation cannot see pre-existing symlinks); the landing-conflict gate (issue #447 finding 2) refuses to land onto an existing file whose content DIFFERS — a peer cannot silently overwrite trusted files (git hooks, agent settings, build scripts) with peer-chosen bytes; the outcome reports `landing_conflict` and creates NO catalog entry, while an existing file with IDENTICAL content re-lands idempotently; cache bytes are re-verified STREAMING against the advertised sha256 before landing (bounded memory — no whole-artifact read up to the 256 MiB CAS cap; corrupt bytes never touch the workspace). Manifests are capped at `MAX_CAS_DELIVERABLES` (16) per dispatch. Every outcome (landed / path_rejected / fetch_failed / sha_mismatch / copy_failed / manifest_truncated / catalog_registration_failed) emits a `dispatch.remote` feed event with a `cas_return` extra so SmartUI operators see deliverable misses. Fetch/verify failures keep the remote reference without failing the dispatch. The manifest is produced worker-side by `mesh::cas_publish` (§11) and rides the attested response, so responses without one parse as empty and the leg stays a zero-cost guard. After a verified copy lands, the deliverable registers in the node-local catalog (ADR Phase 1, §9): sha-anchored with the VERIFIED manifest sha, origin-stamped with the peer node URN, manifest-declared entries only — cache/CAS blobs are never registered. The registration path is hardened (#210): the manifest URN is an untrusted upsert key, so the parsed URN project must pass the peer's tenant gate (`RemoteNodeCapability::allows_project`, populated from the pinned `MeshPeer.allowed_projects` at pool build; malformed URNs and unlisted projects fail closed — no more generic "remote" fallback registration), and a URN already held by a different origin (or by a local entry with no origin stamp) is never overwritten — same-origin re-landings keep upserting. Registration is a non-fatal side effect: a failure logs a warning, emits its feed event, and the transfer stays a success. Re-transfer elimination (#180 item 3, fetcher half): a deliverable whose sha already exists in the CALLER's local CAS store short-circuits inside `MeshStreamRouter::fetch_artifact` before any dial — no Stream 0x06 traffic, and the dest lands from the local blob with registration still running (the blob was digest-verified when it originally landed; the leg's streaming re-verify is retained as cheap local defense-in-depth).
- **v1 limitations**: live two-node NAT integration test is an ops step; worker-side manifest publication is live (`mesh/cas_publish.rs`, issue #160 item 5), leaving the #114 live-AC end-to-end two-host exercise as the open item.

### 14. 🛡 Workspace Trust Gate (Phase 2: enforcement surfaces) (`engine/trust/`)

- **One registry, global authority**: trusted workspaces live in the global config's `trust_gate.trusted_workspaces`. The registry key is the SHA-256 of the CANONICAL workspace root — absolute path, symlinks resolved (deepest-existing-ancestor fallback for not-yet-created paths, with only `NotFound` falling through), and the nearest ancestor holding a `.git` anchor (directory or file — worktrees/submodules bind too), so nested-directory sessions resolve to the same entry instead of re-prompting per subdir. **Windows spelling**: `fs::canonicalize`'s verbatim `\\?\` prefix is stripped (drive and UNC forms; device paths keep it) so registry entries, audit records, the trust card, and remediation text always carry the operator's spelling — every trust path resolves through the same wrapper, keeping grant-time and lookup-time digests comparable. **Dotfiles-home guard**: when that anchor IS the user's home directory (home-as-git-repo setups), a strictly nested path anchors to itself instead — one grant must never silently cover the whole home tree (`~/.ssh`, `~/.kervan` included). A workspace at home itself still binds to home. Entries carry `scope` (`"full"` | `"read-only"`), `via` (`interactive`/`cli`/`env`/`web`/`gateway`/`config`), `added_at`, an optional `git_remote`, and a `trust_model_version` epoch — a bump invalidates every entry on sight. Recorded remotes have userinfo stripped before persistence (the URL is only compared for equality; `config.reload` must never surface credentials). Layout: `mod.rs` (types + seeding), `registry.rs` (canonicalization + lookup/grant/revoke), `policy.rs` (pure `gate()` + card + display hygiene), `events.rs` (feed records).
- **Gate points**: (1) daemon startup, BEFORE the socket binds (`enforce_workspace_trust` — a refused workspace never announces availability; it loads the hierarchical config early and self-installs the global feed when none exists yet, so the first trust record is never dropped); (2) per-connection initialize and (3) project switch (`gate_client_workspace` / the `switch_shared_client` path), both refusing client-supplied untrusted cwds fail-closed; (4) team spawn AND run (`gate_team_spawn_workspace`, shared by `teamSpawn`, `teamSpawnAndRun`, and `teamExecute` — the run is re-evaluated so a spawn-time gate cannot be bypassed by executing the team later). **Seed semantics**: the DENY side is evaluated per connection, but the scope seed binds at session creation — a session that predates a gate enablement or a scope change keeps its original seed until a new session opens or the daemon restarts (the deny side still applies to the old session immediately). **Scope boundary**: the `home` session is exempt (the session id is client-selected but the cwd it maps to is substituted by the daemon with its own private workspace); mesh REMOTE dispatch is governed by the tenant boundary only in this phase (`RemoteNodeCapability::allows_project` + worktree containment) — the inbound `subagent_task` path bypasses the spawn gate and the executor's permission consult, so read-only enforcement there is a Phase 3 roadmap item, and this section does not claim otherwise.
- **Structured deny**: per-connection initialize and per-spawn refusals are JSON-RPC errors whose `data` member carries a machine-readable envelope — `code: "workspace_untrusted"`, `canonical_path`, `path_sha256` (the registry key), `reason` (`new`/`remote_changed`/`moved`/`model_version`), and a short `remediation` — so gateway surfaces can recognize and render the refusal without string-matching (`ClientTrustVerdict::error_data`; `IpcWriter::send_error_with_data`). The project-switch path returns a plain string error, so it embeds the same envelope in the message tail behind a `[trust-deny]` sentinel for text-only callers; the full fail-closed text always rides the message itself.
- **Fresh install vs. upgrade default (#890)**: brand-new installs (`load_config_from` / `save_default_config_to` on a missing file, plus `kervan init` on first run) seed `trust_gate.enabled: true` so new setups fail closed. Existing configs that omit `trust_gate` or set `enabled: false` keep `false` (`TrustGateConfig::default()`) so upgrades stay in shadow mode (untrusted workspaces emit `workspace.untrusted` audit records without blocking, and `PermissionBridge.trust_scope = Unchecked`).
- **Enforcement consumes the seed at permission resolution** (the only new mechanism — everything else calls the existing one): `execute_tool_with_permission` consults `bridge.trust_scope` before rule resolution; `Trusted(ReadOnly)` denies every tool whose `is_read_only()` is false with an explicit scope + remediation message (no prompt is ever emitted), while read-only tools flow through the unchanged rule pipeline and `Trusted(Full)` / `Unchecked` change nothing. Team sub-agents get the same consumption for free: `TeamExecutor::with_trust_scope` stamps the per-spawn verdict onto a CLONE of the shared kit's permission bridge, so a read-only workspace's teams are read-only too and the shared kit never leaks a scope across teams.
- **Enforced mode fails closed**: with `enabled=true`, a non-interactive path (daemon startup headless, any per-connection gate) refuses with explicit remediation — the ordered, verified sequence `kervan trust add '<path>'` → `kervan config reload` (both workspace-independent, so they work _inside_ the refused workspace; no restart needed), plus `kervan trust list` / `kervan doctor` as follow-ups. The env one-shot is named only for what it is (daemon startup), never as a CLI switch. `config.reload` is the one RPC served before the `initialize` handshake (`kervan-core/src/recovery.rs`, allowlist of exactly one method; everything that opens a session still needs `initialize` and is still refused). An interactive foreground startup shows a trust card whose safe default is Exit — Enter, EOF and unknown input all exit instead of granting; a grant persists to the global config with `via="interactive"`. The env one-shot is read at exactly one site (daemon startup), grants `Full` for that process only, is never persisted, and is never applied to client-supplied cwds (which would make it daemon-wide).
- **Gateway surfaces** (behavior only when the gate is enabled — shadow mode never reaches them):
  - **Web (the one interactive surface)**: an initialize refused with the structured deny renders a trust CARD (`trustCard` ws event → `gateways/web/src/trustCard.ts`), showing the workspace path, sha256 prefix, and what trust grants (files, commands, network, teams). The operator picks full / read-only / deny; unknown or absent input resolves to DENY (safe default, mirroring the Rust `parse_trust_choice`). A grant performs an authenticated `trust.add` (`via="web"`) which persists to the global config AND refreshes the daemon's live trust view, then the page reloads and re-handshakes into the now-admitted workspace; a deny shows the clean blocked screen. No timeout auto-grant — the decision is always an explicit click.
  - **Telegram / WhatsApp / Feishu (fail-closed, deliberately cardless)**: the shared `DaemonConnector.discoverAndConnect` rethrows the structured deny instead of retrying, and the gateway exits with `workspaceUntrustedMessage` (ts-ipc `trust.ts`): what happened, the workspace, and the host-side remediation. NO inline approval on messaging surfaces — reflexive taps are exactly the failure mode the gate exists to prevent. Mid-run project switches surface the daemon's structured deny text in the chat error message.
- **IPC trust commands** (`trust.list` / `trust.add` / `trust.revoke`, TS parity per the router contract): reachable only through an already-authenticated transport (local Unix socket, token-gated web gateway — no per-method credential beyond the transport, matching every other config-affecting RPC). Grants/revoke persist to the GLOBAL config only (repo-local config can never self-grant) and refresh the daemon's live `trust_gate` view, so a web-card grant unblocks the very next initialize without a reload round-trip. `via` (`"web"` | `"gateway"`, validated, default `gateway`) is an audit label on the `trust.granted`/`trust.revoked` feed events — the security decision never depends on it. `trust.add` defaults to `read-only` scope (least privilege); the operator widens explicitly. This also closes the Phase-1 CLI write race for IPC callers; the direct CLI (`kervan trust add|list|revoke`) still writes the global config directly — **run `config reload` after CLI trust edits on a live daemon** (a daemon-side `config.set` before the reload rewrites the whole file from the daemon's in-memory snapshot and can resurrect a revoked entry).
- **Config isolation**: `trust_gate` is NOT in `PROJECT_OVERRIDABLE_KEYS`, so a repo-local `<cwd>/.kervan/config.json` cannot enable the gate, inject entries, or grant trust to itself; `trust_gate.enabled` is registered as `Privileged` global + `config.set` (`confirm: true`, #938), `trust_gate.allow_skill_scripts` and `trust_gate.trusted_workspaces` are rejected as known-but-global-only (their error names the owning tier). Daemon startup logs the gate state and config path, `initialize` returns `config_path` and `kervan_home` so the web gateway warns on split `KERVAN_HOME`, and `kervan trust list|add|revoke` prints `config: <path>`. Terminal display surfaces (card, block message, `trust list`) sanitize control bytes so a crafted directory name cannot redraw the operator's terminal at the moment of a grant decision.
- **Phase 3 status**: the SECURITY.md trust-model chapter, the events-feed UI for `trust.*` records (security-salient tone + distinct emoji badge whose tooltip carries the canonical path / scope in the web activity panel, `gateways/web/src/trustFeed.test.ts`), and fresh-install fail-closed seeding (#890: `trust_gate.enabled: true` when creating a new `config.json`, while existing configs keep their value) are DELIVERED. The enablement procedure for existing fleets lives in OPERATIONS_RUNBOOK.md ("Enabling the Trust Gate"). Still open: the TOCTOU gap between gate decision (canonicalized) and engine workspace (raw client path) — hand the canonical path to the engine or re-verify at enforcement; caching/wrapping the per-connection `git remote get-url` subprocess in `spawn_blocking` when enforcement is on; registry-preserving merge-on-save to retire the CLI `config reload` foot-gun.

### 15. 🪟 Platform Abstraction (`src/platform/`)

Single home for per-OS code so callers never branch on the target OS. Introduced for native-Windows support (Faz 1) with unix behavior frozen:

- **`paths.rs`** — local-socket resolution, one implementation for daemon and clients: `socket_dir()` is `$XDG_RUNTIME_DIR/kervan-sockets` when the runtime dir exists, else `<temp>/kervan-sockets` (created `0700` on unix); `fixed_socket_path()` prefers the flat `$XDG_RUNTIME_DIR/<name>` on Linux and `<temp>/kervan-sockets/<name>` elsewhere, returning `None` so the daemon falls back to its `kervan-cwd-<hash>.sock` path. On Windows the same logical names map onto named pipes `\\.\pipe\kervan-<file_name>`. A non-blank `KERVAN_SOCKET_DIR` overrides `socket_dir()` on every platform (consulted first; Linux's preferred flat fixed socket is unaffected), so a LocalSystem service and the installing user's CLI can be pinned to one rendezvous directory by `deploy/windows/install.ps1` — unset, unix behavior is byte-for-byte historical. `socket_fs_probe_supported()` states whether `Path::exists` is meaningful here (`false` on Windows named pipes); the client connect seam (`team_cli/client.rs::open_daemon_transport`) consults it so a Windows client attempts the pipe instead of fabricating absence, and `ipc::endpoint_display` names the `\\.\pipe\...` endpoint in connect errors. The client resolver (`team_cli/client.rs::resolve_daemon_socket`) additionally honors a non-blank `KERVAN_DAEMON_SOCKET` verbatim on every platform — client-side only (the daemon's bind never reads it), the hermetic seam that actually relocates a test's endpoint on Windows, where the pipe name derives from the socket file name alone and `XDG_RUNTIME_DIR` moves nothing (#910).
- **`perms.rs`** — `secure_dir`/`secure_file` (`0700`/`0600` on unix; no-op on Windows until the ACL phase). The session-persistence write path and the daemon IPC bind funnel their mode hardening through these.
- **`ipc.rs`** — dual transport over the `interprocess` crate (tokio feature): unix domain sockets on unix (filesystem-path local-socket name, post-bind `0600` socket file unchanged; the listener's drop reclaims the socket file, so a clean shutdown leaves no stale file while crash leftovers — no unwind, no drop — are still cleared by the startup liveness probe), named pipes on Windows — where `ipc_windows.rs` builds an explicit protected-DACL security descriptor when `KERVAN_PIPE_CLIENT_SID` is set (the installer pins the installing user's SID in the service Environment hive, #906): `SYSTEM` + `Administrators` full control plus one ACE for that SID, so the operator's standard session reaches the daemon while every other account stays kernel-denied; unset keeps the creating token's default DACL, and a malformed value (SDDL-injection guard) fails the bind loudly. One wire format (newline-delimited JSON-RPC); `IpcServer`/`IpcConnection` are transport-agnostic via `tokio::io::split`. One NDJSON frame cap of 64 MiB is shared with the TypeScript client (`MAX_FRAME_BYTES` in `ts-ipc/client.ts`), counted in UTF-8 bytes in both directions and parity-tested by `kervan-core/tests/ipc_frame_cap_parity.rs` (#1190). Inbound, every `recv_message` read goes through `ipc/frame.rs::read_bounded_line`, which applies the cap to newline-terminated frames and unterminated reassembly alike and fails with `IpcError::FrameTooLarge` without growing the buffer further; callers log and drop the connection since the request id of an unread frame is unknowable. Outbound, every `send_json` (responses, notifications, wrapping sends) refuses an over-cap frame with `InvalidData` before writing; the client likewise rejects `request`/`notify` before emitting a byte. The size is sized for the largest legitimate payloads — prompts, base64 attachments, tool-result round-trips — far below OOM territory. The IPC protocol, framing and unix permission behavior are invariants, not implementation details.
- **`ts-ipc/platform.ts`** (Faz 2, node side) — the TypeScript counterpart of `paths.rs` (neither file is a derivative of the other; the platform rule is shared): `getSocketDir`/`fixedSocketPath`/`pipeSuffix`/`resolveConnectPath`/`toConnectPath`, plus the win32 existsSync-skip rules — named pipes cannot be stat'ed, so `fsProbeSupported` implements the same platform rule Rust exposes as `paths::socket_fs_probe_supported` — both skip the `existsSync`/`Path::exists` probe on win32 (pinned by `ts-ipc/test-vectors.json` and each language's suite) — and gates filesystem probes, absence surfaces from the connect itself (`isDaemonAbsentError`, `connectUntilClosed`), and `IpcClient.connect` funnels every client surface through `toConnectPath` (identity on unix, so POSIX behavior is byte-for-byte unchanged). `getSocketDir` honors `KERVAN_SOCKET_DIR` first (non-blank wins verbatim), mirroring the Rust override so service and clients resolve the same metadata root, and `resolveDaemonConnectPath` mirrors the Rust client's fixed-first resolution — on win32 one-shot clients dial the fixed pipe directly (the daemon always binds it there) instead of missing it via the per-cwd fallback. Pipe-name derivation parity is pinned by the shared fixture `ts-ipc/test-vectors.json`, read at runtime by the TS suite and compiled into `paths.rs` via `include_str!` — adding a vector requires updating both suites in the same commit.

- **`ts-ipc/client.ts` connect lifecycle (`clientConnect.ts`, `clientNotifications.ts`, #1191)**: `connect()` tracks the in-flight socket synchronously — before the dial begins — so a concurrent call always reaches and destroys it: the superseded promise rejects with `Connection replaced`, its late `connect`/`error`/`close` callbacks are generation-fenced, and only the newest attempt settles. Every dial has a connect deadline (`connectTimeoutMs`, default 10 s, `0` disables) that rejects and destroys the socket instead of leaving the caller pending, and explicit `disconnect()` cancels an in-flight dial too. Disconnect handlers are generation-scoped and fire at most once per generation, including a fast-failed connect or timeout that never produced a live socket; `onDisconnect` now returns an unsubscribe like `onNotification`, so repeated reuse of one client need not accumulate handlers (a planned reconnect deliberately does not fire them — only daemon loss, failure and explicit disconnect do). Per-method notification chains keep exactly one tail while a handler is stalled and delete their map entry when that tail settles, so an awaiting handler retains one closure per method rather than one per frame. The socket factory and timer seam are injectable, and `clientLifecycle.test.ts` drives all of these races with fake sockets and a manual clock (no daemon, no real sleeps).

### 16. 🔒 Tool-Output Redaction (`engine/security.rs::redact_secrets`)

Every tool result, command output and exported trajectory row passes through
`redact_secrets` before anyone reads it (and again before it reaches a prompt,
a log or the wire). It is deliberately small — ten regex rules, a marker and a
merge — so its behaviour is stated here as it IS, not as an aspiration:

- **Patterns.** `Bearer <token>`, a `key = value` rule (`api_key`, `token`,
  `secret`, `password`, case-insensitive, `:` or `=`), `sk-…`, `ghp_…`,
  `github_pat_…`, `AKIA…` (AWS), `xox[baprs]-…` (Slack), basic-auth
  credentials in URLs (`scheme://user:pass@…`) and headers (`Basic <base64>`),
  and PEM private-key blocks (`-----BEGIN … PRIVATE KEY-----` plus its base64
  body lines; a bare header matches too, so an unterminated block still loses
  its marker). Adding a rule is the only way to widen what counts as a secret;
  the span logic below never decides _whether_ something is a secret.
- **Quote-aware key, whole-run value (#465).** The key may be wrapped in
  quotes (the common JSON shape, `{"api_key": "…"}` matches), and the value is
  the rest of the non-whitespace run after the separator, terminating on a
  quote — so base64 blobs with `+`/`/`/`=` padding, env-style
  keyword-prefixed assignments (`TELEGRAM_BOT_TOKEN=…`) and URLs with embedded
  credentials are masked as a whole instead of being truncated at the first
  `/` or `+`. Over-redaction of a non-secret run is accepted as the safer
  trade; only trailing sentence punctuation (`,.;:!?)]}`) is trimmed back off
  the span so surrounding prose stays readable. A quoted value containing
  whitespace is still best-effort: masking stops at the first space.
- **One input, union of spans.** All rules are matched against the SAME input
  text and the union of their byte spans is masked with `[REDACTED]`. A rule can
  no longer consume a prefix of a longer secret and hand the remainder back
  (`api_key: api_key=SECRET` used to leave `=SECRET` in the clear, #384).
- **Overlapping keyword scan.** The `key = value` rule is matched at _every_
  plausible start offset (an ASCII letter), not through `find_iter` — a
  non-overlapping scan never examines a pair nested inside another pair's value
  (`api_key: api_key: SECRET` used to leak the inner secret, #388). The span
  union then collapses the nesting into one marker.
- **Single pass for nesting.** Nesting resolves in ONE pass (pinned by
  `redaction_resolves_nesting_in_a_single_pass`); the loop only re-runs while a
  pass changed something, and `MAX_REDACTION_PASSES = 8` is a termination bound
  on adversarial input, never the mechanism.
- **Touching, not overlapping, spans stay separate.** Two neighbouring secrets
  keep two markers; only genuinely overlapping spans merge into one.
- **Fail-open by construction.** An unparsable/malformed input is returned
  unchanged rather than dropped, and masking never removes non-matched text:
  the function is a pure `&str -> String`.

A shared vector set (`ISSUE_465_VECTORS` in `security.rs`, mirrored in
`ts-ipc/logger.test.ts`) pins both the Rust and TypeScript redaction to the
same fixtures: quoted JSON keys, nested pairs, base64/URL values, env-style
assignments, PEM blocks and basic-auth headers must be fully redacted on both
sides. The TypeScript logger mirrors the span-union algorithm and adds two
shape-only rules for bare chat bot / app tokens (no keyword prefix); the Rust
side stays keyword- and credential-shape driven.

### 17. 📝 Structured Operational Logging (`src/logging.rs`)

All daemon-runtime lifecycle and warning lines across engine, API, fixture,
MCP, mesh, permissions, tools, and shared-client handlers are emitted through
`tracing` via the `log_lifecycle!` macro (`kind = "lifecycle"`), not bare
`eprintln!`. The macro preserves the operator-grepped message verbatim and adds
`session_id`, `client_id`, `run_id`, and `cwd` where the call site has them; it
never captures credentials or prompts. `logging::init()` installs one
process-wide subscriber at both entry points (`main.rs`, `kervan-team.rs`),
reading `RUST_LOG` (default `info`) and `KERVAN_LOG_FORMAT` once. Text lines
carry a `YYYY-MM-DDTHH:MM:SS.ssssssZ` prefix; JSON lines flatten fields to the
top level so `kind` / `session_id` / `client_id` / `run_id` / `cwd` are directly
queryable. Both layers write to stderr, which daemon mode redirects to its log
file; stdout program output is untouched. The shipped systemd unit and launchd
plist set `KERVAN_LOG_FORMAT=json`.

`logging.rs` unit tests install a thread-local subscriber with an in-memory
writer and assert the emitted bytes — timestamp, level, `kind`, structured
fields and verbatim wording — while `tests/daemon_logging_guard_test.rs` adds
both end-to-end JSON/text timestamp and reconnect-correlation behavioral checks
and a scoped production lint blocking bare `eprintln!` outside the CLI
operator surfaces.

CLI error paths and dedicated CLI modules (`main.rs` pre-daemon validation
exits, `bin/kervan-team.rs`, `mesh_cli.rs`, `skills_cli.rs`,
`skills_install.rs`, `trust_cli.rs`, `team_cli/`) stay on `eprintln!`: they
are operator-facing command output, not lifecycle telemetry, and must not be
hidden by `RUST_LOG`. (Session resume restoration was also split into
`src/ipc/lifecycle_resume.rs` so `src/ipc/lifecycle.rs` stays under 300 lines.)

### Provider-facing hygiene (#1195)

`gh pr list` uses the scalar `author` field (the nested `author{login}` selection is rejected by real `gh`), and `gh pr create` parses the printed URL for the new PR number then fetches full fields with `gh pr view`; `--json` is not a `pr create` flag. Provider error bodies are scrubbed before entering `ApiError` (and therefore IPC events and gateway rendering), `Retry-After` is scrubbed and truncated before logging, and unsupported non-PDF document attachments are visibly rejected instead of replaced by a silent stub. Both provider adapters now run those steps through a `WireScrubber` built from the daemon's loaded `KervanConfig::wire_secret_values()` (#1220), not `WireScrubber::default()`: credential-shape patterns alone cannot redact a configured non-pattern secret that a provider echoes in a 4xx body. The daemon installs it via `UnifiedClient::with_scrubber`, with a runtime test exercising both enum arms. When the active profile has no `api_key`, the resolved `OPENAI_API_KEY` / `ANTHROPIC_API_KEY` value is added to that same exact-secret list before either scrubber is built, so an env-sourced credential echoed by a provider is redacted too. Runtime tests reflect a config secret and an env-sourced key from a local 400 endpoint through the adapters and assert `[REDACTED_SECRET]` in the resulting `ApiError`. Mid-stream `error` frames on an otherwise-200 SSE stream (#1250) go through the same scrubber before becoming `ApiError` in both adapters — Anthropic `sse_stream` (including the EOF flush of a trailing unterminated frame) and OpenAI `normalize` (scrubbed before the 200-char truncation, so a secret straddling the cut cannot leak as a partial fragment) — with local-SSE-server regression tests asserting the marker is present and the raw configured secret absent.

### Scrubbing on telemetry and search paths (#1187)

Telemetry writes and `telemetryEvents` reads use the collector's installed `WireScrubber` (including configured exact secrets), not `WireScrubber::default()`, including the shared-client fallback collector, which now reads secrets from the daemon's loaded config instead of reloading (and possibly writing) one. Catalog excerpts are canonicalized and re-checked against the workspace root before reading (an in-tree symlink cannot escape), and emitted search snippets plus content-derived result fields (`name`, `description`, `path`) pass through the configured scrubber; structural routing fields (`urn`, `project`, `category`) are left intact.

## See also

- [Mesh mailbox interim-state (PR #129 fold-in)](mesh-mailbox-interim-state.md)
- [Mesh CAS interim-state channels (PR #128 fold-in)](mesh-cas-interim-state.md)
- [Event wakeups](EVENT-WAKEUPS.md)
- [Multi-agent teams](TEAMS.md)
- [Permission system](PERMISSIONS.md)
- [Important files tour](IMPORTANT_FILES.md)
- [Configuration reference](CONFIGURATION.md)

## Bundled-skill installer (#372)

`kervan-core skills install --bundled --source <dir> [--force] [--json]`
subcommand, implemented in `kervan-core/src/skills_install.rs` (pure algorithm)
and `kervan-core/src/skills_cli.rs` (flag parsing + report rendering). Both
platform installers call it; **neither reimplements it** —
`install.sh` step 7 and `deploy/windows/install.ps1` step 2b only pass
`--source`/`KERVAN_HOME` and relay the exit code.

### Algorithm

1. Resolve target = `<state root>/skills` via `brand::state_dir("skills")`;
   the state root is `KERVAN_HOME` when set (trimmed, blank = unset), else
   `$HOME/.kervan` under `HOME`/`USERPROFILE`, so the installer always pins
   `KERVAN_HOME` to the exact root it means — and with none of them set there
   is no target and the install is refused (#669).
2. Read the marker fail-soft (`read_marker_fail_soft`): absent/unparsable →
   treat every on-disk entry as user-owned.
3. Enumerate the source tree: each directory (with `SKILL.md`) is a
   `kind: "dir"` skill, each top-level `*.md` is a `kind: "file"` skill.
4. Per entry, compare three hashes (source / marker / on-disk):
   - no on-disk entry → **install**,
   - on-disk == marker (unmodified) and source == on-disk → **current** (no
     write),
   - on-disk == marker (unmodified) and source != on-disk → **install**
     (upgrade in place),
   - on-disk != marker but source == on-disk → **adopt** (#379): an interrupted
     run already swapped the shipped content in and died before the marker was
     rewritten, so nothing is copied and the shipped digest is recorded; reports
     **current**. Only reachable for a name the marker knows — an unmarked entry
     stays a **conflict** even when its bytes match,
   - on-disk != marker and source != on-disk (operator edit) → **preserve**:
     skip + copy to `skills/.bundled-backup/<UTC ts>/<name>`, old marker entry
     kept,
   - on-disk exists but is not in the marker → **conflict**: left untouched,
   - `--force` → **forced**: back up then overwrite.
5. Write the marker atomically (temp file + rename) with the source hashes of
   everything it now owns.

### Crash, concurrency and empty-source hardening (#377)

`decide()` classifies purely by content hash, so it cannot distinguish the
installer's own partial write from an operator edit — the writer must therefore
never publish a partial entry:

- the whole run holds `<KERVAN_HOME>/skills/.kervan-bundled.lock`
  (`flock(2)` on unix, released by the kernel if the process dies; a no-op on
  non-unix targets, where stage+rename alone carries the guarantee). A second
  run waits up to 10s and then fails with the lock path — it never interleaves;
- each skill is copied into a sibling `<name>.kervan-stage-<pid>` (dir) or
  `<name>.md.kervan-stage-<pid>` (flat) and then `rename`d into place, so the
  live entry is always the old content, absent for an instant, or the new
  content — never a mix of the two. An existing directory skill is renamed to
  `<name>.old-<pid>` first (and restored if the swap fails), which is where that
  sub-millisecond absent window comes from (`RENAME_EXCHANGE` is not used); the
  content is always installer-owned, so the next run restores or re-installs it.
  A flat skill is renamed straight over the file (atomic on POSIX and NTFS), so
  it has no window at all;
- the marker is written once, after the swaps, so a crash in between leaves the
  shipped content on disk with the previous digest recorded. The next run
  repairs that skew instead of misreading it as an operator edit: when the
  marker _has_ an entry for the name and the on-disk content equals the shipped
  content, the run **adopts** it — records the shipped digest, copies nothing,
  reports `current` — and later releases upgrade normally (#379). An entry the
  marker does not know is still a `conflict` even if its bytes match, so a
  user-authored skill is never silently adopted;
- remnants of a crashed run (`*.kervan-stage-<pid>` / `*.old-<pid>`) are swept
  at the start of the next run, so the garbage can neither accumulate nor become
  a visible skill. The sweep is ownership-checked (#390): a remnant is only
  removed when the entry name it shadows is a source skill of this run or a name
  the marker already records, so an operator skill literally called
  `alpha.old-1234` (or a flat `beta.md.kervan-stage-1234`) is left alone. Every
  removal is logged — `kervan skills install: swept leftover '<path>'`;
- a source tree that yields **zero** skills is a hard error and writes nothing
  (no marker, no skills), because an empty marker set would demote every
  installed builtin to a later `conflict`.

### Marker schema

`<KERVAN_HOME>/skills/.kervan-bundled.json`:

```json
{
  "version": "<release version>",
  "skills": { "<name>": { "kind": "dir|file", "sha256": "<hex>" } }
}
```

Keys are sorted for a stable diff; a directory skill's `sha256` covers its file
tree (see `hash_dir`). `skills_install::bundled_names()` exposes the name set to
discovery, which tags those entries `source: builtin` in `kervan skills status`
(`docs/CONFIGURATION.md`).

### Consuming the marker in the prompt (#372)

`startup.rs` no longer hard-codes companion-skill names in the team rubric.
`build_skill_prompts` collects the resolved skill names from the same gated
discovery the `# Loaded Skills` catalog uses, and `build_team_guidance_prompt`
renders the `Domain Skills & Modular Guidelines` bullet from
`DOMAIN_SKILL_HINTS` filtered by that list. Nothing resolved → no bullet at
all (no dangling `Skill(skill: "...")` references, which is what a
skill-less Windows install used to emit).

### Runtime observability: `sessionsList`, `health`, crash artifacts (#776/#777/#807)

`kervan-core/src/engine/session_snapshot.rs` is the single sampling point for
both new RPCs. `sample()` snapshots `SessionRegistry::live_sessions()` once per
call; `sessionsList` asks for per-session rows (cwd/model from the engine,
`turn_busy` sampled last, like `session.info`), while `health` asks for
aggregate counts only and never waits on an engine read: models come from the
non-blocking `try_engine_read()`, including the model attached to a newly
recorded stall, so `kervan diag` renders it even while a turn holds
`engine_write()`. Field names mirror `session.info` so the two surfaces use one
vocabulary.

`sessionsList` is strictly read-only and post-handshake: its rows carry
per-session cwd/model, so it must not bypass the workspace trust gate. It calls
`SessionRegistry::list_persisted_sessions()` to merge on-disk entries, bounded
to the newest `MAX_PERSISTED_SESSIONS`; live rows always win over their
persisted snapshot. `kervan sessions [--json]` is the CLI surface.

`health` is served **pre-handshake** through the `RecoveryRpc` allowlist in
`src/recovery.rs`, alongside `config.reload`, so it answers when the session
path is wedged. The payload is daemon-wide counts (uptime, version, live session
and attached-client counts), the retention counters, the stall ring and the
crash summary below — no cwd, session messages or config. It does carry models,
sampled without waiting on the engine: `session_models` lists per-session
id/kind/model/`turn_busy` snapshots, and each stall incident records the model
observed when it crossed the threshold. The crash message is the
already-scrubbed first line of a panic this uid's own process wrote, so the
allowlist argument in `recovery.rs` still holds.
The daemon-wide reload rate limiter applies only to `config.reload`, so health
polling cannot starve the trust-gate remedy.

Both payloads also carry a `schedulers` block (#1105) sampled from the
stateful kit handles at the daemon paths: cron job/enabled counts, in-flight
runs and the age of the most recent enabled fire (`last_fire_age_secs`, null
until one fires), wake lifetime fired/skipped totals, running background
tasks with the oldest running age, and live team runs with their running-agent
count. Every probe reads existing counters under at most two short locks,
taken in sequence — cron's two mutexes, the teams' two separate read-lock
passes (not one atomic snapshot), tasks' one read pass, and wake's lock-free
atomics; nothing new is stored, and an unwired handle reports
zeros, so the block is always present. It is the same local-IPC trust class as
`sessionsList` — aggregate counters only, no job prompts or task results.

#### Session-registry retention (#805)

`engine::session_maintenance` is the production caller the archive path never
had. The archiver existed behind two wrappers, `SessionRegistry::archive_stale`
and `::archive_stale_default`, which had no callers of their own (both were
deleted here, along with the unguarded `archive_stale_sessions` entry point);
nothing outside tests called them, so the registry index grew forever and
`sessionsList` faithfully reported dead sessions. `spawn_pruner` (from
`start_background_tasks`) runs one pass immediately — a restart is exactly when
the index most wants pruning — and then one per `session_prune_interval_hours`,
re-reading the policy each tick so `config.reload` applies without a restart.
Each pass runs as its own task, so a panicking pass is logged and the loop
survives; a pass that _hangs_ is not covered by a watchdog — it would hold the
registry lifecycle lock and stall session creation until it returned, which is
the daemon-level watchdog's job (#802), not this module's. The walk itself runs
on the blocking pool, so no async worker parks on file I/O.

**What "archived" means.** A pass moves the session's whole footprint —
`<id>.json`, `<id>.jsonl`, `<id>.memory.md`, `<id>.baseline.json` and the tool
results directory — into `sessions/archive/`, then removes the row from
`registry.json`. Nothing restores from `archive/`: an archived session is no
longer listed and `--resume` will not find it. That is the retention policy the
documented window describes. A load that resolves to an archived id is now
reported as such (`SessionLoadError::Archived`) instead of silently creating an
empty session, and the daemon logs that distinction when it re-creates the id.
`archive/` is pruned on the same cadence as the live index: generations whose
newest artifact is older than `session_archive_max_days` _since it entered the
archive_ are deleted, at most a bounded batch per pass, so the archive no longer
grows without limit. The move stamps a fresh mtime, so a just-archived
generation always gets its full window even when
`session_archive_max_days < session_retention_days` (#861).

Age is a heuristic about absence, so a pass holds the registry lifecycle lock
(the one `get_or_create_with_restore` takes before it loads a snapshot), then
snapshots `SessionRegistry::live_session_ids()`. Holding it across the archiver
walk is
deliberate: a restore cannot interleave. The price is that session creation
queues behind the walk — one `stat`/`rename` per row, once per cadence and once
at startup. A row whose id matches a
session this process holds in memory — idle, with attached clients, or
mid-turn — is skipped regardless of its timestamp, and the lifecycle lock is
what stops a restore from slipping in between the snapshot and the walk (which
would have archived a row the client was at that moment loading, leaving it
with an empty session). The same keep set protects orphan `*.jsonl`
transcripts: an open session whose index row is already gone must not lose its
transcript either. The set is process-scoped, so a daemon takes an exclusive
`daemon.lock` in the state root at startup: a second daemon against the same
root fails closed instead of archiving sessions it cannot see. The retention
pass also skips entirely while another daemon holds that lock. The lifecycle lock is also held while oversized live transcript candidates are
snapshotted and their idle sessions are reserved for the byte bound; it is
released before the blocking transcript rewrite and archive deletion begin, so
a large prune cannot block live session creation (#861) or hold the registry
lock across filesystem rewrites.
The authority is
a kernel lock held for the guard's lifetime — `flock` on Unix and `LockFileEx`
on Windows — so a crashed daemon's stale pid hint cannot block a restart or
open a reclaim race; the pid inside is only a human-readable hint.
A refused start names only what the lock file can prove: `this process`, another
daemon`'s pid, or a process `daemon.lock` does not name — a held lock whose hint
names no live pid is reported as exactly that, never as a daemon nobody can find.

Two further rules keep the pass from stalling on its own garbage. A row whose
id is re-created after archiving (ids are stable: `<cwd-hash>-<client>`) is
archived into the next free generation (`<id>.1.json`, …) instead of failing on
`AlreadyExists` forever; the "free" check uses `symlink_metadata`, so a dangling
link in `archive/` cannot wedge it either. And a row that no timestamp can date
is **only** dropped when its whole footprint is gone: `memory.md`,
`baseline.json` and the tool-results directory count as artifacts, because
dropping the row while leaving those behind would hand the next session with the
same id the memory of the one just declared dead.

`session_retention_days` (default 7), `session_archive_max_days` (default 30),
`session_prune_interval_hours` (default 6) and `session_transcript_max_bytes`
(default 16 MiB) are registered at the `global` and `config.set` tiers only, so
a workspace config cannot rewrite either window or the transcript bound over
the daemon's state root. `0` in any slot is accepted and substituted with the
documented default, and each window is clamped so an absurd `u64` cannot reach
the archiver's `i64` day arithmetic as a negative duration; the transcript
limit is clamped to `1 MiB..=1 GiB`.

`SessionRegistry::prune_stats()` records `pruned_total`, `last_batch` and
`last_prune_at`. The count is "session ids archived": registry rows removed
**plus** stale orphan transcripts moved out of the sessions directory. It is
process-scoped — after a restart the index is already pruned, so a lifetime
total would describe work this process did not do — and `last_prune_at` means
"last attempt", advancing even on a failed pass so `health` can tell "ran,
archived nothing" from "never ran". Both `health` and `sessionsList` report the
counters, and `kervan sessions` prints them once something has been archived.

`telemetry.db` (`engine/telemetry/`) records P2/P3 turn and tool observability (#799, #800, #814): idempotent `ALTER TABLE` migrations extend `turns` with `outcome`, `error_code`, `model`, and serialized `tool_calls` (populated across normal completions and terminal abort/budget/timeout/error paths via `query_loop`), alongside `tool_health_state` (persisted `ToolHealthTracker` records loaded on daemon boot) and `tool_health_events`. Each `tool_calls[]` entry carries a `kind` (`normal`/`aborted`/`blocked`): aborted tools and health-blocked refusals are excluded from per-tool usage counts, while an aborted turn is recorded as `TurnOutcome::Aborted` and counts in `aborted_turns`, not `failed_turns`. `TelemetryRetentionPolicy` (`telemetry_max_rows` default `50000` clamped `100..=1000000`, `telemetry_retention_days` default `90` clamped `1..=3650`, `0` degrading to default, global `config.set`-only) prunes at daemon open and every 100 recorded turns. The `telemetryEvents` RPC merges turn and tool-health events via a SQL keyset cursor through `WireScrubber` DLP, and `RecoveryRpc` exposes `telemetryStats` (with optional `since`), `telemetryTrends`, `telemetryExport`, `telemetryEvents`, and `telemetry.setEnabled` for the sessionless `kervan telemetry` CLI. The promise guard's measurement (#1058) rides the same store: nullable `turns.nudge_trigger`/`nudge_text_chars`/`nudge_user_is_question`/`retry_had_tool_call` columns (idempotent `ALTER TABLE` migrations, no backfill — a row without a trigger is an ordinary turn) are stamped on the retry turn's row, and `telemetryStats` aggregates them into always-present `promise_nudges_by_trigger` counts and `promise_nudge_retry_tool_calls` (0 when nothing fired); the same four fields ride `telemetryEvents` turn rows, absent on ordinary turns. Spawning-path attribution (#1106) rides the same pattern: a nullable `turns.origin` column (`cron`/`wake`/`task`/`team`/`fixture`, idempotent migration, no backfill — NULL is an ordinary user-driven turn) derived at record time from stamps the spawning paths already write (`team_id`, `task_id`, the cron/wake headless `agent_label` + `{label}-{uuid}` session id), so no manager threading was needed. `telemetryStats` aggregates `turns_by_origin`/`tokens_by_origin` (NULL-origin turns excluded — the unattributed remainder is `total - sum(by_origin)`), `telemetryEvents` turn rows carry `origin` when attributed, and `session_kind` recognizes the same `cron-`/`wake-` session-id prefixes. Turn latency and retry telemetry (#1167) rides the same idempotent migrations: nullable `turns.first_token_ms` (ms from the logical turn's first API request start — header latency and retry backoff included — to the first assistant token; NULL when no token arrived) and `turns.attempts` (`INTEGER NOT NULL DEFAULT 1`, counting retries/fallbacks, values below 1 stored as 1, legacy rows defaulting to 1). `query_loop` tracks attempts per logical turn across retries and stamps both on completed tool/text turns and terminal abort/timeout/error rows (body timeout records `error_code = 'stream_timeout'`, operator abort records `aborted`); `telemetryEvents` turn rows carry `first_token_ms` and `attempts`. `telemetryStats` aggregates nearest-rank TTFT percentiles `ttft_ms_p50`/`ttft_ms_p90`/`ttft_ms_p99` over non-null `first_token_ms` rows in the `since` window (always present, `null` with no samples) plus `ttft_sample_count`, and `kervan telemetry stats` renders `TTFT: p50 …ms · p90 …ms · p99 …ms (n=…)` (`n/a` when empty).

**Compaction persistence (#1171).** Memory compaction mutates the engine's
message vector; before this change the append-only transcript and snapshot were
never rewritten, so a restart or transcript fallback resurrected every message
the compaction removed. Every path that successfully shrinks history now calls
`engine::transcript_persist::persist_compacted_transcript`: pre-query
`Compact`/`SessionMemory`/`TailTrim` plans, manual `/compact`
(`QueryEngine::compact`), mid-loop `compact_messages`,
`context_overflow_compact`, failover `apply_reactive_compact`, and the
mid-loop session-memory compact wrapper. The transcript is serialized from the
compacted messages (system messages such as the `CompactBoundary` summary are
written as `SystemEvent` entries carrying the full message, and restored by
`rebuild_messages_from_transcript`), rewritten atomically under the persistence
lock via temp-file + rename, and an existing `<id>.json` snapshot is updated in
the same step. Pre-query persistence omits the just-pushed trailing user prompt
because the query loop appends it when it opens the writer; `TranscriptWriter`
reopens the path per append so a rewrite is visible to subsequent turns.
Micro-compact clears payloads in the in-memory message vector (ordinary
turn-end snapshot persistence can still serialize those placeholders). Before a
compaction rewrite serializes messages, `transcript_persist` restores cleared
assistant messages (by uuid) and tool results (by tool-use id) from the
pre-rewrite transcript, provided that transcript has the entry. Tool results are
recovered from both `ToolResult` entries and the `tool_result` blocks of
rewritten `UserMessage` entries (the shape `entries_from_messages` writes for
user tool-result messages after the first rewrite). A payload cleared only in
memory with no prior transcript entry remains a placeholder; the byte-bound
path may still truncate or replace oversized content with an explicit marker.
The transcript and an existing snapshot are each rewritten with atomic
temp-file + rename, but they are separate persistence-lock critical sections
(transcript first, then snapshot), so a crash or concurrent persist between the
two writes can leave one artifact ahead of the other until the next turn-end
persistence or compaction.

**Live-transcript byte bound (#1171).** The same retention pass scans live
`<id>.jsonl`/`<id>.json` candidates above `session_transcript_max_bytes`
(default 16 MiB, clamped `1 MiB..=1 GiB`, `0` degrades to default,
global/`config.set` only) before taking the registry lifecycle lock. Under the
lock it snapshots live sessions, gives each idle live candidate a maintenance
submitter sentinel, and records a registry-level reservation for every candidate
it will rewrite (on-disk candidates without a live session included);
non-candidate live sessions keep accepting turns, and mid-turn candidates are
skipped and retried next pass. The lifecycle lock is dropped before the blocking
`session_transcript_maintenance` rewrite. While the rewrite runs,
`get_or_create_with_restore`, `switch_client`, and last-client cleanup wait for
a reserved id's reservation to clear instead of restoring or persisting over
the rewrite; the sentinels and reservations live in an RAII guard moved into
the blocking rewrite closure, so cancellation or panic releases them once the
rewrite returns (`skipped_live_sessions` counts busy candidates). Each
oversized session is compacted to a target of half
the limit: messages are shrunk first (individual messages capped at
`min(limit/4, 512 KiB)`; oversized text/attachment/thinking content is truncated
or replaced with an explicit marker, and a tool-bearing message whose payload
still exceeds the cap has the payload replaced with a short marker in place —
the `tool_use`/`tool_result` blocks and ids are kept so the pair stays valid —
and when the newest retained tool unit alone exceeds the tail budget its
largest payloads are marker-truncated the same way, so the rewritten file
satisfies the bound instead of being reloaded and re-shrunk on every pass
(#1184)), then the newest
messages fitting the tail budget are kept as whole tool units — a user
`tool_result` keeps its matching assistant `tool_use` turn in the same unit — and
pre-existing orphan `tool_result` blocks are stripped; a `CompactBoundary`
system message records the number of omitted/truncated messages. A valid
snapshot stays the source when it is at least as new as the transcript; a newer
transcript is preferred so a lagging snapshot cannot drop its tail, and a
corrupt snapshot is rebuilt from the transcript plus its registry metadata (or
removed when no registry row exists) so it cannot be recompacted every pass. A
newer compacted snapshot repairs a stale oversized transcript even when its
messages already fit the target (for example after a crash between the snapshot
write and the transcript rewrite), while a rewrite whose target entries equal
the current transcript is skipped instead of churning every pass; a snapshot is
only rewritten when its compacted messages differ from what it holds, and a
message counts as truncated only when its serialized content actually changed.
The existing snapshot is rewritten with the same compacted messages and the
transcript is atomically rewritten; per-session lifecycle logs record bytes
before/after and omitted/truncated counts. The bound rewrites files only: an
idle session still
loaded in the daemon keeps its older in-memory messages, so its next turn's
snapshot persistence can re-grow the snapshot until the next pass or
compaction.

Every pass with a state root — including the no-op and other-daemon-skipped
cases — ends with an unconditional `log_lifecycle!` line
`[session-maintenance] prune pass complete` carrying `pruned`, `pruned_bytes`,
`compacted_sessions`, transcript bytes before/after/reclaimed,
`dropped_messages`, `truncated_messages`, `skipped_live_sessions`, and archive
counts/bytes. A rootless pass logs `[session-maintenance] prune pass skipped: no
state root` and returns before that summary. Earlier success logs said "archive
within the retention window" or "archived stale session rows" without the word
`prune` or any byte totals, so an operator grepping the journal for "prune" saw
zero lines even while passes were running; the summary now makes "ran, nothing
to do" distinguishable from "never ran".

`telemetryStats` also carries an optional `shell_usage` aggregate (#886) sourced from the `shell_usage` table, which — unlike `turns` — is **not** `since`-filtered and is not pruned by `TelemetryRetentionPolicy`. It stores **counters only** (`program`, `shape_mask`, `invocations`, `last_used`) with no command text or arguments: programs are the basenames of every simple command in a Shell chain, derived at the tool-call boundary from the model's `tool_uses` (so `Shell` **invocation attempts** count, including calls later denied or failed — deterministic and result-independent). Program extraction strips heredoc bodies (through the terminating delimiter, or to end-of-input when unterminated — a body line's first token is never counted, because bodies routinely carry secrets), `$((...))` arithmetic and redirection clauses first, then splits segments; an unquoted `$(...)` body is still counted as its own command. Heuristic false negatives are acceptable and documented: an interpreter payload (`sudo sh -c '…'`) is recorded as `sh` without re-parsing its `-c` string, and a Windows `pwsh` command records `pwsh` with shape heuristics only. Each name is bounded to `^[a-z0-9._+-]{1,32}$` after `WireScrubber` DLP — re-applied at the store write path with the daemon's secret-aware scrubber (`KervanConfig::wire_secret_values()`, the same exact-secret list the wire scrubber uses), so a configured secret can never land in `telemetry.db` (anything else that misses the charset, including a secret-shaped argv0, collapses to `other`), and `programs[]` is capped at 50. Shape bits are non-exclusive (pipe, redirect, substitution, subshell, control_flow, background, chain); a shape's `invocations` total counts **program-occurrences**, not Shell calls (one `git status | head` call contributes 2 to `pipe`). `programs[]`/`shapes[]` totals are over the loaded rows (top-1000 by usage), not a literal lifetime sum once the store exceeds 1000 `(program, mask)` rows.

`engine/log_sink.rs` governs daemon stderr placement (#813): under systemd
(`JOURNAL_STREAM` / `INVOCATION_ID` set), `setup_daemon_stdio()` keeps stderr
attached to journald (`log_sink: "journal"`) and sends stdout to `/dev/null`
instead of diverting stderr to tmpfs. When detached (or spawned by the Windows
Service wrapper), it rotates and opens `<state root>/logs/daemon.log` via
`brand_home::state_path` (`8 MiB` threshold across `.1`..`.3` generations, `0600`
on Unix; runtime rotation runs lazily during `health`/`sessionsList` probes). Both `health` and `sessionsList` surface `log_sink`, `log_path`,
`log_bytes`, and `log_rotated_at` through `extend_payload`. The daemon marks
each child process it spawns that should share the same log destination with
`KERVAN_INHERITED_LOG=1` (`main.rs`); on re-entry `engine/log_sink.rs` treats
that marker as "append to the already-rotated daemon log" instead of rotating
again, so a detached daemon and its children write one contiguous stream. It
is internal plumbing, not an operator knob — don't set it by hand.

`logging::install_panic_hook()` (called from `main.rs`) writes a JSON artifact
at `<brand state root>/crash/<timestamp>-<pid>.json` on panic, placing
`version`, `pid`, `timestamp`, `message`, and `role` **before** `backtrace` so a
256 KiB bounded body read still recovers the summary even when a debug-build
async backtrace exceeds the cap (#823). The state root is resolved once at
install time via `brand_home::home_opt()` (`install_panic_hook_in` injects it
for tests), so a process with no state root writes nowhere and a later root
change cannot redirect the hook. Production writes `role: "bin"`; the injected
test hook writes `role: "test"`, which the reader below ignores. The hook never
unwraps, runs the message and backtrace through the wire credential scrubber,
writes the artifact with operator-only permissions, and still calls the
previous hook. Persisted rows are bounded.

Self-monitoring & diagnostics (#802, #803, #804, #806, #844, #845, #850) extend
the shared snapshot sampler (`engine/session_snapshot.rs`) rather than
maintaining parallel counters: `turn_progress` tracks monotonic
`turn_started_at`/`last_progress_at`, per-session cumulative tokens/cost, a
bounded current-tool slot (name and start instant only — never arguments or
output), and single-episode stall warnings (governed by global-only
`turn_stall_threshold_secs`, default `300s`) feeding a bounded 16-entry
`StallIncidentRing`. A tool in flight suppresses the turn-stall clock (a long
`Bash` call is progress on the model axis); a tool past its 300s budget plus 30s
grace sets the distinct `tool_overdue` flag instead. `process_stats` samples
`/proc/self` (`#[cfg(target_os = "linux")]` only) for RSS, CPU seconds, open FDs,
and threads, and derives a bounded-window `cpu_pct` (reported only once the
window is at least one second, so a tiny delta cannot read as thousands of
percent), a nearest-rank `loop_lag_p99_ms` from a 100ms probe, and
`runtime_starved`, alongside the daemon `pid`; `sd_notify` sends dependency-free
`READY=1`/`RELOADING=1`/`WATCHDOG=1` datagrams over `NOTIFY_SOCKET` and withholds
`WATCHDOG=1` when every active turn is stalled or has an overdue tool; and
`task_dump` handles
`SIGUSR1`/`SIGQUIT` by atomically overwriting `<state root>/diag/task-dump.json`
(`0600`, scrubbed via `WireScrubber`, omitting `cwd`/prompts/secrets). `console-subscriber`
remains omitted by default due to gRPC/tokio-unstable overhead. On the web surface,
`sessionsList` is allowlisted read-only with empty params (`rpcAllowlist.ts`,
`rpcParams.ts`) for `public/livePanel.js`.

`engine/crash_report.rs` is the reader (#807, hardened in #817–#823): the hook
wrote these files and for a while nothing on the next boot looked at them.
`scan()` runs once when `SharedState` is built (`startup.rs`) so
`start_background_tasks` can announce any unannounced newest artifact in the
journal — one `WARN` carrying the fault's first line, only when that newest
artifact is one no boot has reported yet, so a restart loop does not echo the
same warning forever — and record **that one** name in `<crash dir>/.reported.json`
(temp + rename, logging a warning if the marker write fails; #820). `health`
re-scans `crash/` on demand (`spawn_blocking`) so crashes from sibling one-shot
`kervan-core` runs appear immediately without a restart (#819), without touching
the boot-only journal announcement or marker. Artifacts whose body carries
`role: "test"` (written only through the injected test hook) are skipped, so a
`#[should_panic]` test in a parallel run cannot be reported as the operator's
last crash; older artifacts without a `role` field stay visible. Four rules
shape the reader:
**its own files only** (`artifact::is_artifact_name` matches exactly
`YYYYMMDDTHHMMSS.mmmZ-<pid>.json`, the shape the panic hook emits; a
stray `notes.json` sorts after a real artifact and would otherwise become "the
last crash" and bury the real one permanently — and the name's fixed width is
what makes lexicographic order chronological), **shallow with bounded memory**
(one streaming `read_dir`, no recursion, at most 4096 entries visited — setting
`scan_truncated: true` when exceeded (#818) — the marker keeping at most 64
names, and the body read capped at 256 KiB with top-level prefix recovery when
`backtrace` overflows (#823); `symlink_metadata`, so a symlink is skipped rather
than followed out of the directory), **non-destructive rotation** (only
artifacts whose names are still in the marker and past the newest 32 `.json`
files are folded into `crash/archive.jsonl`, which itself rotates to
`archive.jsonl.1` at 4 MiB; an unreported artifact is never removed even when it
is older than a reported one, a name that aged out of the capped 64-name marker
is kept because it can no longer be told apart from an unreported artifact, and
failed archive writes leave originals intact; #817, #1196), and
**small and scrubbed** (timestamp, pid, version and a message line, stripping
Unicode `Cf` bidi/zero-width format controls (#821) before scrubbing through
`WireScrubber` — the hook scrubbed on the way in, but the journal and the
pre-handshake `health` reply are read as safe channels — capped at 240 characters
_including_ the ellipsis, and cut at the first control character rather than at
the first `\n` — a bare `\r`, an `ESC[2K` or a `U+2028` separator repaints a
terminal or a `journalctl` pane as effectively as a newline does, and a message
that _starts_ with one of those is reported as unavailable instead of printed
from the middle of an escape sequence; the backtrace stays on disk where it is
worth reading). `health` carries three crash keys: `last_crash`,
`crash_artifacts`, and `scan_truncated`: whether a crash is _news_ is answered by
the journal line alone. A missing, empty or unreadable crash directory is
silence, not an error — nothing crashed is the normal case, and `last_crash` is
then an explicit `null` rather than an absent key. Everything is derived from
the file name when the body is unparseable, so a corrupted artifact still names
a time and a pid.

### 📏 File-Length Ratchet (`scripts/check-file-length.mjs`)

Production source files (`*.rs`, `*.ts`, `*.tsx`, minus `*.test.ts(x)` and
`kervan-core/tests/`) are capped at 300 lines. Files already over the cap are
pinned in `scripts/file-length-allowlist.json` and may only shrink from there:
`--update` lowers or removes entries but refuses to raise one or add a new one,
so growth needs an explicit `--override <path> --reason "<why> (#NNN)"` recorded
next to the number. The sum of every entry is capped by
`scripts/file-length-budget.json` (`max_total_lines`), raisable only through the
separate `--raise-budget <n> --reason "<why> (#NNN)"` flag, so accepting growth
in one file means giving up room elsewhere. Rules, commands and the
what-to-do-when-you-need-a-bigger-file path: [`docs/FILE-LENGTH.md`](FILE-LENGTH.md).

`scripts/check-function-length.mjs` applies the same one-way ratchet to
**functions**: a brace-counting extractor measures Rust and TypeScript function
bodies, `scripts/function-length-allowlist.json` pins every grandfathered
function, and CI fails on a new over-limit function or growth past a recorded
count. `node scripts/check-file-length.mjs` runs both checks. Rules and the
remaining debt: [`docs/FUNCTION-LENGTH.md`](FUNCTION-LENGTH.md).

## Fixture schedule and template confinement (issue #1186)

`FixtureEngine::fire` persists `last_run` only when the dispatch outcome reports `ok: true`: gate declines, `ok: false` outcomes and caught dispatcher panics still emit their fixture events, but do not consume a schedule slot. Evolution rating rewrites go through `fs_atomic::write_atomic`, so a crash cannot truncate the trajectory store. `file:` templates are confined by canonicalizing both the fixture base and the target and re-checking containment, so an in-tree symlink cannot read outside the fixture directory.

## Desktop shell bridge (kervan-desktop, #1240)

`kervan-desktop` is a Tauri v2 Cargo workspace member that reuses — never
reimplements — the two seams the web gateway already owns: daemon discovery
(`kervan_web::discovery`, fixed socket + legacy meta scan) and the
`kervan_core::platform::ipc` transport (UDS on unix, named pipe on Windows).
`DaemonBridge::connect_discovered` splits the connection with
`IpcConnection::into_split`: one reader task forwards every inbound JSON-RPC
message (responses, notifications, server requests) into an mpsc channel that
a Tauri `Channel` forwarder streams to the webview, while outbound frames go
through the shared `Arc<Mutex<IpcWriter>>`. The bridge is Tauri-free so its
tests run hermetically against a fake daemon bound in a tempdir. The bundle
`version` in `tauri.conf.json` is the two-digit-year form of the workspace
CalVer (2026.12.2 → 26.12.2): WiX/MSI rejects a major component above 255,
so the full CalVer cannot be used there; `release-sync-version.sh` derives and
stamps this file alongside `kervan-desktop/Cargo.toml` and `Cargo.lock`.

Least privilege is enforced in two layers: `build.rs` allowlists exactly four
commands (`daemon_connect`, `daemon_send`, `daemon_close`, `daemon_status`) via
`AppManifest`, and `capabilities/default.json` grants the main window an empty
permission set — no core, fs, shell, dialog, or HTTP permissions, and no
plugins at all. All state paths resolve through `kervan_core::brand_home`
(window bounds at `state_path("desktop-window.json")`; the empty sentinel reads
and writes nothing). No Ed25519 material ever enters the webview: the bridge
carries only JSON-RPC frames.

On the TypeScript side, `ui/src/transport/tauriTransport.ts` implements the
shared `Transport` interface over those commands and
`ui/src/transport/createTransport.ts` is the single selection point (Tauri
webview → `TauriTransport`, browser → `WebSocketTransport`); `@tauri-apps/api`
is imported lazily so the web bundle and node tests never touch Tauri internals
at load time. Outbound `type`-addressed frames map to JSON-RPC `method`, and
inbound notifications borrow their `method` as the frame `type`, keeping one
frame contract above the seam.

Chat and panels speak the web gateway's dialect (`{action: …}` out,
`{type: …}` in), so the desktop transports wear a translation layer
(`ui/src/transport/gatewayProtocol.ts` + `gatewayActions.ts`): every
bridge connection first runs the daemon's `initialize` handshake with
its own cwd/session, synthesizes the browser `init` frame, filters
`stream/event` notifications by `client_id`, and routes
abort/permission RPCs over a dedicated control connection (the daemon's
per-connection loop is serial). The Rust bridge demuxes by
`connection_id` — one `DaemonBridge` slot per tab (plus control and
trust-grant slots) — so tabs never replace each other's sessions; the
singleton panel transport and the home/default tabs use the home
session. A structured `workspace_untrusted` refusal surfaces the same
trust card as the web gateway, with the grant running over a fresh
home-session connection. Known desktop gaps versus the web gateway:
SmartUI live-data file watches (no filesystem watch seam in the
bridge; `data` actions answer with an error frame), gateway-side slash
command interception (prompts pass through to the daemon), mailbox
result normalization, and the turn registry's detached/orphan caps.
