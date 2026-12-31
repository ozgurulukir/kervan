# Useful Slash Commands

[Home](../../README.md) > [usage](./README.md) > **Useful Slash Commands**

## Contents

- [5. Useful Slash Commands (shared by the CLI)](#5-useful-slash-commands-shared-by-the-cli)
- [One-shot subcommands (no REPL)](#one-shot-subcommands-no-repl)

## 5. Useful Slash Commands (shared by the CLI)

```
/help        Show all commands
/tokens      (CLI-only) Show token usage (terminal token counter UI)
/cost        (CLI-only) Show cost estimate (terminal unit-pricing calculator)
/memory      Memory system info (/memory list|add|delete|clear|stats|reload|proposals|approve|reject; see below)
/model       Current model configuration (API keys masked automatically)
/config      View or reload configuration: /config [reload|show]
/session     Session info and listing: /session [list|info]
/projects    Project navigation: /projects [list|status|<id>] (list marks the active project)
/home        Switch back to Home HQ (remembers the previous project session)
/back        Return to the previous project session after /projects or /home
/health      Tool health overview (/health all for every tracked tool)
/rate        Rate the last interaction (good|bad|neutral) for preference data
/evolution   Trajectory attribution: /evolution [stats [--json]|candidates [--limit N]|export --out <path>] (gateways: candidates only)
/telemetry   (CLI-only) Telemetry recording: /telemetry [status|on|off|stats|trends|events|export] (local telemetry DB; also `kervan telemetry`)
/search      Search conversation history: /search <query> [limit]
/find        Omni-discovery across memory, decisions, and deliverables: /find <query> [--scope all|memory|deliverable|decision|incident] [--cross-project] [--limit N]
/export      Export transcript to Markdown: /export [path]
/spec        Spec workflow: /spec list|new|edit|show|status|run
/status      Daemon connection & session overview
/tasks       Full alias of /task (run|list|status|stop)
/clear       Clear conversation context (clears the terminal screen in the interactive CLI)
/exit        (CLI-only) Exit terminal REPL
```

> **Project memory in the prompt**: in a workspace with its own
> `.kervan/memory.jsonl`, the model sees global memory and project
> memory together — global entries first, then a `## Project memory`
> section (project allowance of 2000 chars of entry lines on top of
> the usual global budget). Workspaces without `.kervan/` see global
> memory only, as
> before. See [Memory Mechanism](../internals/memory.md).

> **Memory topics (`topic_key`)**: `/memory add` stores a plain entry. The
> `MemoryTool` and the `memoryAdd` IPC additionally accept an optional
> `topic_key` (e.g. `user:model-provider`): re-saving the same topic and
> category with identical content is a no-op, and with changed content it
> appends a new version — under the default `memory.write_policy=assist` with
> `memory.temporal_enabled` on (set `write_policy=manual` to opt out), the
> previous version is superseded (closed) instead of sitting beside the new one.
> Deliverable decisions and incidents always key by topic this way. Every write outcome is
> recorded in `memory_audit.jsonl` beside `memory.jsonl`.

> **Experience category**: memories also accept `experience` (`exp` alias) —
> distilled lessons from recorded trajectories. `/memory list [category]`
> filters by `fact`, `preference`, `decision`, or `experience`, and
> `/memory add [category] <text>` accepts all four. Experience entries are
> distilled automatically by default (`memory.experience_distillation: true`,
> set `false` to opt out); the
> model never has to write them through `MemoryTool`. They compete within the
> shared prompt fragment budget under a `## Experience` group
> (`### Experience` in the project section). See
> [Memory Mechanism](../internals/memory.md).

> **Reloading memory from disk (`/memory reload` / IPC `memoryReload`)**:
> re-reads each registered store (global and every active project store) from
> its own `memory.jsonl`, replacing the in-memory snapshot with the file's
> contents — file wins, no merge with in-memory edits. The response reports
> `success` plus per-store `path`, `entries_loaded`, `degraded`, and an `error`
> when that store's file could not be read or contained a malformed JSONL line.
> A failed store keeps its in-memory entries and degraded state instead of
> clearing memory; a successful reload clears degraded state. Reloading an
> unchanged file is a no-op that never rewrites it. This is distinct from
> `/config reload` (`config.reload`), which
> applies `memory.*` config values to live stores but does **not** re-read
> `memory.jsonl`. See [Memory Mechanism](../internals/memory.md).

> **Consolidation proposals (`/memory proposals`, `/memory approve <id>`, `/memory reject <id>`)**:
> when `memory.consolidation_interval_hours` is non-zero (default 24) and
> `memory.proposals` is `true` (the default) and every live session is idle
> (`turn_busy=false`, at least one session), a cheap model may propose `merge`,
> `close`, or `rewrite` actions for near-duplicate clusters. Proposals land as
> append-only lines in `memory_proposals.jsonl` beside `memory.jsonl` and are
> **applied only on explicit operator approval** — the daemon never silently
> rewrites memory from model judgment. `/memory proposals [--json]` lists pending
> proposals (IPC `memoryProposals`); `/memory approve <id>` (`memoryProposalsApprove`)
> applies one and closes its sources with supersede chain links plus
> `memory_audit.jsonl` lines naming the proposal id; `/memory reject <id>`
> (`memoryProposalsReject`) is terminal and leaves entries untouched. Approving
> an already-decided or stale proposal fails cleanly; a stale proposal is marked
> `stale` with no partial writes. See [Memory Mechanism](../internals/memory.md).

> **`/task` subcommand arity (gateway surfaces, `CommandBridge`)**: on chat
> gateways, the reserved words are recognized only at exact arity — `list`
> (1 token), `status <id>` (2), `stop <id>` (≤2), and `run <desc>` (≥2);
> a bare `/task status` (1 token) returns a missing-argument error. Any other
> shape falls through to **task creation**, so `/task list` lists tasks while
> `/task list the pending invoices` creates a task titled "list the pending
> invoices". Quote or reword descriptions that begin with a reserved word.
> (In the CLI, `/task` only dispatches `run|list|status|stop` and prints
> usage for other subcommands.)

### One-shot subcommands (no REPL)

Every subcommand below is dispatched before the session path, so none of them
opens a session, costs a model call, or trips the workspace trust gate. Each one
answers `kervan <command> --help` with its **own** usage — never the top-level
help — and exits 0:

```bash
kervan init [--preset <id> ...]     # interactive / scripted provider setup (alias: onboard)
kervan doctor [--probe]             # local diagnostics; --probe is a free metadata call
kervan diag [--json] [--timeout N]  # pre-handshake daemon & process diagnostic probe
kervan health [all] [--json]        # daemon tool health (exit 1 if a tool is Disabled)
kervan sessions [--json]            # live daemon sessions (read-only snapshot)
kervan model <list|set <sid> <m>>   # list models or switch any live session's model
kervan status [--json]              # daemon uptime + last crash (pre-handshake health)
kervan telemetry [command]          # stats [--since] | trends | events | export | on | off
kervan mesh [command]               # fleet mesh: status|peers|scan|pending|pair|approve|…
kervan evolution [command]          # trajectory attribution: stats [--json] | candidates [--limit N] | export --out <p>
kervan skills [command]             # skills scan/install: status [--json] | install --bundled
kervan trust add|list|revoke        # workspace trust registry (add --scope full|read-only)
kervan config reload                # re-read the global config in a running daemon
kervan completion <bash|zsh|fish>   # print a shell completion script
```

`kervan --help` / `-h` prints the top-level help, `kervan --version` / `-v` the
version. `kervan trust --help` and `kervan skills --help` forward to
`kervan-core`, which owns their authoritative usage text.

Bare command-shaped words that are not known subcommands (matching
`^[a-z][a-z0-9._-]*$`, such as a typo like `kervan statuss`) are rejected before
contacting the daemon with `unknown command` and exit code `2` rather than being
submitted as prompts; pass `-p` / `--prompt` to send a single bare word as a
prompt, or quote multi-word positional prompts (`kervan "Explain this project"`).

#### One-shot prompt sessions

A one-shot run (`kervan -p "…"`, or a bare `kervan "…"` positional prompt)
starts a **fresh session by default** — a new `oneshot-<uuid>` session id, so
repeated `-p` runs in the same directory do not silently resume the previous
run's history and answer from stale context. The session id used is printed
to stderr (`[session] one-shot using session …`) and echoed in the `--json`
document as `shared_session_id` (and its alias `session_id`). The `--json`
document also carries machine-checkable run meta (#1547): `resumed`
(`true` when the daemon actually restored persisted history for the
session — with `--resume`/`--session` that is the daemon-reported flag,
falling back to the caller's explicit intent only for legacy daemons that do
not report one, and `false` for a fresh or `--new-session` run), `turns`/`model_calls` (LLM turns in the run),
`tool_calls` (`[{name, exit_code}]`, `null` exit code until the tool
result arrives) and `denials` (fail-closed permission asks denied in
one-shot mode). Success and failure documents carry the same meta fields. Pass `--resume <id>` (alias `--session <id>`)
to continue a named session instead; `--new-session` is the explicit spelling
of the default. `--resume` wins over `--session` and `--new-session` when
several are given, and `--resume`/`--session` without a value fails instead
of silently starting fresh. Session ids use only letters, digits, `-` and
`_` (max 128 chars); an invalid id fails before the daemon is contacted.
In an interactive run the same flags are honoured when given; without one
the REPL keeps the shared `default` session.

Shell completion is generated by the CLI itself, from the same command table
`kervan --help` renders, so it cannot advertise a subcommand the binary does not
dispatch. It completes subcommands only (flags are parsed ad hoc and are not
completed). Load it per shell, or write it to the shell's completion directory:

```bash
eval "$(kervan completion bash)"     # bash: current shell only
eval "$(kervan completion zsh)"      # zsh: current shell only
kervan completion fish | source      # fish: current shell only

kervan completion bash > /etc/bash_completion.d/kervan                     # bash, persistent
kervan completion zsh  > "${fpath[1]}/_kervan"                             # zsh, persistent
kervan completion fish > ~/.config/fish/completions/kervan.fish           # fish, persistent
```

An unknown shell (`kervan completion powershell`) prints the usage on **stderr**
and exits 2 with nothing on stdout, so a wrapper that forwards `$SHELL` cannot
silently `eval` an empty script.

The daemon's tool health is also queryable without the REPL:

```bash
kervan health            # one-shot tool health summary (exit 1 if a tool is Disabled)
kervan health all --json # full per-tool table as raw JSON
```

`kervan sessions` answers "what is running, where and for whom" in one read-only
call: each live session's kind, cwd, model, attached clients, turn-busy flag and
last activity, plus a bounded set of persisted sessions. It never submits a
message or costs a model call; connecting only attaches this CLI as a
short-lived client:

```bash
kervan sessions          # compact table
kervan sessions --json   # raw sessionsList payload
```

The daemon also serves a pre-handshake `health` RPC (uptime, version, live
sessions, attached clients, retention counters, crash summary) for the case where
the session path itself is wedged. It carries no per-session workspace data.

`kervan status` is the reader for that RPC — the one command that still answers
when a session handshake hangs:

```bash
kervan status          # uptime, retention counters, last crash
kervan status --json   # raw health payload
```

```text
Daemon: up 3h · v2026.12.2 · 2 sessions live, 1 clients attached
Retention: 7 archived (last 2026-11-30T06:00:00+00:00)
Last crash: 2026-11-30T21:06:50+00:00 · pid 4242 · v2026.12.2 — deliberate crash
  2 crash artifact(s) on disk
```

For deeper live diagnostics:

- `kervan diag [--json] [--timeout <ms>]` sends a pre-handshake `health` probe with a strict deadline (default `2500ms`), reporting process stats (RSS, CPU, open FDs, threads, windowed `cpu_pct`, event-loop lag and `runtime_starved`), stalled-turn counts, overdue-tool counts, the bounded recent-stalls ring, the daemon pid from the health payload, and local client facts (the probe's own `cli pid` is labelled separately); it exits `1` explicitly if a wedged daemon does not reply in time.
- On Unix, sending `SIGUSR1` (or `SIGQUIT`) to the daemon atomically overwrites `<state root>/diag/task-dump.json` with a secret-scrubbed snapshot of active sessions, turn progress, and recent tools (no prompt text or config secrets).
- The web gateway also includes a read-only **Live** panel (`sessionsList`) displaying per-session busy/stalled state and token/cost totals.

When the daemon panics, the panic hook writes
`<state root>/crash/<timestamp>-<pid>.json` (version, pid, timestamp, message,
role, backtrace) — for the daemon and for any other `kervan-core` run, since the
hook is installed before argv dispatch. The state root is fixed at install time,
and artifacts written by an injected test hook carry `role: "test"`; the reader
ignores those, so a test panic never shows up as an operator crash. The next
daemon start scans that directory,
logs one line naming the newest fault (only while that artifact is one no boot
has reported yet, so an old crash is not re-warned on every restart), and
rotates older _already-announced_ artifacts past the newest 32 files into
`crash/archive.jsonl` (unannounced artifacts are never removed). `health` and
`kervan status` re-scan `crash/` on demand so sibling one-shot crashes show up
without a restart, and flag `scan_truncated` if the directory exceeds 4096
entries.

The skill catalog is a **local filesystem scan**, so it is reachable without a
daemon too (argv is forwarded verbatim to `kervan-core skills …`; warnings stay
on stderr, so `--json` output is pure):

```bash
kervan skills status                        # what the catalog scans, per scope
kervan skills status --json --cwd <path>    # machine-readable scan of <path>
kervan skills install --bundled --source .kervan/skills  # (re)install the bundled set
```

`kervan telemetry` queries the daemon's telemetry store through the same
pre-handshake `RecoveryRpc` path (no session opened, no raw `sqlite3` required).
`stats` also renders lifetime Shell usage (per-program invocation counts and
shape totals) from the `shell_usage` counters (#886) and lifetime Policy Refusals
(per-kind counts of refused Shell commands, over the top-1000 rows by count)
from the `policy_refusals` counters (#1403), neither of which is `since`-filtered.
A refusal is a pre-execution safety or permission decision — it never counts as
a tool failure (#1400), and
only the refusal kind and command shape (bounded program basenames + shape
bitmask) are stored, never the command text. The refusal total is the
denominator for evaluating the safety checker: a leak shows up as a destructive
program in `shell_usage`, while a false positive is a benign command in a
`policy_refusals.by_kind` bucket; the FP rate for a rule over an audited sample
is benign refusals of that kind divided by all refusals of that kind:

```bash
kervan telemetry stats --since 24h [--json]     # turns (with failed/aborted), tokens, cost, shell usage, policy refusals
kervan telemetry trends --days 7 [--json]       # daily breakdown
kervan telemetry events --count 50 [--since 1h] # DLP-scrubbed turn & tool-health stream
kervan telemetry export --format json [--out path]
kervan telemetry on | off                       # toggle runtime recording
```

---

Previous: [Starting Each Frontend](frontends.md) | [Index](./README.md) | Next: [Verifying the Daemon](verification.md)
