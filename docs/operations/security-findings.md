# Security Findings Disposition

[Home](../../README.md) > [operations](./README.md) > **Security Findings Disposition**

## Contents

- [Bookkeeping](#bookkeeping)

Record of the triage and disposition of the Mimosa deep security scan of
2026-10-10 (`scan-2026-10-10T17-18-07.400Z-9a9dc4dd4509`, 53 findings: 44
high / 9 medium; the commit-gate's "24" was its changed-files subset). Every
finding was manually verified in code; this document is the durable record of
what was fixed, what is a false positive, and what is accepted risk. The
post-fix scan is `scan-2026-10-10T19-48-19.135Z-da9c86501265` (52 findings).

## Group A — False positives (17 findings)

**12 × hardcoded-credential** (`api/client.rs:759,771`, `openai_client.rs:787`,
`query_engine.rs:1480,2581`, `shared_session.rs:707`, `task_manager.rs:389`,
`team/executor.rs:3007`, `shared_client/system.rs:255,257`,
`task_tool_tests.rs:22`, `team_tool.rs:1332`): every site is inside a
`#[cfg(test)]` module or a whole test file and uses an obviously fake literal
(`"test-key"`, `"sk-ant-test"`, masking-test values). Real credentials are read
from `~/.kervan/config.json` and never appear in source. The scanner defines a
`shadow` state for test/non-effective paths but did not apply it.

**4 × sql-injection** (`ts-ipc/cli.ts:2240,2278,2396,2399`): the TypeScript
surfaces contain no SQL driver, no SQL strings, and no query-style sinks; the
only SQL is Rust-side rusqlite, fully parameterized (`prepare_cached` +
`params![]`). The labeled sink does not exist.

**1 × path chain** (`kervan-core/src/config.rs:964`): the reported taint chain
terminates inside a test body.

Disposition: **false positive**. Evidence: file/line inspection as listed;
declaratively reflected in `.mimosa/security-policy.json` (test-path
exclusions, `kervan-core/target/**` scope exclusion).

## Group B — Real findings, fixed (13 findings)

**images.ts mediaType traversal** (`ts-ipc/images.ts:20` HIGH): the saved-image
extension was derived from model/API-supplied `mediaType`, so a crafted value
could escape the image directory (then the hardcoded `/tmp/kervan-images`,
now derived from `os.tmpdir()` — #1497). **Fixed** in `9ccb7a2`: `imageFileExt`
whitelist + fail-closed `resolve(root, name)` / `startsWith(root + path.sep)`
gate; `displayIterm2Image` now requires an image extension. Regression tests in
`ts-ipc/images.test.ts`. The scanner dropped this finding entirely after the
fix.

**catalog deliverable rel-path traversal** (`engine/catalog/deliverable.rs:128,
165,188,303` — 3 HIGH + 4 MEDIUM): `record_deliverable` joined agent-declared
fragments under the project cwd without containment; an absolute fragment
replaces the join base and `deliverable_stream_id` masked its leading slash
from `validate_stream_id`. **Fixed** in `c44cdc1`: `fs_atomic::validate_in_tree_rel`
enforced at the sink boundary before any IO; regression tests in
`deliverable.rs` (traversal, absolute-join, in-tree paths) and `fs_atomic.rs`.
INTERNALS.md documents the boundary ("Rel-Path Boundary").

**9 × cli.ts image chain entries** (`cli.ts:81,90,102,107,128,133,145,150,
1836` HIGH): entry-point records of the images.ts chain. The sink is fixed
(above), but the taint engine does not model the TypeScript guards as
sanitizers, so these entry records persist as `advisory: true` — as do the four
relocated deliverable records. Both underlying vulnerabilities are closed at
the sink with regression tests; the persistent records are an analyzer
limitation, not open risk.

Disposition: **fixed** — `c44cdc1`, `9ccb7a2`; evidence: regression tests named
above, post-fix scan dropping the images.ts sink finding.

## Group C — Accepted risk, single-operator threat model (22 findings)

These are technically correct detections under a hostile-input threat model,
accepted for this single-operator desktop deployment:

- **Spawn/program selection** (`cli.ts:4363,4470×2,4636`): `execFileSync`/
  `spawn` with argument arrays (no shell); the executable and model paths come
  from operator environment variables (`KERVAN_WHISPER_BIN`, whisper model,
  tsx/gateway candidates) — configuration, not attack surface.
- **Connect/SSRF labels** (`cli.ts:1073,1494,1506,1514,1522`): the daemon
  Unix-socket IPC client and operator-configured MCP stdio servers; there is no
  remote URL surface.
- **Operator-own-path reads** (`cli.ts:959,964` completions, `cli.ts:6695`
  `@file` attachments with extension filter): the operator reading their own
  files is the feature.
- **feishu** (`gateway.ts:761`): `spawn("lark-cli", args)` argument-array
  pattern; card actions pass a chat allowlist.
- **telegram** (`handlers.ts:453`): `/export` writes an internally generated
  filename into `os.tmpdir()`.
- **startup env→path** (`startup.rs:694,969,1474,1489` MEDIUM): environment
  variables resolving XDG/state directories is the deployment model.

Disposition: **accepted risk** — declaratively recorded in
`.mimosa/security-policy.json` (trust boundaries, command binary allowlist,
path write roots).

## Group D — Scan-scope leak (1 finding)

`kervan-core/target/doc/static.files/*.js` MEDIUM: rustdoc build output inside
the gitignored `target/` tree. Excluded via the policy file; the analyzer
should skip `target/` wholesale.

## Bookkeeping

- `.mimosa/security-policy.json` (validated via `mimosa policy check`)
  declares the trust boundaries, binary allowlist, write roots, and exclusions
  summarized above.
- The Mimosa finding ledger (`.mimosa/finding-ledger/v1/`, checkpoint
  `cp-a791d04f0ef9ebad763b5982`) records hook events automatically; manual
  disposition events use a sealed event-type vocabulary that this CLI build
  does not expose, so this document is the human-readable disposition record.

Previous: [Event Surfaces & Configuration](event-surfaces.md) | [Index](./README.md) | Next: [CodeQL Scanning & Dependency Advisories](codeql-and-advisories.md)
