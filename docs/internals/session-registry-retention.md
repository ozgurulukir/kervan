# Session-Registry Retention

[Home](../../README.md) > [internals](./README.md) > **Session-Registry Retention**

## Contents

- [Session-registry retention (#805)](#session-registry-retention-805)

## Session-registry retention (#805)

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

`telemetry.db` (`engine/telemetry/`) records P2/P3 turn and tool observability (#799, #800, #814): idempotent `ALTER TABLE` migrations extend `turns` with `outcome`, `error_code`, `model`, and serialized `tool_calls` (populated across normal completions and terminal abort/budget/timeout/error paths via `query_loop`), alongside `tool_health_state` (persisted `ToolHealthTracker` records loaded on daemon boot) and `tool_health_events`. Each `tool_calls[]` entry carries a `kind` (`normal`/`aborted`/`blocked`/`refused`): aborted tools, health-blocked refusals, and policy refusals are excluded from per-tool usage counts, while an aborted turn is recorded as `TurnOutcome::Aborted` and counts in `aborted_turns`, not `failed_turns`. `TelemetryRetentionPolicy` (`telemetry_max_rows` default `50000` clamped `100..=1000000`, `telemetry_retention_days` default `90` clamped `1..=3650`, `0` degrading to default, global `config.set`-only) prunes at daemon open and every 100 recorded turns. The `telemetryEvents` RPC merges turn and tool-health events via a SQL keyset cursor through `WireScrubber` DLP, and `RecoveryRpc` exposes `telemetryStats` (with optional `since`), `telemetryTrends`, `telemetryExport`, `telemetryEvents`, and `telemetry.setEnabled` for the sessionless `kervan telemetry` CLI. The promise guard's measurement (#1058) rides the same store: nullable `turns.nudge_trigger`/`nudge_text_chars`/`nudge_user_is_question`/`retry_had_tool_call` columns (idempotent `ALTER TABLE` migrations, no backfill — a row without a trigger is an ordinary turn) are stamped on the retry turn's row, and `telemetryStats` aggregates them into always-present `promise_nudges_by_trigger` counts and `promise_nudge_retry_tool_calls` (0 when nothing fired); the same four fields ride `telemetryEvents` turn rows, absent on ordinary turns. Spawning-path attribution (#1106) rides the same pattern: a nullable `turns.origin` column (`cron`/`wake`/`task`/`team`/`fixture`, idempotent migration, no backfill — NULL is an ordinary user-driven turn) derived at record time from stamps the spawning paths already write (`team_id`, `task_id`, the cron/wake headless `agent_label` + `{label}-{uuid}` session id), so no manager threading was needed. `telemetryStats` aggregates `turns_by_origin`/`tokens_by_origin` (NULL-origin turns excluded — the unattributed remainder is `total - sum(by_origin)`), `telemetryEvents` turn rows carry `origin` when attributed, and `session_kind` recognizes the same `cron-`/`wake-` session-id prefixes. Turn latency and retry telemetry (#1167) rides the same idempotent migrations: nullable `turns.first_token_ms` (ms from the logical turn's first API request start — header latency and retry backoff included — to the first assistant token; NULL when no token arrived) and `turns.attempts` (`INTEGER NOT NULL DEFAULT 1`, counting retries/fallbacks, values below 1 stored as 1, legacy rows defaulting to 1). `query_loop` tracks attempts per logical turn across retries and stamps both on completed tool/text turns and terminal abort/timeout/error rows (body timeout records `error_code = 'stream_timeout'`, operator abort records `aborted`); `telemetryEvents` turn rows carry `first_token_ms` and `attempts`. `telemetryStats` aggregates nearest-rank TTFT percentiles `ttft_ms_p50`/`ttft_ms_p90`/`ttft_ms_p99` over non-null `first_token_ms` rows in the `since` window (always present, `null` with no samples) plus `ttft_sample_count`, and `kervan telemetry stats` renders `TTFT: p50 …ms · p90 …ms · p99 …ms (n=…)` (`n/a` when empty).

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

`telemetryStats` also carries `policy_refusals` (#1403), sourced from the `policy_refusals` table that lives beside `shell_usage` with the same lifetime (not `since`-filtered, not pruned by `TelemetryRetentionPolicy`). A refused `Shell` command increments exactly one row keyed by `(refusal_kind, programs, shape_mask)`, where `refusal_kind` is a closed key derived from the `SecurityError` variant (`nesting_too_deep`, `fork_bomb`, `piped_into_interpreter`, `filesystem_formatting`, `blocked_command`, `init_runlevel`, `block_device_write`, `protected_write`, `recursive_force_delete`, `dd_block_device_write`, `world_writable_root`), `permission_denied`, or `other_validation`; `programs` is a comma-joined, deduplicated list of at most 8 bounded argv0 basenames (`WireScrubber` + `^[a-z0-9._+-]{1,32}$`, collapsing to `other`); and `shape_mask` uses the same seven shell-shape bits as `shell_usage`. **No command text, argument, or path from a refused command is stored** — refused commands often carry secrets, so the shape is reconstructed from `shell_usage_of` and the pure security checker, never from the raw string. Refusals are excluded from tool-health failures and per-tool usage counts (#1400), so `policy_refusals.total` is the denominator for safety-checker evaluation: a _leak_ is a destructive command appearing in `shell_usage.programs`, while a _false positive_ is a benign command counted in `policy_refusals.by_kind`; an FP rate for a rule is `refusals_from_benign_samples / total_refusals_of_that_kind` over an audited sample (the counter alone cannot label benign vs. genuinely dangerous, and `permission_denied`/`other_validation` are separate from the safety variants so they do not inflate the safety FP denominator). Like `shell_usage`, `total` and `by_kind` are sums over the loaded rows (top-1000 by refusals), not a literal lifetime sum once the store exceeds 1000 distinct `(refusal_kind, programs, shape_mask)` rows.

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

Previous: [Runtime Observability](runtime-observability.md) | [Index](./README.md) | Next: [File-Length Ratchet](file-length-ratchet.md)
