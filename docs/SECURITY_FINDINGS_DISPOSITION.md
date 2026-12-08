# Security Findings Disposition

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
could escape `/tmp/kervan-images`. **Fixed** in `9ccb7a2`: `imageFileExt`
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

## CodeQL code scanning (2026-12-02 analysis of `361d047`)

37 open alerts. 35 are fixed in code; 2 are dismissed false positives. GitHub
closes the fixed ones on the first analysis of a commit that carries the fixes,
so the alert list lags this record by one run.

**Fixed - HTML sanitization and entity decoding (12):**
`js/incomplete-multi-character-sanitization` and `js/bad-tag-filter` at
`public/app.js:135-138`, `gateways/telegram/src/media.ts:80`,
`gateways/feishu/src/formatter.ts:208,244` and the DOM test helpers. Each site
carried its own tag-shaped regex, which cannot be a complete sanitizer:
`/<[^>]*>/g` leaves the tag prefix behind when the closing `>` is missing,
`/<script[^>]*>/g` misses `</script foo>`, and dropping one `on...=` attribute
can re-form another. Both gateways now import `stripHtmlTags` /
`decodeHtmlEntities` from `ts-ipc/gateway/formatters/htmlText.ts` - a character
scan for tags, one regex plus a lookup table for entities - and the diagram
sink is DOMPurify-only and fail-closed. Regression tests:
`ts-ipc/gateway/formatters.test.ts`, `gateways/web/src/diagramSanitizer.test.ts`,
the telegram media tests.

**Fixed - ReDoS (4):** `js/polynomial-redos` at
`ts-ipc/gateway/commands/team.ts:67,71` and `js/redos` at
`public/smartui.js:377,397`. `/\s+(.*)$/` gives the engine O(n) ways to split
one whitespace run; the mode/count prefixes are now anchored and sliced, and
the `{{ }}` / `{% %}` character classes no longer admit the `.` they also used
as a separator.

**Fixed - XSS sinks (4):** `js/xss` at `public/app.js:989,2370,2520,2606`:
purely numeric and stringified values (`fmtTok(...)`, counts, `data.count`) are
now routed through `esc()` before concatenation into `innerHTML`. The history
sink needed a second pass: its `Showing N of M` counters were still raw, so the
sink kept one unescaped path into `innerHTML` after the first edit.

**Fixed - cleartext logging in tests (4):** `rust/cleartext-logging` at
`src/config.rs:3070`, `src/engine/evolution.rs:2179`, `src/startup.rs:3149,3154`.
Each assertion interpolated the credential or credential-shaped hint it was
asserting about, so the failing run wrote the value to the test log. The
messages now name the position (`credential #{idx}`) or assert one clause per
call, which is the better diagnostic anyway.

**Fixed - test-helper sanitization (11):** `js/incomplete-sanitization`,
`js/bad-code-sanitization`, `js/shell-command-injection-from-environment`,
`js/incomplete-url-substring-sanitization` across `ts-ipc/installBinaryScript.test.ts`,
`ts-ipc/test-collection.test.ts`, `ts-ipc/tui/sanitize.test.ts`,
`gateways/web/src/{a11y,responsive,parkedTab,composerDraft}.test.ts`,
`rowPaint{Dom,Selectors}.test-helper.ts`, `bootPage.test-helper.ts` and
`public/smartui.js:93`. Regex metacharacters are escaped through a shared
helper, command arguments are quoted per-platform, and shell commands are
executed as argument arrays. The installer test also had its `bash -c`
removed for good: quoting a `-c` string is not a fix, so the `umask 002`
wrapper is now a script file (`bash <file> <args>`) with no command string at
all.

**Dismissed - false positive (2):** `rust/cleartext-logging` at
`src/trust_cli.rs:128,139` (`kervan trust list`). The sinks print the gate
flag, the entry count, a 12-character digest prefix and
`trust::sanitize_display`-ed paths; `TrustedWorkspaceEntry` has no credential
field, and no `Config` secret is reachable from the printed values. The taint
source is the whole loaded `Config` object, which the rule treats as sensitive
wholesale. Dismissal comments are on alerts 36 and 37.

## Dependency advisories (2026-12 review)

A `cargo audit` pass over `Cargo.lock` surfaced advisories in the mesh
Noise transport's dependency closure. Dispositions:

**Updated - serde_json 1.0.154 → 1.0.157, h2 0.4.13 → 0.4.21.**
serde_json had a stack-overflow report on `serde_json::Value` parsed from
deeply nested untrusted input — the IPC router and the mesh frame decoder
parse peer-controlled JSON, so the patched release is taken directly. h2
(the "unbounded empty DATA frames" report) arrives only via reqwest.

**Accepted, no fix available - snow 0.10.0 (HandshakeState error-rollback
advisory) and its transitive curve25519-dalek 4.1.3 (AVX-512 backend
advisory).** `snow` is the mesh Noise XX transport (`src/mesh/transport.rs`).
0.10.0 is already the highest published 0.10.x release; no patched version
exists upstream, and `cargo update -p snow` is a no-op. curve25519-dalek
4.1.3 enters the tree only through snow (`cargo tree -i
curve25519-dalek@4.1.3` shows the sole path `snow → kervan-core`; the
direct dependency is already dalek 5.0). Both advisories require the
attacker to be on a link with the daemon's mesh transport; the handshake
rollback report is unauthenticated-DoS/possible-key-leak class, so this
stays on the watch list: bump snow as soon as upstream publishes a fix,
which also drops the dalek 4.x line from the tree.

**Not applicable - quinn-proto advisory cluster.** `cargo tree -i
quinn-proto -e normal` shows no normal-dependency edge; the packages are
lockfile residue of an optional feature and are not built into the Linux
runtime.

## See also

- `docs/INTERNALS.md` — deliverable pipeline and the rel-path boundary
- `docs/OPERATIONS_RUNBOOK.md` — daemon operation and recovery
