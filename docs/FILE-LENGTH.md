# File-length policy (the ratchet)

Production source files stay small. When one is already too big, it is allowed
to shrink — never to grow, and never at the price of the repo as a whole.

This is enforced in CI by `scripts/check-file-length.mjs`; the self-tests are
`scripts/check-file-length.test.mjs` (`node --test scripts/check-file-length.test.mjs`).

## The rule

- **Limit:** 300 lines per file.
- **Counted:** every tracked `*.rs`, `*.ts`, `*.tsx` file from `git ls-files`.
- **Excluded:** `*.test.ts`, `*.test.tsx`, and anything under
  `kervan-core/tests/` — test fixtures are allowed to be lists.
- **Grandfathered:** files already over 300 lines are pinned in
  `scripts/file-length-allowlist.json` with the size they had when they were
  pinned. A pinned file must not exceed its pinned number.

Two files hold the baseline:

| File                                 | Holds                                                        |
| ------------------------------------ | ------------------------------------------------------------ |
| `scripts/file-length-allowlist.json` | `{ "path": <max lines> }` per over-limit file                |
| `scripts/file-length-budget.json`    | `max_total_lines` — the ceiling for the **sum** of the above |

### Allowlist entry shapes

Legacy entries are plain numbers. An entry that only exists because someone
decided to allow growth carries its justification:

```json
{
  "kervan-core/src/config.rs": 3094,
  "gateways/telegram/src/gateway.ts": {
    "max": 1223,
    "reason": "2026-11 extraction rewrites block the split (#412)"
  }
}
```

Both shapes are read through one accessor, so the 194 legacy numbers keep
working and are never rewritten just to change their shape. An object entry
must carry a `reason` that references an issue (`#123`) — CI checks that.

## The three commands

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

Exit codes: `0` ok, `1` policy violation (check failed, or a write was refused
because the tree/budget would get worse), `2` usage error or refusal to write
(missing `--reason`, untracked path, …).

### `--update` is one-way

For every over-limit file it will:

- **lower** an existing entry to the file's current size, or
- **remove** an entry once the file is back at ≤ 300 lines (or is no longer
  tracked).

It will **not** raise an entry and will **not** create a new one. If any file
needs a decision, `--update` exits non-zero, lists exactly which paths need one,
and leaves the allowlist byte-for-byte unchanged — there is no partial write.
On an already-current tree it is a no-op.

### `--override` is the only way up

`--override` refuses without `--reason`, when the reason does not reference an
issue, when the path is not a tracked production file, and when the file is not
actually over 300 lines. It stores `{ "max": <lines>, "reason": "<why>" }`,
prints `old -> new` and the budget delta, and — like `--update` — refuses to
write a baseline that would break the global budget.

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
`--update`: it needs its own flag, a reason that references an issue, and it
prints a loud warning. If you raise it, quote that reason in the commit message
and the PR body.

The budget never needs to be checked by hand: CI fails if the sum exceeds it.

## When you need to grow a file

1. **Prefer splitting.** That is the point of the ratchet; a 900-line gateway
   module is almost always two modules.
2. If the split is genuinely blocked (extraction in progress, generated-ish
   table, a refactor landing next week), record it:

   ```bash
   node scripts/check-file-length.mjs --override gateways/web/src/server.ts \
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

- The ratchet scans `*.rs`, `*.ts`, `*.tsx` only. `.mjs` tooling (including the
  checker itself) and shell scripts are outside it — they are not counted and
  not capped.
- Line counts include a trailing newline as a line, which is why a 400-line
  file is pinned at 401. The number is only ever compared with itself, so this
  is stable; do not "fix" it, the baseline is calibrated to it.

## Local habits

- Run the check before pushing; it takes well under a second.
- `--update` after a split is not optional — the stale entry keeps holding
  budget lines hostage. The checker prints a `note:` when entries are stale.
- Never hand-edit a number upward in the allowlist. CI will notice, and the PR
  will be asked for the reason the flag would have recorded.
