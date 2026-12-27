# Intelligence & Evolution Layer

[Home](../../README.md) > [features](./README.md) > **Intelligence & Evolution Layer**

## 🚀 v2.0 — Intelligence Layer

Phase 2–4 additions that make Kervan smarter, safer, and faster.
Each module below carries an inline status note against its tracking
issue; a few slices remain partial by design and say so.

### 🔍 Cross-Session Search (#5)

- **SQLite + FTS5** full-text search across all past sessions
- Search by keyword, get ranked results with context snippets
- Find that solution you saw 3 weeks ago in seconds

### 👤 User Profile (#7) — removed

> `~/.kervan/USER.md` was removed as a dead surface (#1092): its prompt
> contribution was empty in practice, its mutators had no production caller,
> and the session stats it accumulated were already recorded (more
> accurately) in `telemetry.db`. A user-level file with a free-text channel
> still exists: `~/.kervan/AGENTS.md` is loaded into the system prompt before
> the project instruction files (plain Markdown, no section whitelist). An
> existing `USER.md` is left on disk untouched, never read or written.

### 🔄 Skill Self-Improvement Loop (#8)

> **Status: wired (see #36, closed).** The 15-task self-evaluation nudge
> fires automatically, and the full 5-stage cycle runs on demand via the
> Evolve tool's `run_improvement_cycle` operation.

- **5-stage cycle**: Collect → Evaluate → Improve → Validate → Retire
- Scores skills on relevance rate, success rate, user rating, and staleness
- Auto-retires persistently poor skills, suggests improvements for mediocre ones
- Runs periodically to keep your skill set healthy

### 📐 Adaptive Compact (#9)

> **Status: wired (see #37, closed).** Compaction now feeds the
> AdaptiveCompactTracker and uses its clamped recommendation
> (8–30 messages) instead of a hardcoded keep_recent. The loss-signal
> branch (user re-asking about pre-compact content) is not wired yet —
> only the compression-ratio adaptation is active.

- `AdaptiveCompactTracker` adjusts `keep_recent` heuristically from compression history
- If the user re-asks about pre-compact content → increase `keep_recent` (preserve more)
- If compression ratio is poor and no information loss → decrease `keep_recent` (compact harder)
- Range: 6–30 messages, auto-adjusted per session

### 🏥 Tool Health Monitoring (#10)

> **Status: wired and enforced daemon-wide.** Every tool result feeds a
> shared tracker (failure stats accumulate across queries); degraded/failing
> tools produce a Tool Health Warnings block in the dynamic reminder, and a
> tool that reaches **Disabled** is hard-blocked at dispatch until it
> recovers.

- Tracks success/failure/timeout rates per tool, shared across queries
- **3 statuses**: Healthy → Degraded (3 consecutive failures) → Disabled (6 failures)
- Disabled tools are blocked at dispatch with a clear error; Degraded tools
  run with a warning in the dynamic reminder (kept out of the cached prompt)
- Auto-recovers after 5 consecutive successes, or lazily after 30 minutes
  in a non-Healthy status
- Only genuine outcomes move the counters: an aborted turn, a disabled-tool
  or policy refusal (validation, permission deny, write boundary), or a shell
  command's non-zero exit code neither degrades a tool nor postpones its
  recovery — spawn failures, timeouts, and signal deaths still count
- **Visible on demand**: the `toolHealth` RPC returns a snapshot (per-tool
  status, counts, last failure reasons, thresholds), surfaced as
  `/health [all]` in Telegram/WhatsApp/Feishu/the web UI and as the
  one-shot `kervan health [all] [--json]` CLI subcommand (exit code 1 when
  any tool is Disabled)

### 🎯 Intent Prediction (#11)

> **Status: wired for file/skill warmup.** "Hints in the system prompt" is overstated — prediction warms up files/skills and logs; no prompt hints yet.

- Predicts user intent (coding, debugging, testing, refactoring, git, research…) from message keywords
- Heuristic transition matrix records what intent typically follows what (e.g., CodeWriting → Testing)
- High-confidence predictions trigger tool preloading hints in the system prompt

### 🏖️ Sandbox Execution (#13)

- Three backends: **Bubblewrap** (Linux namespaces) → **Docker** (containers) → None (direct)
- Auto-detects best available backend at startup
- Configurable: read-only/read-write mounts, network isolation, memory/CPU limits, timeouts

### 🛡️ Prompt Injection Detection (#14)

> **Status: wired (see #33, closed).** WebFetch runs every fetched page
> through the detector; pages scoring ≥ 0.6 carry an explicit untrusted-
> content banner into the model context and the result reports the score
> and matched patterns. Flagging, not blocking. Local file uploads are
> treated as trusted user input.

- **20 patterns** across 6 categories: instruction override, role hijack, data exfiltration, encoding tricks, hidden payloads, jailbreak
- Heuristic scoring with diminishing returns + multi-category boost
- Four severity levels: Clean → Suspicious → Dangerous → Critical
- `sanitize()` method redacts detected patterns with `[REDACTED]` placeholders

## 🚀 v2.1 — Evolution Engine (NEW)

### 📋 Workflow Template Engine (#17)

- **5 built-in templates**: `code_review`, `bug_fix`, `feature`, `docs`, `refactor`
- Trigger-based matching (`/review` → code_review template)
- Variable substitution with `${variable}` syntax and step output references `${stepN.output}`
- Conditional workflow steps with `condition` field
- Import/export templates as JSON for sharing
- Create custom templates with custom workflows and variables

### 🌿 Git Integration (#18)

- **Branch Management**: create, list, switch, merge with name validation and protected branch detection
- **Commit Management**: stage files, commit with conventional format (`feat:`, `fix:`, `chore:`), amend, undo
- **Conflict Resolution**: detect conflicts from merge markers, resolve by taking ours/theirs
- **PR Management**: create pull requests, list by status, review, merge
- SSH and HTTPS credential management with host-based lookup

### 🧭 Model Router (#19)

> **Status: advisory by design.** The `modelRoute` / `modelBudget` RPCs
> and `/model route` commands work as manual consultation endpoints;
> query-time routing is intentionally not applied (see #40, closed as
> designed). The routing decision reads operator rules from
> `~/.kervan/model_routing.json` (`rules` plus an optional `default`
> fallback model, #639), and `modelBudget` reports the daemon's
> realized spend: every completed turn records its cost into
> `~/.kervan/budget.json`. `modelStats` was removed as dead surface
> (#639); routing rules live in the config file, not an RPC.

- **Intelligent routing**: select model by task type (code/completion/creative/analysis)
- **Cost-aware**: prefer cheaper models for simple tasks, route to premium models for complex work
- **Budget tracking**: set spending limits, track token usage, alert on threshold exceeded
- **Usage learning**: record route history, generate optimization suggestions based on usage patterns
- **Fallback chain**: automatic failover when primary model unavailable

### 📊 Telemetry & Monitoring (#20)

> **Status: wired (see #41, closed).** Each turn (tool turns and the
> final text turn) is recorded with per-turn token/cost/duration/tool
> data, and session close writes the session summary — the
> `/telemetry` command and stats/trends/export RPCs now return real
> data. `files_changed` is recorded as 0 (not wired).

- **Event collection**: record tool calls, model invocations, errors, session events
- **Trend analysis**: detect increasing/decreasing/stable patterns over time windows
- **Multi-format export**: JSON for programmatic use, CSV for spreadsheet analysis
- **Aggregated statistics**: per-tool usage counts, model distribution, error rates

### 🔐 Permission Gate (#21)

- **Tool-level access control**: grant/revoke permissions per tool per session
- **Interactive prompts**: ask user for approval before executing sensitive operations
- **Permission caching**: cache decisions with configurable TTL to avoid prompt fatigue
- **Default-deny mode**: start with all tools denied, explicitly grant as needed

## 🖥️ CLI

- **Modular command registry** — CLI commands live in `ts-ipc/cli/commands/` (system, tools, git, model, project, session, team, mesh, find); see the Command Reference below
- **Unix socket IPC**: JSON-RPC 2.0 over Unix domain sockets with NDJSON streaming
- Auto-discovers the fixed daemon socket first (`$XDG_RUNTIME_DIR/kervan.sock` on Linux, `/tmp/kervan-sockets/kervan.sock` on macOS), then falls back to the cwd-hash socket

Previous: [Kervan Features & Reference](capabilities.md) | [Index](./README.md) | Next: [Command Reference](command-reference.md)
