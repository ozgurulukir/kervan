# CI: TypeScript Pipeline + Green Baseline

## Goal

Extend `.github/workflows/ci.yml` to cover the TypeScript side (typecheck,
lint, tests) and fix the pre-existing failing test so the pipeline can go
green.

## Research Findings

- Current CI only runs Rust jobs (`check`, `test`); zero TS verification.
- `package.json` has a `verify-all` script but CI does not use it.
- Gateway tsconfigs now all typecheck clean after the IPC consolidation
  (commit `09133de`); nothing runs them automatically.
- `ts-ipc/esm-import-extension.test.ts` fails on committed baseline:
  actual builtin list includes `crypto`, expected does not. Failure is
  pre-existing (verified via `git stash`).
- Node version used locally: 24. ESLint config ignores some paths
  ("File ignored because no matching configuration") — lint step must
  tolerate that or the config must be fixed first.

## Changes

### 1. Fix or skip `esm-import-extension.test.ts`

- Inspect why `crypto` import exists in baseline (likely `cli.ts`);
  either add it to the expected list (if intentional) or remove the
  import if unused.
- Do NOT commit a skip without an issue reference.

### 2. New CI job

```yaml
ts-check:
  name: "TS Typecheck + Lint + Test"
  runs-on: ubuntu-latest
  steps:
    - uses: actions/checkout@v4
    - uses: actions/setup-node@v4
      with: { node-version: 24 }
    - run: npm ci
    - run: npx tsc --noEmit -p ts-ipc/tsconfig.json
    - run: npx tsc --noEmit -p baoclaw-feishu/tsconfig.json
    - run: npx tsc --noEmit -p baoclaw-whatsapp/tsconfig.json
    - run: npx tsc --noEmit -p baoclaw-telegram/tsconfig.json
    - run: npx eslint . --ext .ts,.tsx
    - run: npx tsx --test baoclaw-whatsapp/src/**/*.test.ts
```

- Decide whether `ts-check` should be a dependency of the Rust `test`
  job (parallel is fine; independent).

## Verification

1. Push branch → CI green on all jobs.
2. Intentionally break a type in a scratch commit → CI red (then revert).

## Consequences

- Every PR gets automatic TS typecheck + test coverage for the first time.
- The failing-baseline problem must be resolved before this lands, or CI
  will be permanently red.
