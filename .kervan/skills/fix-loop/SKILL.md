---
name: fix-loop
description: Run the issue-driven fix-loop queue — pick the next ready issue, resolve it on a branch, open a PR, pass the independent review gate, merge or fix in-PR, and stop at max-rounds.
---

# Issue Fix-Loop (`fix-loop`)

This skill codifies the operator doctrine for working a GitHub issue queue end to end: resolve → PR → independent adversarial review → merge, or fix inside the same PR and re-review. It connects the merge gate (`AGENTS.md` §4) and the PR-review DAG (§5) into one repeatable procedure so a queue run does not re-derive wave order, stop conditions, and state bookkeeping from scratch.

---

## 1. Queue order

- Pick the next **ready** issue by dependency order: an issue is ready when every issue it depends on is closed or already resolved in an open stacked PR. Validation findings that contradict the issue body win over the issue's own prescription — record the correction on the issue before fixing.
- One issue (or one tightly-coupled group sharing a mechanism) per PR. Group only when the fixes touch the same code path; unrelated issues never share a PR.
- Fresh branch per PR, cut from the current base. When PRs stack (a shared base change), state the stack and merge order in every PR body.

## 2. Per-issue loop

1. **Resolve** on the branch. Ship tests with the fix — a regression test per bug, hermetic (tempdir seams), never touching real `~/.kervan`.
2. **Open the PR** with what changed, why, verification evidence, and merge notes (stacking, conflicts, rollback). Grouping rationale goes in the body when issues share a PR.
3. **Review**: run or join the independent review DAG (`AGENTS.md` §5). The author never self-approves; the reviewer reads to refute. Verdicts are machine-readable (`VERDICT` / `BLOCKING` / `NITS`).
4. **Merge only on `VERDICT=APPROVE` with no `BLOCKING`** (`TEAM_APPROVED=true`). Nits only ⇒ comment, do not merge on nits alone unless the queue doctrine for this run says otherwise.
5. **On `REQUEST_CHANGES`**: fix inside the same PR, push, and re-review. Never open a fix-up PR for review findings — the loop closes in the original PR.

## 3. Stop rules (explicit)

- **Max-rounds ceiling**: declare the budget up front (default 3 rounds per issue). At the ceiling, stop fixing and leave the PR open with a summary of what remains — do not keep burning rounds.
- **Human-required signals** — stop and flag the issue instead of improvising: a credential or secret is needed, a billing/payment decision, a product/UX decision with no in-repo answer, or force-push/history rewriting on shared branches.
- **Never merge on your own verdict.** A clean self-review is not `APPROVE`.
- **Environment-blocked** (no systemd host, no device, no network): record the evidence on the issue and move to the next ready issue; do not fake a verification.
- **Invalid / already-resolved issues**: close or comment with the contradicting evidence (file:line, commit, test) instead of implementing a stale prescription.

## 4. Result channel

- Verdicts, reviews, and reports travel as **files** (`output_file` deliverables, PR bodies, issue comments), never as prompt text. A chained follow-up prompt carries only a pointer: the wake/task follow-up snippet is capped at 2 000 chars (`FOLLOWUP_SNIPPET_CHARS`), so the full text lives in the file the prompt names.
- In a chained run, each step reads the previous step's file and writes its own. If a step cannot find its input file, it stops loudly instead of guessing.

## 5. Queue state

Record per-issue state where the next wake/session can read it — the TodoWrite list is the durable surface (chat memory does not survive a fresh session):

- issue # · branch · PR # · current verdict · round (1..max) · outcome file path

Update it at every transition (picked up → PR open → verdict → merged/closed). A session that finds state without a matching PR or verdict re-derives it from `gh` before acting.

## 6. Observability pointers

- Events feed (`live.jsonl`): `cron.run.*`, `task.started/completed/skipped`, `wake.skipped`, team rollups — the timeline for unattended runs.
- `telemetryStats`: `turns_by_origin`/`tokens_by_origin` split cron/wake/task/team spend from interactive turns.
- Wake history: fired/skipped wakes with reasons; guard skips are auditable, not silent.
