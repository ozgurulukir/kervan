# Cost Rollups and Double Counting

[Home](../../README.md) > [smartui](./README.md) > **Cost Rollups and Double Counting**

## Cost rollups and double counting

One team run reaches the feed more than once, so a naive `sum(cost_usd)` over
every `task.completed` line overstates spend — up to 2x on a team-heavy window.
A spec that aggregates the feed (usually through a `data` binding into
`metrics` / `table` / `chart`) has to pick one source per question.

What the feed carries for a single team execution:

- **One `task.completed` per sub-agent** — `agent: "<id>"` plus `cost_usd`,
  `tokens_in` / `tokens_out`, `turns`, `model`, `ok`, `duration_ms`, emitted
  unconditionally when the agent's turn finishes
  (`kervan-core/src/engine/team/executor.rs`, the `usage_extras_json` call
  site).
- **One rollup `task.completed` per team close** under `agent: "team-rollup"` —
  `rollup: true`, `team_id`, `success`, `agents`, `tokens_total`, `cost_usd`
  (the sum of the child rows), `duration_ms`, and
  `agents_detail[]{agent, status, tokens, cost_usd}`. Built by `rollup_fields`
  (`kervan-core/src/engine/team/budget.rs`) and gated by `teams.telemetry_emit`
  (default `true`), so it is absent — not zero — when that knob is off.
- **Optionally one `fixture.run.end`** for fixture-driven work, repeating the
  same run's `cost_usd`; the renderer keeps that spend in its own group and
  never mixes it into the task rollups.

Example: a team of two agents costing $0.60 and $0.46 writes three
`task.completed` lines — $0.60, $0.46 and a $1.06 rollup. Summing all three
yields $2.12; the real spend is $1.06.

**Pick exactly one aggregation source.**

- Per-agent breakdown → child rows only: `agent != "team-rollup"` (each run
  counted once).
- Per-team breakdown → rollup rows only: `rollup == true`, with
  `agents_detail[]` authoritative for the children.
- Never both. Mixing them is the 2x error above. With `teams.telemetry_emit`
  disabled only the child rows exist; with an old window whose children
  rotated out, only the rollup survives — a consumer that hardcodes one source
  sees zero in the other case.
- Per-model breakdown must use child rows: the rollup carries `tokens_total`,
  no `model`.
- Fixture spend (`fixture.run.end`) stays out of task sums entirely.

**Verification.** Two checks, both cheap:

1. In-payload invariant — every rollup's `cost_usd` equals the sum of its own
   `agents_detail[].cost_usd`. `rollup_fields` derives it that way and
   `rollup_fields_sums_agent_rows` (same file) pins it; a mismatch in a live
   feed means a corrupted or hand-edited line.
2. Cross-source — aggregate a window both ways (children only, then rollups
   only) and compare. Equal totals are the healthy case: a rollup's `cost_usd`
   IS the sum of its children. Unequal totals mean the window cut a team apart
   (a rollup inside `events/live.jsonl` whose children fell into the rotated
   `events/live.1.jsonl`), so merge both files or widen the window:

```bash
python3 - <<'PY'
import json, os
rows = []
for name in ("live.1.jsonl", "live.jsonl"):          # rotation order, oldest first
    path = os.path.expanduser(f"~/.kervan/events/{name}")
    with open(path, encoding="utf-8") as fh:
        rows += [json.loads(l) for l in fh if l.strip()]
tasks = [r for r in rows if r.get("kind") == "task.completed"]
child = sum(r.get("cost_usd", 0) or 0 for r in tasks if r.get("agent") != "team-rollup")
rollup = sum(r.get("cost_usd", 0) or 0 for r in tasks if r.get("agent") == "team-rollup")
naive = sum(r.get("cost_usd", 0) or 0 for r in tasks)
print(f"child rows ${child:.2f} | rollups ${rollup:.2f} | naive sum ${naive:.2f}")
PY
```

A naive sum near `child + rollup` with `child ≈ rollup` is the expected
team-heavy signature, not a bug in the feed.

**What the built-in panels do.** `telemetry` draws a rollup header followed by
one row per `agents_detail` child, and `teleGroup` skips the standalone line
for an agent already shown under its team, so the panel never lists a run
twice; it draws no grand total, and the `CSV` / `MD` export walks that same
grouped model. A custom `metrics` / `table` / `chart` node has no grouping
logic — it renders whatever the binding hands it, so the rule above is the
spec author's job.

`telemetry` also folds fixture runs down to their single representation. The
fixture dispatcher executes each run as a one-agent team (`fixture-<id>`, whose
sole agent id is the run id), so a fixture run reaches the feed three times:
`fixture.run.end`, that agent's `task.completed` line, and the wrapper team's
rollup. `teleRow` keeps the run id parsed out of the `fixture.run.end` reason,
and `teleGroup` drops both task-side copies, so the fixture group is the only
place that spend is drawn and the run chip counts grouped rollups (a wrapper
team is not a task run). New fixture runs no longer write the wrapper rollup at
all — the dispatcher opts the team out with `AgentTeam::without_rollup` — but
rows written before that landed still carry all three, so the fold stays and
covers history. External consumers apply the aggregation rule above either way.

Two boundaries worth knowing. The run id is `<fixture>:<epoch-second>:<seq>`,
where `<seq>` is per-process and not persisted, so a restart inside the same
second can reuse one — harmless for the fold (each run still keeps its own
`fixture.run.end`, so nothing is double-counted or zeroed), but it means the id
is not a durable key. And the fold matches on ids, never on adjacency: a
node-badged line (`dispatch.remote`, a peer's attribution) whose agent happens
to match a run id is left alone, because it is not a copy of the local run.

Previous: [SmartUI — In-Chat Rich UI (Web Gateway)](overview.md) | [Index](./README.md) | Next: [Live Data Binding & Action Round-Trip](live-binding.md)
