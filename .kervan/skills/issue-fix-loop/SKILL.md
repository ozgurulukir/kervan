---

name: issue-fix-loop
description: Work the GitHub issue queue — pick ready issues in dependency order (or create the issue for an ad-hoc report), resolve each on a fresh branch, open a PR, then hand off to review-fix-loop. Shares the loop-budget and stop-rule contract in the fix-loop skill.
---

# Issue Fix-Loop (`issue-fix-loop`)

Work a GitHub issue queue: resolve each ready issue on a fresh branch and
open its PR, then hand off — the review rounds that follow belong to
`review-fix-loop`. This skill owns the **queue entry point** only. The
shared contract — loop budget and the smartui ask (§1–§2), verified issue
identity (§3), stop rules (§4), queue state (§5), result channel (§6),
observability pointers (§7) — lives in the `fix-loop` skill; load it first
and apply it unchanged. This file adds only what is specific to starting
from issues.

Load order: `Skill(skill: "fix-loop")` (contract) →
`Skill(skill: "issue-fix-loop")` (this file). The hand-off to
`review-fix-loop` fires the moment this entry opens the PR: from that point
the remaining work is review rounds, which the review entry owns — with the
budget and the per-item round count carried over, not reset. This entry
never babysits its own PR through review rounds, and the two entries never
run over the same PR at once.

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

- Dependency order (§1 item 1) decides what is next; the loop budget
  (`fix-loop` §1) decides how many rounds each item may burn. With
  `until-all-solved`, keep picking the next ready issue until none remain, a
  per-item ceiling hits (that item stops; the queue continues), or a stop
  rule fires.
- Fresh branch per PR, cut from the current base, named from the **resolved**
  issue number: `fix/<issue>-<slug>`. When PRs stack (a shared base change),
  state the stack and merge order in every PR body.

## 3. Per-issue loop

1. **Resolve** on the branch. Ship tests with the fix — a regression test per
   bug, hermetic (tempdir seams), never touching real `~/.kervan`.
2. **Open the PR** with what changed, why, verification evidence, and merge
   notes (stacking, conflicts, rollback). Grouping rationale goes in the body
   when issues share a PR.
3. **Hand off to review.** The moment the PR is open, ownership passes to
   `review-fix-loop` (contract §4 merge outcome applies unchanged). This
   entry stops here; it does not run the review DAG itself, merge, or fix
   review findings — that is the review entry's loop, entered with the
   budget and round count carried over.

## 4. Close-out

- Merged (by the review entry): the issue auto-closes on the merge commit
  reference; queue state (contract §5) is updated — by whichever entry holds
  the item at that point — to closed with the PR number and verdict.
- Stopped (budget, ceiling, human-required, environment): leave the PR open,
  post the remaining-work summary on the PR, and record the state so the
  next session resumes instead of restarting.
