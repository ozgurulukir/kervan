---

name: fix-loop
description: Shared contract for the two fix-loop skills — resolves a loop budget (until-all-solved or fixed N), asks via smartui when unspecified, and requires verified issue/PR identity. Pick issue-fix-loop for queue work, review-fix-loop for an existing PR.
---

# Fix-Loop Contract (`fix-loop`)

This skill is the **shared contract**; it is not itself a loop. Two entry
skills consume it, and each owns exactly one entry point so their scopes do
not overlap:

| Entry skill       | Trigger                                                                                  | Owns                                               |
| ----------------- | ---------------------------------------------------------------------------------------- | -------------------------------------------------- |
| `issue-fix-loop`  | "fix the queue / next issue(s)", an issue number, an ad-hoc bug report with no issue yet | queue order, issue creation, branch + PR per issue |
| `review-fix-loop` | "babysit PR #N", "drive this PR through review", an existing PR with review rounds ahead | review rounds, fix-in-PR, merge gate               |

The other sections below are the parts both entries share. Keep them here —
do not re-decide them in the entry skills; where an entry restates a guard
for protective redundancy (notably the §3 identity rule), the contract text
wins on any conflict. A rule stated twice drifts — that is how the nits-only
merge outcome once contradicted itself across the two entries (#1163
round-1 review).

---

## 1. Loop budget (declare before the first round)

Every loop declares its budget **before round 1**, in the task/todo text:

- `LOOP_BUDGET=until-all-solved` — keep going while there is solvable work
  (next ready issue, or next review round with BLOCKING findings), bounded
  only by the absolute ceiling below and the stop rules in §4. The ceiling
  bounds **rounds per item**, not items per run: a queue run may solve many
  issues, each allowed up to the ceiling.
- `LOOP_BUDGET=<N>` (fixed) — at most N rounds **per item** (issue or PR).
  Default `3` when the user gives no number **and** the run is headless/
  unattended (cron, wake, task follow-up): an unattended loop without a
  number must still stop. Interactive runs with a missing budget ask (§2)
  instead of inventing one.

`until-all-solved` is **not** "forever": it stops at the absolute ceiling
(fixed `10` rounds per issue/PR unless the user names a higher one), at a
stop rule (§4), or when the todo queue / review state reports nothing left.
A run that hits the ceiling leaves the PR/issue open with a summary of what
remains — it does not keep burning rounds.

Record the budget in the todo state (§5) so a fresh session continues the
same loop instead of restarting it.

## 2. Ask when unspecified (smartui form)

If the user named neither a budget nor an entry point — or named one but not
the other — **ask before round 1** for what is missing instead of inventing
it — on the web gateway with a smartui `form` (`formChannel`, the
`[smartui:form]` round-trip), elsewhere with one plain question. Ask only
for what is missing:

- **Budget**: `until-all-solved` (suggested default for interactive runs) vs
  a fixed number.
- **Entry**: issue queue vs a specific PR (only when both are plausible).

```smartui
{"children":[{"type":"card","title":"Fix-loop budget","tone":"info","children":[{"type":"form","name":"fix-loop-options","action":"start-fix-loop","title":"How should this loop run?","submit":"Start","fields":[{"name":"budget","label":"Loop budget","type":"select","options":[{"value":"until-all-solved","label":"Until all solved (ceiling 10 rounds/item)"},{"value":"3","label":"3 rounds"},{"value":"5","label":"5 rounds"},{"value":"1","label":"1 round only"}],"value":"until-all-solved"},{"name":"entry","label":"Entry point","type":"select","options":[{"value":"issue","label":"Issue queue"},{"value":"review","label":"Existing PR review loop"}],"value":"issue"}]}]}]}
```

When the `[smartui:form]` payload arrives, treat its `values` as the
operator's answer and start; do not re-ask. A `budget` of `until-all-solved`
still carries the §1 ceiling and §4 stop rules. If the user stated **both**
the budget and the entry point, skip the form — asking a question already
answered is friction, not diligence. Headless runs (cron/wake/task
follow-ups, sub-agent teams) never emit a form: use the stated budget or the
headless default.

## 3. Identity: never invent a number (#1162)

An issue or PR number is **resolved, never generated**:

- Ad-hoc report, no issue yet: create it first (`gh issue create`), use the
  number GitHub returns. Never estimate the next number.
- A `#NNNN` from the user, a queue listing, or a prior artifact: verify it
  resolves (`gh issue view <N>` / `gh pr view <N>`) before writing it into a
  branch name, todo text, code comment, or PR title.
- Branch names follow the resolved identity: `fix/<issue>-<slug>` for
  `issue-fix-loop`. Review-round fixes push to the PR's **own head branch**
  (no side branch, no invented number) unless the operator explicitly asks
  for a stacked fix-up.

A number that does not resolve stops the loop (§4) — correct it on the
artifact (rename branch, rewrite references) before continuing. See #1162.

## 4. Stop rules (shared)

- **Budget exhausted** (§1): stop; leave PRs/issues open with a remaining-work
  summary.
- **Human-required signals** — stop and flag instead of improvising: a
  credential or secret is needed, a billing/payment decision, a product/UX
  decision with no in-repo answer, force-push/history rewriting on shared
  branches.
- **Never merge on your own verdict.** A clean self-review is not `APPROVE`;
  the review must come from an agent that did not author the change
  (`AGENTS.md` §4 merge gate, §5 DAG).
- **Merge outcome (shared — do not restate differently in an entry):** merge
  only on `VERDICT=APPROVE` with no `BLOCKING` **and** `TEAM_APPROVED=true`
  (`AGENTS.md` §5 executor discipline). Nits only ⇒ `APPROVE_WITH_NITS`:
  comment, do **not** merge (COMMENT_ONLY). This is the repo doctrine; there
  is no per-run override in either entry skill.
- **Environment-blocked** (no systemd host, no device, no network): record
  the evidence on the issue/PR and move on to the next item; do not fake a
  verification. On a PR-entry run there is no next item — the loop stops.
- **Invalid / already-resolved**: close or comment with the contradicting
  evidence (file:line, commit, test) instead of implementing a stale
  prescription. Validation findings that contradict the issue body win over
  the issue's own prescription — record the correction first.

## 5. Queue state (shared)

Record per-item state where the next wake/session can read it — the TodoWrite
list is the durable surface (chat memory does not survive a fresh session):

- issue # · branch · PR # · loop budget · current round (1..min(budget,
  ceiling); for `until-all-solved`, budget := ceiling) · current verdict ·
  outcome file path

Update it at every transition (picked up → PR open → verdict → merged/
closed). A session that finds state without a matching PR or verdict
re-derives it from `gh` before acting.

## 6. Result channel (shared)

Verdicts, reviews, and reports travel as **files** (`output_file`
deliverables, PR bodies, issue comments), never as prompt text. A chained
follow-up prompt carries only a pointer: the wake/task follow-up snippet is
capped at 2 000 chars (`FOLLOWUP_SNIPPET_CHARS`), so the full text lives in
the file the prompt names. In a chained run, each step reads the previous
step's file and writes its own; a step that cannot find its input file stops
loudly instead of guessing.

## 7. Observability pointers

For unattended runs (cron/wake/task/team), the timeline lives outside the
loop's own files:

- Events feed (`live.jsonl`): `cron.run.*`, `task.started/completed/skipped`,
  `wake.skipped`, team rollups.
- `telemetryStats`: `turns_by_origin`/`tokens_by_origin` split
  cron/wake/task/team spend from interactive turns.
- Wake history: fired/skipped wakes with reasons; guard skips are auditable,
  not silent.
