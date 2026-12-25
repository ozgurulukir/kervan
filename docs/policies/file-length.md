# File-length policy (the ratchet)

[Home](../../README.md) > [policies](./README.md) > **File-length policy (the ratchet)**

## Contents

- [The rule](#the-rule)
- [Allowlist entry shapes](#allowlist-entry-shapes)
- [The four commands](#the-four-commands)
- [`--update` is one-way](#--update-is-one-way)
- [`--update` is all-or-nothing, on purpose](#--update-is-all-or-nothing-on-purpose)
- [`--override` is the only way up](#--override-is-the-only-way-up)
- [Why a global budget](#why-a-global-budget)
- [When you need to grow a file](#when-you-need-to-grow-a-file)
- [Known scope limits](#known-scope-limits)
- [Local habits](#local-habits)

Production source files stay small. When one is already too big, it is allowed
to shrink — never to grow, and never at the price of the repo as a whole.

This is enforced in CI by `scripts/check-file-length.mjs`; the self-tests are
`scripts/check-file-length.test.mjs` (`node --test scripts/check-file-length.test.mjs`).

For the enforced **per-function** 300-line cap (Rust and TypeScript), see
[FUNCTION-LENGTH.md](function-length.md). Running `node scripts/check-file-length.mjs`
checks both budgets.

## The rule

- **Limit:** 300 lines per file.
- **Counted:** every tracked `*.rs`, `*.ts`, `*.tsx`, `*.js`, `*.mjs`,
  `*.cjs`, `*.sh`, `*.ps1` file from `git ls-files` (#473: the gateway
  bundles and ops scripts were previously unbounded).
- **Excluded:** `*.test.*` (any language), Rust `#[cfg(test)]` companions
  (`*_tests.rs`, `tests.rs`, and files under a `tests/` subdirectory,
  reached via `#[path]` or `mod tests;` — #990 aligns this with the
  per-function ratchet in [FUNCTION-LENGTH.md](function-length.md);
  #996 shares one `isTestCompanion` definition between both checkers),
  anything under `kervan-core/tests/`, `deploy/` (ops artifacts tracked
  separately), and `ui/public/vendor/` (vendored third-party
  bundles). Test fixtures are allowed to be lists; test companions are test
  code by construction and share the `kervan-core/tests/` exemption.
- **Grandfathered:** files already over 300 lines are pinned in
  `scripts/file-length-allowlist.json` with the size they had when they were
  pinned. A pinned file must not exceed its pinned number.

Two files hold the baseline:

| File                                 | Holds                                                        |
| ------------------------------------ | ------------------------------------------------------------ |
| `scripts/file-length-allowlist.json` | `{ "path": {"max", "reason"} }` per over-limit file          |
| `scripts/file-length-budget.json`    | `max_total_lines` — the ceiling for the **sum** of the above |

### Allowlist entry shapes

Every entry is an object carrying its cap **and** its justification:

```json
{
  "kervan-core/src/config.rs": {
    "max": 3254,
    "reason": "stream truncation, instruction budget, and persistence validation (#560, #562)"
  },
  "gateways/telegram/src/gateway.ts": {
    "max": 1271,
    "reason": "reviewed and merged growth from the PR stack #540 through #547"
  }
}
```

The `reason` must reference an issue (`#123`) **and** say what it means — at
least 8 characters of explanation besides the reference — and CI checks both.

Plain numbers are still _read_, so an old tree keeps passing, but they are the
one shape nobody justified; check mode counts them and prints how many are
left. The checked-in allowlist was migrated to the single object shape in
2026.11.7: 88 grandfathered caps became `{ "max": <unchanged>, "reason":
"grandfathered cap carried over unchanged … (#433)" }`, and neither the caps
nor the budget total (168,550 lines) moved. A self-test now asserts the file
carries zero plain numbers, so the advisory can only ever mean a new
unjustified entry.

Either shape must carry a **positive** integer: `0` and negatives are malformed,
not caps. A negative number would subtract from the allowlist total and quietly
mint budget headroom (which is how `--override` used to be reachable by editing
one integer), so the checker now refuses the whole baseline instead of summing
around it.

## The four commands

```bash
# 1. Check (what CI runs). Nothing is written.
node scripts/check-file-length.mjs

# 2. Re-baseline after shrinking files. LOWER or REMOVE only.
node scripts/check-file-length.mjs --update

# 3. Allow one file to grow, with a reason. The only way up.
node scripts/check-file-length.mjs --override <path> --reason "<why> (#NNN)"

# 4. Raise the global budget. Rare, loud, its own act.
node scripts/check-file-length.mjs --raise-budget <n> --reason "<why> (#NNN)"
```

Exit codes: `0` ok, `1` policy violation, `2` usage error or refusal to write
(missing `--reason`, untracked path, …). A **malformed allowlist** — a
non-object top level, a cap that is not a positive integer, a missing or
content-free reason — is fatal everywhere: exit `1` in check mode (so a
corrupted baseline can never be a green CI run) and exit `2` before any write.

### `--update` is one-way

For every over-limit file it will:

- **lower** an existing entry to the file's current size, or
- **remove** an entry once the file is back at ≤ 300 lines (or is no longer
  tracked).

It will **not** raise an entry and will **not** create a new one. If any file
needs a decision, `--update` exits non-zero, lists exactly which paths need one,
and leaves the allowlist byte-for-byte unchanged — there is no partial write.
On an already-current tree it is a no-op.

### `--update` is all-or-nothing, on purpose

While any **unlisted** over-limit file exists, `--update` refuses the whole
refresh, and that refusal is **atomic**: if even one tracked non-test source file
is over 300 lines and has no allowlist entry, _nothing_ is written — including
the pending lowerings and removals for entirely unrelated files. A partial write
would be worse than no write: it would leave the baseline half-claimed, with some
entries lowered, the rest still holding budget lines, and no record that the run
stopped halfway. So the obstruction is deliberate, not a bug.

The price of that atomicity is that legitimising a new over-limit file takes a
sequence, not one command:

1. Stage the new file out of the tree — move it aside or `git stash` it — so it
   is no longer in `git ls-files`.
2. Run `node scripts/check-file-length.mjs --update` to bank the lowerings and
   removals for everything else.
3. Restore the file.
4. Then either split it under 300 lines (no entry needed) or pin it:
   `node scripts/check-file-length.mjs --override <path> --reason "<why> (#NNN)"`.

Skipping step 1 just deadlocks: the refresh refuses, so the budget lines you
freed are never handed back, and an `--override` that would have fitted
afterwards can fail on the total. Free first, then legitimise — never both in one
step.

### `--override` is the only way up

`--override` refuses without `--reason`, when the reason is a bare issue ref
(`--reason "#999"`), when the path is not a tracked production file, and when
the file is not actually over 300 lines. A reason is prose _plus_ a ref: `#123`
**and** at least 8 characters of explanation around it. It stores
`{ "max": <lines>, "reason": "<why>" }`, prints `old -> new` and the budget
delta, and — like `--update` — refuses to write a baseline that would break the
global budget.

## Why a global budget

Per-file limits alone do not bound the repo: 194 files can each be pinned at
their current size and the total can creep upward one "just this once" at a
time. That is exactly what happened — the previous `--update` silently raised
40 entries by 4,074 lines in a single refresh.

So `scripts/file-length-budget.json` caps the **sum of every allowlist entry**
at `max_total_lines`. Check, `--update` and `--override` all enforce it:
`sum(max) <= max_total_lines`, or the run fails and names the largest
contributors. Growth therefore has to be **paid for**: to pin one file bigger,
lower or remove another entry (split a file, delete dead code) so the total
fits.

Raising the ceiling is deliberately awkward and cannot be reached from
`--update`: it needs its own flag, a reason that references an issue (and says
what it means), and it prints a loud warning. The reason is also recorded
durably in `scripts/file-length-budget.json` as `raised_reason`, next to the
number it raised, so `git log -p` shows both the why and the how-much without
anyone having to remember a terminal scrollback; if the reason cannot be
recorded, the raise is refused. If you raise the budget, still quote that reason
in the commit message and the PR body.

The starter shape is `{ "max_total_lines": <n>, "note": "<one line>" }`;
`--raise-budget` preserves `note` and adds `raised_reason`.

The budget never needs to be checked by hand: CI fails if the sum exceeds it.

One arithmetic trap worth naming: **splitting production code does not free
budget** — both halves stay counted, so the sum does not move. Test code is
the exception (#990): lines moved into an excluded home (`*.test.*`,
`kervan-core/tests/`, or a Rust `#[cfg(test)]` companion like
`executor_ask_rule_tests.rs`) leave the sum's reach, so extracting inline
tests into a `#[path]` companion now frees exactly the lines it moves. What
else frees budget: `--update` (caps left stale by files that shrank) and
entries removed outright (`--update` does this for files back at ≤ 300).

## When you need to grow a file

1. **Prefer splitting.** That is the point of the ratchet; a 900-line gateway
   module is almost always two modules.
2. If the split is genuinely blocked (extraction in progress, generated-ish
   table, a refactor landing next week), record it:

   ```bash
   node scripts/check-file-length.mjs --override gateways/telegram/src/gateway.ts \
     --reason "route table lands as data in #451 (#450)"
   ```

3. If that breaks the budget, pay for it — shrink or split something else and
   run `--update` so the freed lines are handed back:

   ```bash
   node scripts/check-file-length.mjs --update
   ```

4. Only if the repo genuinely needs more total room (a new gateway, a new
   language surface) raise the ceiling, with a reason:

   ```bash
   node scripts/check-file-length.mjs --raise-budget 152000 --reason "web gateway surface (#460)"
   ```

## Known scope limits

- The ratchet scans every tracked extension listed above, including `.mjs`
  tooling (the checker itself), `.cjs`, `.sh` and `.ps1`. It skips `*.test.*`,
  `*_tests.rs` / `tests.rs` / `tests/`-subdir companions, `kervan-core/tests/`,
  `deploy/` and `ui/public/vendor/`. The function-length ratchet
  parses only `.rs`/`.ts`/`.tsx`, so its extension gate is narrower by
  design (#996).
- Line counts follow `wc -l`: only `\n` characters count, so a
  newline-terminated 400-line file measures 400, not 401. A file with no final
  newline measures one less than its visible line count. The allowlist was
  re-baselined under this rule; numbers are only ever compared with themselves,
  so the change is stable.

## Local habits

- Run the check before pushing; it takes well under a second.
- `--update` after a split is not optional — the stale entry keeps holding
  budget lines hostage. The checker prints a `note:` when entries are stale.
- Never hand-edit a number upward in the allowlist — use `--override`, which
  records the reason next to the number. Be precise about what CI can and cannot
  see. `check` notices **(a)** a file above its recorded max, **(b)** an
  over-limit file with no entry at all, and **(c)** the **sum** of every entry
  exceeding `max_total_lines`. It does **not** notice a per-entry raise that
  leaves the sum under the budget: the total is the only thing that binds, so a
  hand-edited number is undetectable unless the total is already tight enough to
  go over. That is exactly why the `--override` ceremony exists — the reason is
  what a reviewer can check, and the tight budget is what turns the _next_
  silent raise into a loud failure rather than nobody noticing at all.

Previous: [CodeQL Scanning & Dependency Advisories](../operations/codeql-and-advisories.md) | [Index](./README.md) | Next: [Function-length policy (the ratchet)](function-length.md)
