# Context Mechanism

[Home](../../README.md) > [internals](./README.md) > **Context Mechanism**

## Contents

- [5-Level Compaction Hierarchy](#5-level-compaction-hierarchy)
- [System Prompt Architecture](#system-prompt-architecture)

## 2. 📐 Context Mechanism

Kervan targets a 200K-token context window with a multi-layer compaction strategy and calibrated token counting.

### Token Counting (`token_counter.rs`)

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

### 5-Level Compaction Hierarchy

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

### System Prompt Architecture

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

### Session Resume Flow — Summary-First Three-Tier Strategy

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
- **A corrupt registry is quarantined, not silently reset (#1434):** an unparseable or unreadable `projects.json` is renamed aside to `projects.json.corrupt-<timestamp>` with a warning and the registry loads empty, so the next save writes a fresh file beside the preserved original instead of overwriting the only copy. A missing file (ENOENT) is a plain fresh registry — no quarantine, no warning — and legacy entries missing newer fields load with per-field defaults rather than failing the whole parse.
- **One project resolver across every surface (#1437):** `ProjectRegistry::find_project` (backed by `projects_resolve.rs`) is the sole query resolver for `ProjectTool`, IPC (`projectsStatus`, `projectsSwitch`, `projectsRemove`, `projectsUpdateDesc`, `teamSpawn`, `teamSpawnAndRun`), `TeamTool`, and `FederatedCatalog`/`CatalogTool`. It accepts an exact id, unique id prefix, exact cwd, directory basename, exact or substring description, canonical path, 1-based display index, and `cwd_identity_hash` prefix, and every matching stage fails closed with the candidate ids listed on ambiguity — no silent fallthrough to later stages and no first-match pick. Surfaces with a legacy unregistered-directory fallback (`TeamTool` and the team-spawn RPCs) take it only on a plain not-found; catalog store caches are keyed by the resolved project id so a shifting query alias can never return another project's store.
- **Failed registry writes are errors, not silent success (#1435):** `ProjectRegistry::save_atomic` returns `Result`, so a serialize or persist failure propagates through `register`, `touch`, `update_description`, `remove`, `ensure_registered` and `flush`. Mutations compute and persist the next snapshot before committing it to memory, so a failed write leaves in-memory state consistent with disk and `ProjectTool` / `projectsNew` / `projectsUpdateDesc` / `projectsRemove` / `projectsSwitch` return an error instead of claiming success for a change that will revert on restart. The uuid-named temp file is removed on failure so no orphans accumulate.
- **`ProjectTool(operation: "register")` stores canonical directories (#1436):** `~` and relative paths resolve against the operator home / session cwd, the target must be an existing directory, and the stored `cwd` is `canonicalize`d to operator spelling (Windows verbatim `\\?\` prefix stripped) so trailing slashes, `./`, `../`, and symlinked spellings cannot register the same workspace multiple times. `ProjectRegistry::register_canonical` checks duplicate identity under `save_lock` against both canonical and legacy spellings and regenerates an 8-hex-char id on collision; `register` keeps exact-string semantics for `ensure_registered` and legacy callers.
- **Project removal fails closed without a team manager (#1439):** `ProjectRegistry::remove` requires the attached `TeamManager` and returns an explicit error when none is attached, so fallback registries (`ProjectTool::default`, `startup/registry.rs`) can never skip the running-team guard. Team cwds are compared with the shared canonical `same_file_path` helper, so symlinked or dot-segment spellings of a live run's workspace still block removal, and an active team with no recorded `cwd` blocks removal rather than bypassing it. `SharedState` attaches the manager to the one registry shared by IPC and `ProjectTool`.

**Background summary generation** ensures Tier 1 is always available:

- First update at 6 messages, then every 10 messages (`tokio::spawn`, non-blocking)
- Session close heuristic fallback if background never ran
- Pre-query compact safety: >500 messages → `session_memory_compact` (free) or aligned tail-trim (no API call; uses the shared split boundary so no orphan `tool_result` starts the retained window)

---

Previous: [Memory Mechanism](memory.md) | [Index](./README.md) | Next: [Evolution Mechanism](evolution.md)
