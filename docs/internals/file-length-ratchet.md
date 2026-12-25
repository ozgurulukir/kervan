# File-Length Ratchet

[Home](../../README.md) > [internals](./README.md) > **File-Length Ratchet**

## 📏 File-Length Ratchet (`scripts/check-file-length.mjs`)

Production source files (`*.rs`, `*.ts`, `*.tsx`, minus `*.test.ts(x)` and
`kervan-core/tests/`) are capped at 300 lines. Files already over the cap are
pinned in `scripts/file-length-allowlist.json` and may only shrink from there:
`--update` lowers or removes entries but refuses to raise one or add a new one,
so growth needs an explicit `--override <path> --reason "<why> (#NNN)"` recorded
next to the number. The sum of every entry is capped by
`scripts/file-length-budget.json` (`max_total_lines`), raisable only through the
separate `--raise-budget <n> --reason "<why> (#NNN)"` flag, so accepting growth
in one file means giving up room elsewhere. Rules, commands and the
what-to-do-when-you-need-a-bigger-file path: [`docs/FILE-LENGTH.md`](../policies/file-length.md).

`scripts/check-function-length.mjs` applies the same one-way ratchet to
**functions**: a brace-counting extractor measures Rust and TypeScript function
bodies, `scripts/function-length-allowlist.json` pins every grandfathered
function, and CI fails on a new over-limit function or growth past a recorded
count. `node scripts/check-file-length.mjs` runs both checks. Rules and the
remaining debt: [`docs/FUNCTION-LENGTH.md`](../policies/function-length.md).

Previous: [Session-Registry Retention](session-registry-retention.md) | [Index](./README.md) | Next: [Fixture Schedule & Template Confinement](fixture-schedule.md)
