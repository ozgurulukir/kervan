# Function-length policy (the ratchet)

[Home](../../README.md) > [policies](./README.md) > **Function-length policy (the ratchet)**

## Contents

- [The rule](#the-rule)
- [What fails](#what-fails)
- [Commands](#commands)
- [Allowlist format](#allowlist-format)
- [How to add an exception](#how-to-add-an-exception)
- [Scope limits](#scope-limits)
- [Baseline: functions over 300 lines at introduction (2026-11-22)](#baseline-functions-over-300-lines-at-introduction-2026-11-22)
- [Rust](#rust)
- [TypeScript](#typescript)
- [Remaining debt (follow-ups, not blockers)](#remaining-debt-follow-ups-not-blockers)

Companion to the [file-length ratchet](file-length.md). A file can sit under the
300-line cap while one function inside it is 900 lines long. This check enforces
a **300-line cap per function** for Rust and TypeScript production code.

Enforced in CI by `scripts/check-function-length.mjs`; its self-tests are
`scripts/check-function-length.test.mjs`
(`node --test scripts/check-function-length.test.mjs`). Running
`node scripts/check-file-length.mjs` executes **both** ratchets from one
entrypoint, which is what the local check command and the PR workflow use.

## The rule

- **Limit:** 300 lines per function. Override per run with `--threshold <n>` or
  globally with the `FUNCTION_MAX_LINES` environment variable.
- **Counted:** from the declaration line through the closing brace of the body.
- **Scanned:** tracked `*.rs`, `*.ts`, `*.tsx` files from `git ls-files`.
  Excluded: `*.test.*`, `*_tests.rs`, `tests.rs` cfg-test module files,
  files under a `tests/` subdirectory (#996: one shared `isTestCompanion`
  definition with [FILE-LENGTH.md](file-length.md)),
  `kervan-core/tests/`, `deploy/`, `ui/public/vendor/`, and functions
  inside a Rust `mod tests` block.
- **Extractor:** a lightweight brace counter that masks strings, comments,
  regex literals and Rust lifetimes before counting, so braces in
  `println!("{x}")` or `/[{}]/` do not corrupt the measurement. When locating a
  body it walks past parameter-list, type-literal and const-generic braces
  (`function f({ a }) {`, `: { a: number } {`); an expression-bodied arrow
  (`const f = a => b;`) counts to its terminating `;`. No parser dependency.
- **Identity:** `path::functionName`; same-named functions in one file get
  `#2`, `#3`, …; inline callbacks without a name get `<arrow>#N`.

Every function already over the cap is pinned in
`scripts/function-length-allowlist.json` with its measured length and a reason.

## What fails

1. A **new** function over the limit with no allowlist entry.
2. An allowlisted function that **grew** past its recorded count — the ratchet
   cannot regress.

Shrinking is always allowed. A stale entry (function removed or now under the
limit) is only a note; `--update` removes it.

## Commands

```bash
node scripts/check-function-length.mjs                 # check (what CI runs)
node scripts/check-function-length.mjs --list           # enumerate over-limit functions
node scripts/check-function-length.mjs --update         # lower/remove only
node scripts/check-function-length.mjs --override <key> --reason "<why> (#NNN)"
node scripts/check-function-length.mjs --threshold <n>  # one-off different limit
```

Exit codes: `0` ok, `1` policy violation or malformed baseline, `2` usage error.

## Allowlist format

One JSON object keyed by function identity. Each entry carries its cap **and**
its justification:

```json
{
  "kervan-core/src/main.rs::main": {
    "max": 789,
    "reason": "grandfathered at function-ratchet introduction; split tracked in #608"
  }
}
```

As in the file allowlist, a reason must name an issue (`#NNN`) **and** carry at
least 8 characters of explanation beyond it. The top level must be an object
and every cap a positive integer; a malformed baseline fails the check rather
than producing a green CI run.

### How to add an exception

1. **Prefer splitting.** That is the point of the ratchet.
2. If the split is genuinely blocked, find the exact key with `--list`, then
   record it:

   ```bash
   node scripts/check-function-length.mjs --override 'ts-ipc/cli.ts::main' \
     --reason "CLI dispatch table extraction tracked in #608"
   ```

3. `--update` banks reductions (lower or remove only) and will refuse to write
   if any over-limit function is unlisted or has grown. It never raises a cap.

## Scope limits

- Inline callbacks are keyed by occurrence index within a file. Inserting an
  earlier callback can renumber later ones; re-run `--list` and `--update` after
  such a change.
- The measurement is declaration-to-closing-brace. A rustfmt reflow can move a
  count by one line; `--update` can only lower the cap, so the next real change
  settles it.
- This is a **per-function** cap. God objects — one type exposing dozens of
  methods — are not covered; they remain a separate cleanup tracked in #608.

## Baseline: functions over 300 lines at introduction (2026-11-22)

These are the 17 grandfathered functions. `handle_mesh_cli` has since been
split into 13 per-subcommand handlers (largest: `cmd_pair`, 133 lines) and its
entry was removed.

### Rust

| Function                       | File                                          | Lines |
| ------------------------------ | --------------------------------------------- | ----: |
| `handle_shared_client`         | `kervan-core/src/shared_client/mod.rs`        |   909 |
| `run_query_loop`               | `kervan-core/src/engine/query_loop.rs`        |   843 |
| `main`                         | `kervan-core/src/main.rs`                     |   789 |
| `execute_dag`                  | `kervan-core/src/engine/team/executor.rs`     |   461 |
| `handle_client`                | `kervan-core/src/main.rs`                     |   374 |
| `execute_single_agent`         | `kervan-core/src/engine/team/executor.rs`     |   357 |
| `maybe_persist_agent_artifact` | `kervan-core/src/engine/team/deliverables.rs` |   306 |
| `scm_team_spawn_and_run`       | `kervan-core/src/shared_client/team.rs`       |   306 |

### TypeScript

| Function                           | File                                | Lines |
| ---------------------------------- | ----------------------------------- | ----: |
| `main`                             | `ts-ipc/cli.ts`                     |  1651 |
| `main`                             | `gateways/telegram/src/gateway.ts`  |  1092 |
| `createCommandHandlers`            | `gateways/telegram/src/handlers.ts` |   685 |
| `handleLine`                       | `ts-ipc/cli.ts`                     |   459 |
| `<arrow>#21` (inline callback)     | `ts-ipc/cli.ts`                     |   449 |
| `<arrow>#5` (inline callback)      | `gateways/telegram/src/gateway.ts`  |   381 |
| `execute` (command-table property) | `ts-ipc/cli/commands/project.ts`    |   303 |

## Remaining debt (follow-ups, not blockers)

- `run_query_loop` is being split under #600; do not split it twice.
- `handle_shared_client` and `ts-ipc/cli.ts::main` are the next largest
  candidates; both need route-table extraction.
- God objects from #608 remain: `CatalogStore` (60 public methods),
  `DagScheduler` (31), `PeerRegistry` (27), `SharedStateManager` (26),
  `MemoryStore` (25). Extract the option-setter / `with_*` cluster and the
  federation/projection facets into sub-structs.

Previous: [File-length policy (the ratchet)](file-length.md) | [Index](./README.md) | Next: [Wire-or-Remove Policy](wire-or-remove.md)
