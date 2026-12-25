# CodeQL Scanning & Dependency Advisories

[Home](../../README.md) > [operations](./README.md) > **CodeQL Scanning & Dependency Advisories**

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

**Accepted, no fix available - snow (HandshakeState error-rollback
advisory) and its transitive curve25519-dalek 4.1.3 (AVX-512 backend
advisory).** `snow` is the mesh Noise XX transport (`src/mesh/transport.rs`).
The 0.10.x line is the latest published one and carries no fix for the
advisory. curve25519-dalek 4.1.3 enters the tree only through snow
(`cargo tree -i curve25519-dalek@4.1.3` shows the sole path `snow →
kervan-core`; the direct dependency is already dalek 5.0). Both advisories
require the attacker to be on a link with the daemon's mesh transport; the
handshake rollback report is unauthenticated-DoS/possible-key-leak class, so
this stays on the watch list: bump snow as soon as upstream publishes a fix,
which also drops the dalek 4.x line from the tree.

**Not applicable - quinn-proto advisory cluster.** `cargo tree -i
quinn-proto -e normal` shows no normal-dependency edge; the packages are
lockfile residue of an optional feature and are not built into the Linux
runtime.

## See also

- `docs/INTERNALS.md` — deliverable pipeline and the rel-path boundary
- `docs/OPERATIONS_RUNBOOK.md` — daemon operation and recovery

Previous: [Security Findings Disposition](security-findings.md) | [Index](./README.md) | Next: [File-length policy (the ratchet)](../policies/file-length.md)
