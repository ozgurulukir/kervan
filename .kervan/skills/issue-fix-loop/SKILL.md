---
name: issue-fix-loop
description: Work the GitHub issue queue end to end — pick ready issues in dependency order (or create the issue for an ad-hoc report), resolve each on a fresh branch, open a PR, pass the independent review gate, merge or fix in-PR. Shares the loop-budget and stop-rule contract in the fix-loop skill.
---

# Issue Fix-Loop (`issue-fix-loop`)

Work a GitHub issue queue end to end: resolve → PR → independent adversarial
review → merge, or fix inside the same PR and re-review. This skill owns the
**queue entry point** only. The shared contract — loop budget and the smartui
ask (§1–§2), verified issue identity (§3), stop rules (§4), queue state (§5),
result channel (§6) — lives in the `fix-loop` skill; load it first and apply
it unchanged. This file adds only what is specific to starting from issues.

Load order: `Skill(skill: "fix-loop")` (contract) →
`Skill(skill: "issue-fix-loop")` (this file). When a loop moves from an
issue to babysitting its PR through review rounds, hand off to
`review-fix-loop` with the budget and queue state carried over — do not run
both entries over the same PR.

---

## 1. Entry: where the issue comes from

1. **Queue trigger** ("fix the queue", "next issue"): pick the next **ready**
   issue by dependency order — ready means every issue it depends on is
   closed or already resolved in an open stacked PR.
2. **Named issue**: the user gave a number — verify it resolves before
   branching (`gh issue view <N>`; contract §3). A number that does not
   resolve stops the loop until the identity is corrected.
3. **Ad-hoc report** (bug report, screenshot, operator complaint — no issue
   exists yet): create the issue **first** (`gh issue create`), then use the
   number GitHub returns. Never estimate the next number, and never name a
   branch `fix/<N>-…` before the issue exists (#1162). If `gh` cannot create
   it (auth, network), that is environment-blocked (contract §4): record the
   evidence and stop — do not improvise a placeholder number.

One issue (or one tightly-coupled group sharing a mechanism) per PR. Group
only when the fixes touch the same code path; unrelated issues never share a
PR.

## 2. Queue order

- Dependency order (§1.1) decides what is next; the loop budget
  (`fix-loop` §1) decides how many items/rounds this run may touch. With
  `until-all-solved`, keep picking the next ready issue until none remain,
  the ceiling hits, or a stop rule fires.
- Fresh branch per PR, cut from the current base, named from the **resolved**
  issue number: `fix/<issue>-<slug>`. When PRs stack (a shared base change),
  state the stack and merge order in every PR body.

## 3. Per-issue loop

1. **Resolve** on the branch. Ship tests with the fix — a regression test per
   bug, hermetic (tempdir seams), never touching real `~/.kervan`.
2. **Open the PR** with what changed, why, verification evidence, and merge
   notes (stacking, conflicts, rollback). Grouping rationale goes in the body
   when issues share a PR.
3. **Review**: run or join the independent review DAG (`AGENTS.md` §5). The
   author never self-approves; the reviewer reads to refute. Verdicts are
   machine-readable (`VERDICT` / `BLOCKING` / `NITS`) and travel as files
   (contract §6).
4. **Merge only on `VERDICT=APPROVE` with no `BLOCKING`**. Nits only ⇒
   comment, do not merge on nits alone unless the run's doctrine says
   otherwise.
5. **On `REQUEST_CHANGES`**: fix inside the same PR, push, and re-review.
   Never open a fix-up PR for review findings — the loop closes in the
   original PR. If the fixes need more rounds than the remaining budget,
   hand off to `review-fix-loop` (it owns the PR from here) or stop per
   contract §4 with the remaining-work summary.

## 4. Close-out

- Merged: the issue auto-closes on the merge commit reference; update the
  queue state (contract §5) to closed with the PR number and verdict.
- Stopped (budget, ceiling, human-required, environment): leave the PR open,
  post the remaining-work summary on the issue, and record the state so the
  next session resumes instead of restarting.
