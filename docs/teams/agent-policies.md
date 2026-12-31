# Per-Agent Policy & Artifact Deliverables

[Home](../../README.md) > [teams](./README.md) > **Per-Agent Policy & Artifact Deliverables**

## Contents

- [5.1 Per-Agent Policy & Artifact Deliverable Controls](#51-per-agent-policy--artifact-deliverable-controls)
- [Sub-Agent Budgets & Timeouts](#sub-agent-budgets--timeouts)
- [Automatic Artifact Persistence & Optimistic Concurrency](#automatic-artifact-persistence--optimistic-concurrency)

## 5.1 Per-Agent Policy & Artifact Deliverable Controls

Each agent within a team can independently declare execution boundaries and artifact outputs:

- `allowed_tools`: An array of tool names or aliases allowed for this sub-agent (all unlisted tools are blocked).
- `max_turns`: Cap on the maximum query loop turns allocated to this specific sub-agent.
- `max_tokens`: Token cap for this sub-agent, overriding the team-level limit (use for cheap recon agents; leave unset for tool-heavy work).
- `timeout_secs`: Wall-clock timeout in seconds for this sub-agent, overriding the team-level timeout.
- `output_file`: Relative destination file within the team's working directory (`cwd`) where the sub-agent's deliverable will be saved automatically upon successful completion. If the agent writes that path itself (FileWrite/FileEdit), the harvest never overwrites it — the final message is skipped with an `ArtifactConflict` warning.
- `expects`: Array of relative file paths the agent must produce for its run to count as succeeded. After the agent finishes, every declared path — the `expects` list plus `output_file` when set — must exist as a non-empty file under the agent's execution directory; a missing or empty declared output fails the agent (and, in DAG mode, its node) instead of reporting success with no output. Paths escaping the work directory (`..`, absolute paths outside it) never satisfy the check. An absent or empty list means no validation beyond `output_file`. Remote agents running in a peer sandbox are exempt: their files are not materialized locally, so the check applies to local (and locally materialized worktree) execution only.

Tool allow/deny lists match both a tool's registered name and every alias (for example `Read` for `FileRead`, or `Bash`/`sh`/`pwsh` for `Shell`), case-insensitively; a denied name or alias always takes precedence over an allowed one. Local teams and remote sub-agents share this filter.

### Sub-Agent Budgets & Timeouts

Per-agent limits are configurable in `~/.kervan/config.json` (read at
daemon startup) and overridable per TeamTool call:

| Knob                         | Default | Meaning                                                                                                                                                                                           |
| ---------------------------- | ------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `teams.max_tokens_per_agent` | unset   | Token cap per sub-agent. Unset by default: a tight cap (e.g. 50k) kills tool-heavy agents mid-recon before they produce any work. Turns, cost, and the timeout still bound execution.             |
| `teams.max_cost_per_agent`   | `5.0`   | Cost cap in USD per sub-agent. A runaway guard, not a spend target: $1 cut real work off mid-task (a sub-agent can pass $1 before it commits anything), so the team total is meant to bind first. |
| `teams.agent_timeout_secs`   | `900`   | Wall-clock timeout per sub-agent — sized for test suites and builds, not just single tool calls.                                                                                                  |
| `teams.default_turn_limit`   | `50`    | Baseline per-agent turn cap (one turn = one model round-trip; recon alone costs ~5). Intentionally loose: the cost cap and timeout are the real safety bounds.                                    |
| `teams.max_total_budget_usd` | `50.0`  | Team-total cost ceiling. Kept above `max_subagents_per_team × max_cost_per_agent` so a fully-staffed team is limited per agent, not by the shared pot.                                            |

A TeamTool call can override these per call with the top-level `policy`
object (keys left out inherit the config; unknown keys fail validation).
A `policy.max_cost_per_agent` override may raise the per-agent cap but is
clamped to `teams.max_total_budget_usd` — one agent must not out-spend
the whole team. Per-agent `max_tokens` / `timeout_secs` must be at least
1; zero values fail validation instead of killing the agent at its first
budget check.

```json
{
  "task": "Fix the flaky test and run the suite",
  "mode": "parallel",
  "agents": [{ "id": "fixer", "prompt": "..." }],
  "policy": { "max_tokens_per_agent": 250000, "agent_timeout_secs": 1800 },
  "max_turns": 30
}
```

**Budget exhaustion & telemetry.** When an agent reaches a budget, the
query loop grants one grace turn whose final answer is a structured
handoff (files touched, exact remaining steps, findings to keep). The
agent's entry in the team result is then marked `budget_exhausted: true`,
and the TeamTool output lists those agent ids under
`budget_exhausted_agents` so orchestrators can re-dispatch surgically
instead of blind. The agent's final spend (including its cost) is
recorded in the team totals even on the failure path. While an agent
runs, `system_warning` events announce 50% / 75% / 90% crossings of its
token and cost budgets: the `kervan-team` cockpit and the `team.execute`
IPC stream surface them as agent progress lines, and a TeamTool run
collects them into a "Budget Pressure During Run" section of its output
(and `budget_warnings` in the structured data).

Timeout and in-flight budget enforcement (#1185): when a team hits its wall-clock deadline, the coordinator aborts every still-registered agent engine directly before reporting timeout — dropping the mode future alone would leave detached query loops running. Registrations are keyed by the #1093 run generation, so a fixed-id re-run neither aborts nor unregisters another run's engines. The pre-spawn gate also counts cost reserved by in-flight agents (their per-agent upper bound), so a burst of concurrent spawns cannot overshoot the team cap by the parallelism factor; each agent's recorded spend consumes its own reservation, so the same cost is never counted as both reservation and spend. Later-wave worktrees branch from the pre-merge base; a conflict caused by that stale base is a scheduling condition, not agent failure.

Team-level caps (`max_cost_usd` / `max_tokens` on the team budget) are
enforced live, not just at close: a shared per-run spend ledger is
updated from each agent's authoritative usage (and its partials on
abort/timeout), every spawn is denied once a cap is met, and each agent
stops at its next turn boundary with `budget_exceeded` when the shared
spend trips. Teams created without a budget inherit
`teams.max_total_budget_usd` (default $50) as a cost-only cap — an
explicit team budget always wins. At close, the executor emits ONE
`task.completed` rollup line (agent `team-rollup`: agents count, token
total, cost, wall duration, per-agent detail) so every terminal path —
including timeouts and operator aborts — is accounted; the
`teams.telemetry_emit` knob (default `true`) gates that rollup only,
never the per-agent feed events; a team can also opt out of its own rollup
(`AgentTeam::without_rollup`), which the fixture dispatcher does for its
one-agent wrapper teams — their spend is already `fixture.run.end` plus the
agent's line, so no wrapper rollup is written. Both lines carry the same
cost, so summing every `task.completed` line double counts an orchestrated
team run —
[Cost rollups and double counting](../smartui/README.md)
has the aggregation rule and the verification check.

### Sub-Agent System Prompt (`teams.lean_subagent_context`)

Sub-agents are leaf executors (they cannot delegate), so inheriting the
main agent's full append prompt — the complete skills registry plus the
team-orchestration guidance block — is dead weight on every sub-agent
turn. With `teams.lean_subagent_context: true` (the default, #141), a
spawned sub-agent instead receives a lean append prompt built by
`load_skills_for_prompt_lean`: a names-only skill list (one
`- name (source)` line per skill; full instructions stay one `Skill` tool
call away), without the team guidance. Selection
lives in `executor.rs::select_subagent_append_prompt`. Set the knob to
`false` to restore exact full prompt inheritance. It is read at daemon
startup — changing it requires a restart.

```json
{
  "teams": {
    "enabled": true,
    "lean_subagent_context": false
  }
}
```

### Sub-Agent Tool Permissions (`teams.tool_permissions`)

Team sub-agents run headless: there is no human to answer a permission
prompt, so by default every non-read-only tool call that needs approval is
denied immediately (fail-closed). The `teams.tool_permissions` knob in
`~/.kervan/config.json` controls what sub-agents may do beyond that.
It is read at daemon startup — changing it requires a restart.

| Value       | Behavior                                                                                                                                                                                                                                                                                                                                                                                                 |
| ----------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `read_only` | Default. Mutating tools (Shell, FileWrite, FileEdit, TodoWriteTool, …) are denied even when `permissions.always_allow_rules` covers them: sub-agent tool contexts resolve live `always_deny_rules`/`always_ask_rules` but ignore allow rules, so deny/ask rules still bind read-only tools too. Read-only tools work.                                                                                    |
| `inherit`   | Sub-agent tool calls resolve against the daemon's **live** permission state: `permissions.always_allow_rules` / `always_deny_rules`, plus the granted search/write directories including mid-session "Always allow" grants. A call not covered by any rule is denied immediately (never a prompt, never a timeout stall).                                                                                |
| `bypass`    | Everything not matched by a deny or ask rule is allowed. `always_ask` rules are evaluated before bypass (and fail closed headless). The bridge shares the daemon's live rule context, so mid-session deny/ask changes propagate immediately, and the daemon's own session mode is untouched. The out-of-cwd write boundary (`permissions.additional_write_dirs`) still applies at the tools' validators. |

```json
{
  "teams": {
    "enabled": true,
    "tool_permissions": "inherit",
    "auto_grant_worktree_root": true
  }
}
```

**Worktree scope (`teams.auto_grant_worktree_root`, default `false`, #1332):**
opt-in runtime grant of each sub-agent's own worktree root. Effective only
when `tool_permissions` is `inherit` or `bypass` and the agent's cwd differs
(canonically) from the team's launch cwd — in team dispatch that is an
isolated local worktree, since a remote-dispatched agent's worktree is
created on the peer host and its local cwd stays the launch cwd (so it is
never scoped). The agent's headless permission bridge is then derived per
agent with the canonical worktree root appended to fresh read/write grant
cells, so `FileRead`/`FileWrite`/`FileEdit`/`Glob`/`Grep`/`NotebookEditTool`
work inside that worktree with no prompt and no shell fallback. The grant is
per-agent and runtime-only (the daemon-wide lists and `config.json` are
untouched; the interactive session and sibling agents inherit nothing), and
`path_deny`, state-root protection, deny rules and explicit `always_ask_rules`
stay authoritative; paths outside the worktree and non-path mutating tools
(e.g. `Shell`) keep failing closed. `read_only` never enables
`auto_grant_worktree_root`, so its bridge is never scoped. Requires a
daemon restart to take effect.

With `inherit`, the user's existing allow rules (for example
`Shell → *`, `FileWrite`, `FileEdit`, `TodoWriteTool`) apply to team workers
exactly as they do to the interactive main session — dispatching an
autonomous fix-it team into a registered project no longer dies at its
first mutating tool call. Combined with `teams.isolate_worktrees`, the
blast radius stays limited to ephemeral worktrees. Boundary extension
(out-of-cwd reads/writes beyond the configured dirs) always requires an
interactive decision and remains impossible for sub-agents in every mode.

**Background tasks inherit the same bridge (#1087):** `TaskTool` starts
(`operation: "start"`, and their `on_completion` wake follow-ups) used to
run with the kit's permission bridge stripped out, so every mutating call
failed closed even under `inherit` and the work fell back to the
interactive session. They now carry the kit's headless bridge like team
sub-agents: the operator's allow rules apply, and an Ask no rule covers
still fails closed immediately (never a prompt, never a stall). Their child
engines use the same `SUBAGENT_EXCLUDED_TOOLS` list as team sub-agents, so a
background child cannot schedule persistent `CronTool`/`WakeTool` sessions,
spawn nested teams, or mutate long-term memory through `MemoryTool`/`Evolve`;
`UnifiedSearchTool` remains available (as for team sub-agents), and its decay
recall boost is a non-interactive state write gated by the permission bridge.
`on_completion` hooks still run in a fresh wake session. An originating
`caller_node_urn` is propagated into the child's tool context. The shared
cron/wake runner inherits the same bridge for the same reason:
scheduled jobs and wake follow-ups resolve the operator's allow rules,
and an uncovered Ask still fails closed immediately — a headless bridge
never parks on a prompt nobody can answer.

**Headless toolbelt seeds (#164):** a headless engine cannot answer an Ask,
so a tool its harness mandates (e.g. `mailbox` on fixture runs) was denied
even under `inherit` when no interactive grant had ever covered it. When
the fixture loop is enabled, the toolbelt names declared by the loaded
fixtures are seeded at startup as runtime-only allow rules on the
sub-agents' headless manager — restricted to the headless-safe list
(`mailbox`, which carries its own security stack: WireScrubber DLP,
receiver-side tier gate, 256 KiB cap). The seeds never reach the
interactive session (it still prompts), are never written to config, and
deny rules stay authoritative. See [Permissions](../permissions/README.md) for the
full scoping rules.

### Automatic Artifact Persistence & Optimistic Concurrency

Sub-agents in headless teams run with mutating tools restricted to ensure hermetic execution (relaxable per `teams.tool_permissions` above). To deliver tangible artifacts (e.g. audit reports, architecture summaries, HTML documents) safely under concurrency and crash scenarios:

1. Agents define `"output_file": "out/AUDIT_REPORT.html"` in the DAG JSON, or specify `-o / --output <path>` in the CLI.
2. At agent task startup, `TeamExecutor` captures the deliverable's `base_version` from the event log for the stream `deliverable/<project_slug>/<pointer_rel_path>`.
3. Upon successful completion, `TeamExecutor` extracts clean deliverable content:
   - Fenced language blocks (e.g., ` ```html ... ``` ` or ` ```markdown ... ``` `) matching the target extension are extracted and stripped of markdown fences.
   - HTML document blocks (`<!DOCTYPE html>` or `<html>...</html>`) are extracted cleanly.
   - Plain text / markdown outputs are written directly.
4. Path traversal outside the team's `cwd` is strictly prohibited (e.g., `../../etc/passwd` is rejected and emits a `TeamEvent::Error`).
5. Deliverable persistence follows a strict 4-step atomic ordering:
   - **Step 1 (Atomic versioned write)**: `fs_atomic::write_atomic` writes the content into an immutable versioned file (e.g. `artifacts/<proj>_<branch>_<sha>_<agent>.<ext>`) via temp file + atomic rename, eliminating partial-read windows (defect G6).
   - **Step 2 (Conditional compare append)**: Calls `CatalogEventLog::append_if` with a `Compare` precondition asserting the stream is still at `base_version`.
     - _Identical content_: If the content hash matches the latest recorded version, returns `DeliverableOutcome::Unchanged` without appending a redundant event.
     - _Conflict resolution_: Evaluates `catalog.conflict_policy` (configured in `~/.kervan/config.json` or agent metadata):
       - `keep_both` (default): Preserves the newly written versioned file on disk for manual inspection, does not advance the pointer, and emits `TeamEvent::ArtifactConflict`.
       - `reject`: Removes the conflicting versioned file from disk and emits `TeamEvent::ArtifactConflict`.
       - `supersede`: Unconditionally appends the new version and advances the pointer.
   - **Step 3 (Atomic pointer swap)**: `fs_atomic::replace_symlink_atomic` creates a temporary symlink in the pointer's directory and atomically renames it over the target pointer (fallback to atomic copy on non-symlink environments). Readers never observe a missing pointer (defect G5).
   - **Step 4 (Event emission & catalog indexing)**: Registers the deliverable in `CatalogStore` with deterministic URN and full Git provenance, and broadcasts `TeamEvent::ArtifactSaved` over IPC to notify live cockpits and clients.
6. **Crash recovery & orphan GC**: `reconcile_pointers` runs automatically on daemon startup to repair pointers from committed SQLite events and garbage-collect uncommitted orphan files from crashes between step 1 and step 2.

Previous: [DAG Workflow Template Schema](dag-schema.md) | [Index](./README.md) | Next: [Pre-Built Team Templates](built-in-templates.md)
