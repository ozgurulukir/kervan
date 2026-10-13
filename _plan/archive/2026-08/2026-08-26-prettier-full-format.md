# Prettier: Full-Codebase Format Commit

## Goal

Bring the committed codebase to a prettier-clean baseline in one dedicated
commit, ending per-PR formatting noise.

## Research Findings

- Committed code already fails `prettier --check` (verified on clean
  baseline via `git stash`).
- `lint-staged` only formats touched files, so every PR that touches an
  old file drags whole-file reformatting into its diff (observed: the
  IPC consolidation commit showed +1643/−1326 where most of it was
  prettier reformatting telegram's gateway).
- `npm run format` exists: `prettier --write . && cargo fmt --all`.

## Changes

1. Run `npx prettier --write .` alone (NOT `cargo fmt` — Rust is already
   fmt-clean and should stay out of this commit).
2. Review the diff for anything suspicious (prettier does not change
   logic, but confirm no generated/vendored files got touched — check
   `.prettierignore` covers `node_modules`, `baoclaw-core/target`,
   `_plan/` if desired).
3. Single commit: `style: apply prettier to full codebase`.
4. Optionally add a CI step `npx prettier --check .` after this lands
   (see ci-typescript-and-green-baseline plan).

## Verification

1. `npx prettier --check .` → clean.
2. `npm run typecheck` ×4 packages → pass.
3. `npx tsx --test baoclaw-whatsapp/src/**/*.test.ts` → 39/39.

## Consequences

- Future PR diffs contain only real changes.
- One noisy commit in history; best merged right before a release or
  during quiet period to ease blame hunting (`git log --follow` handles
  it, but annotating the commit message helps).
