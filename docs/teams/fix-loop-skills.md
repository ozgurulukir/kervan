# Fix-Loop Skills

[Home](../../README.md) > [teams](./README.md) > **Fix-Loop Skills**

## 7. The Fix-Loop Skills

Three bundled domain skills split the loop by its entry point, with the
shared rules stated once in the contract skill (entries may restate a guard
for protective redundancy, but the contract text wins on any conflict) so
the two entries cannot drift apart:

- **`fix-loop`** (`.kervan/skills/fix-loop/SKILL.md`) — the shared contract,
  not a loop itself: the loop budget (`LOOP_BUDGET=until-all-solved` or a
  fixed round count, both bounded by an absolute ceiling of 10 rounds per
  issue/PR; headless runs default to 3), the smartui ask when the budget or
  entry is unspecified (web gateway `form`, plain question elsewhere, never
  in headless runs), verified issue/PR identity (resolve a `#NNNN` against
  GitHub before writing it into a branch, todo, comment, or PR title —
  #1162), the merge outcome (merge only on `VERDICT=APPROVE` with no
  `BLOCKING` and `TEAM_APPROVED=true`; nits only ⇒ `APPROVE_WITH_NITS`,
  comment, no merge), the stop rules, the todo-list queue state, the
  file-based result channel (verdicts travel as deliverable files; the
  2 000-char follow-up snippet is a pointer, not the payload), and the
  observability pointers for unattended runs (`live.jsonl` feed,
  `telemetryStats` origin splits, wake history).
- **`issue-fix-loop`** (`.kervan/skills/issue-fix-loop/SKILL.md`) — the queue
  entry: pick the next ready issue by dependency order (ready = its
  dependencies are closed or resolved in an open stacked PR), or — for an
  ad-hoc report with no issue yet — create the issue first and use the number
  GitHub returns. One issue (or one tightly-coupled group) per PR, each on a
  fresh branch named from the resolved number. The moment the PR opens,
  ownership hands off to `review-fix-loop` for the review rounds.
- **`review-fix-loop`** (`.kervan/skills/review-fix-loop/SKILL.md`) — the PR
  entry, for babysitting an existing PR: verify the PR and check out its own
  head branch, then rounds of verdict-read → fix-in-PR → re-review until
  `VERDICT=APPROVE` with no `BLOCKING` and `TEAM_APPROVED=true`, the budget
  exhausts, a stop rule fires, or a round produces no new information (the
  stall rule: stop and report instead of burning rounds re-reading the same
  verdict). This is authoring-side; the user `pr-review` skill instead
  evaluates other people's PRs and never merges.

All three are advertised via `DOMAIN_SKILL_HINTS` in `startup.rs`. An
`issue-fix-loop` run hands off to `review-fix-loop` the moment its PR opens;
the budget, the per-item round count (carried over, not reset), and the
queue state carry over.

## See also

- [Features & command reference](../features/README.md)
- [Configuration reference](../configuration/README.md)
- [Engine internals](../internals/README.md)
- [Usage guide](../usage/README.md)

## Terminal bookkeeping (issue #1186)

The long-lived fixture executor retains terminal team snapshots for status readers but bounds them: every terminal close evicts the oldest completed/failed/aborted entries beyond `MAX_RETAINED_TERMINAL_TEAMS` through `remove_team`. A DAG task that panics returns a `JoinError` without its payload; the executor maps the task id back to its agent, transitions the node and agent to `Failed`, skips dependents, and persists the snapshot. The failed run no longer holds a parallelism slot or looks still-running to the stall sweep.

Previous: [Multi-Project Fleet Orchestration](fleet-orchestration.md) | [Index](./README.md) | Next: [Kervan Internals: How the Engine Works](../internals/workspace.md)
