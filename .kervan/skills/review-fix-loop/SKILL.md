---

name: review-fix-loop
description: Drive an existing PR through review rounds — read verdicts as files, fix BLOCKING findings in-PR, re-review, merge only on VERDICT=APPROVE + TEAM_APPROVED=true. For authoring-side PR babysitting; distinct from the user pr-review skill (evaluates other people's PRs) and from issue-fix-loop (starts from issues). Shares the fix-loop contract.
---

# Review Fix-Loop (`review-fix-loop`)

Drive an **existing** pull request through its review rounds: read the
verdict, fix what blocks, re-review, merge — or stop when the budget or a
stop rule says so. This skill owns the **PR entry point**: the PR already
exists (opened by `issue-fix-loop`, or by the operator), so there is no
queue to pick from and no branch to invent.

The shared contract — loop budget and the smartui ask (§1–§2), verified
identity (§3), stop rules (§4), queue state (§5), result channel (§6),
observability pointers (§7) — lives in the `fix-loop` skill; load it first
and apply it unchanged. This file adds only what is specific to starting
from a PR.

Not this skill: the user `pr-review` skill _evaluates_ other people's open
PRs and posts a verdict (never merges). `review-fix-loop` is authoring-side:
it answers verdicts on your own PR. The two never run on the same PR in the
same loop.

Load order: `Skill(skill: "fix-loop")` (contract) →
`Skill(skill: "review-fix-loop")` (this file). A typical run arrives here by
hand-off from `issue-fix-loop` after the first PR is open.

---

## 1. Entry: resolve the PR before touching it

- A PR number from the user, a queue artifact, or a wake payload is verified
  before any push (`gh pr view <N>`; contract §3). A PR that does not resolve
  — or whose head branch does not match the queue state — stops the loop
  until the identity is corrected; never guess a branch or a number (#1162).
- Check the PR out on its own head branch. Review-round fixes push **to that
  branch**; a `fix/<pr>-…` side branch exists only when the operator asks for
  a stacked fix-up, and then the stack order goes in both PR bodies.
- Read what already happened before acting: existing reviews, inline
  threads, CI status, and the latest verdict file (contract §6). A finding a
  prior round already raised — and a later commit already answered — is
  verified, not re-litigated.

## 2. Round procedure

One round = one verdict read + at most one fix push + one re-review.

1. **Read the verdict** (file first, then the PR). Classify per contract §4
   (merge outcome): `APPROVE` with no `BLOCKING` and `TEAM_APPROVED=true` ⇒
   step 4 (merge). `REQUEST_CHANGES` / any `BLOCKING` ⇒ step 2. Nits only
   (`APPROVE_WITH_NITS`) ⇒ comment, do **not** merge — the run ends
   COMMENT_ONLY with the nits noted on the PR (contract §4); there is no
   per-run override.
2. **Fix in-PR.** Address every BLOCKING finding inside the same PR — never
   open a fix-up PR for review findings. Keep the fix scoped to the finding;
   a finding that needs scope the PR does not have becomes a new issue
   (created first, contract §3), not silent scope creep.
3. **Re-review.** Run or join the independent review DAG (`AGENTS.md` §5);
   the author never self-approves. Declare the remaining budget in the task /
   todo text so the round count survives a session boundary (contract §5).
4. **Merge** only per contract §4 (`VERDICT=APPROVE`, no `BLOCKING`,
   `TEAM_APPROVED=true`). Update the queue state to merged with the verdict
   and round number.

## 3. Budget behaviour

- When this entry is entered by hand-off from `issue-fix-loop`, the budget
  and the per-item round count carry over — rounds already burned against
  this PR count against the ceiling; the counter does not reset at hand-off.
- On exhaustion: leave the PR open, post the remaining BLOCKING findings and
  the next step on the PR, and record the state — the next session resumes
  the loop instead of re-deriving it.
- A round that produces no new information (same verdict, same findings, no
  push) does not count as progress: stop and report the stall instead of
  burning rounds re-reading it.

## 4. Close-out

- Merged: queue state → merged (contract §5); the linked issue closes via the
  merge reference when the PR started from `issue-fix-loop`.
- Stopped: PR stays open with the remaining-work summary on it; state
  recorded for resume.
