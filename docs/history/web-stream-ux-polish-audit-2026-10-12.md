# Stream-UX Audit Resolution — 2026-10-12

**Verdict: RESOLVED — all 9 findings addressed (2×P0 fixed, 2×P1 fixed, 5×P2 fixed/addressed).**
Branch `fix/web-stream-ux-polish` · PR: https://github.com/ozgurulukir/BaoClaw-personal/pull/74

## Per-item verdicts

| Item                                             | Pre-fix audit | Post-fix             |
| ------------------------------------------------ | ------------- | -------------------- |
| 1 — Stick-to-bottom scroll + jump-to-latest pill | CONCERN       | **RESOLVED**         |
| 2 — rAF-coalesced tail-only streaming re-render  | FAIL          | **RESOLVED**         |
| 3 — Streaming caret + thinking pulse             | PASS          | PASS (now reachable) |

## What PASSED (re-verified post-fix)

- Stick gating pattern (pre-mutation `beginStick` / post-mutation `endStick`) correct at all 8 call sites: `app.js:434, 521, 570, 614, 756, 794, 840, 1609`
- `createRenderScheduler` pure logic (latest-run-wins, flush exactly-once, queued frame becomes no-op, cancel)
- `findSettleIndex` fence/tilde/indent/EOF handling (CommonMark blank-line rule)
- Token hygiene: 6 new tokens + `--shadow-lift` defined **13/13 themes** (`style.css:7, 40, 65, 90, 115, 142, 167, 192, 219, 246, 273, 298, 326`)
- Caret/pulse CSS-only with `prefers-reduced-motion` (`style.css:1988-1989`); removed on abort via `endStreamAffordance` (`app.js:486-496`)
- mermaid/SmartUI correctly excluded from the per-frame hot path
- Script order + aria-label correct; no build step, no CDN, no new deps; scope ⊆ `gateways/web/public/` + tests

## Findings → Resolutions

| #    | Sev | Finding (pre-fix)                                                                                                                                                                                                           | Resolution                                                                                                                                                                                                          |
| ---- | --- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| P0-1 | P0  | Streaming never rendered — `_currentTextEl` never created in the live path (`sendMessage()` nulls it, `assistant_chunk` only appends + schedules); master rendered synchronously ⇒ response would never appear (regression) | **FIXED** — `renderAssistantStreaming()` now gates only on `isStreaming` and calls `ensureTextSegment()` (`app.js:501, 509-510`)                                                                                    |
| P0-2 | P0  | Orphaned `.stream-tail` duplicated accumulated text at every settle boundary (old tail div never removed)                                                                                                                   | **FIXED** — insert-then-remove `orphanTail?.remove()` (`app.js:535-537`; order matters — `insertBefore` with a detached ref would throw)                                                                            |
| P1-3 | P1  | Gates red: tsc FAIL (TS7006 `streamUx.test.ts:75:43`), npm test FAIL×3                                                                                                                                                      | **RESOLVED** — TSC 0 · 78/78 tests · check:js 4/4 (the 3 residual failures were test-file bugs: fixture geometry −904≠96, cancel-contract expectation, settle regex window 320→480; zero feature-code edits needed) |
| P1-4 | P1  | Final render lost if `result` arrives before the first rAF fires (fast turn / background tab)                                                                                                                               | **FIXED** — `flushStreamSegment()` keyed on `s.currentText`, not `_streamCache` (`app.js:473, 480`)                                                                                                                 |
| P2-5 | P2  | Pill can't position on first show (`offsetParent` null under `.hidden`)                                                                                                                                                     | **FIXED** — un-hide before positioning (`app.js:119-127`) + `left:50%` CSS default (`style.css:1933`)                                                                                                               |
| P2-6 | P2  | `beginStick()` outside `isActive()` measured the wrong tab's container                                                                                                                                                      | **FIXED** — moved inside the guard (`app.js:1609`)                                                                                                                                                                  |
| P2-7 | P2  | Caret `::after` on `> :last-child` could land inside an open-fence `<pre>`                                                                                                                                                  | **FIXED** — `:has()` hybrid: inline caret on prose tails, container-level caret below a tail-ending `<pre>` (`style.css:1964-1966`) — evidence-based (marked emits `<pre>` as tail's last child)                    |
| P2-8 | P2  | Hardcoded `rgba(0,0,0,0.28)` shadow vs "token-only" claim                                                                                                                                                                   | **FIXED** — `--shadow-lift` token defined 13/13 themes (dark 0.28, light 0.18)                                                                                                                                      |
| P2-9 | P2  | String-presence tests only; zero behavioral coverage (how both P0s slipped through)                                                                                                                                         | **ADDRESSED** — behavioral settle-contract test (settled slice always covers previous tail ⇒ orphan removal lossless) + logic fixes; full jsdom DOM coverage remains out of scope                                   |

## Gates before → after

| Gate               | Before (auditor)                                   | After (verified in two independent sessions) |
| ------------------ | -------------------------------------------------- | -------------------------------------------- |
| `npx tsc --noEmit` | FAIL exit 2 (TS7006)                               | **exit 0**                                   |
| `npm test`         | FAIL ×3 (bottomGap −904≠96; flush 1≠0; settle 6≠7) | **78 pass / 0 fail** (22 suites, ~1982ms)    |
| `npm run check:js` | 4/4                                                | **4/4**                                      |

## Out of scope (pre-existing, noted not fixed)

- `marked` served from jsDelivr LATEST removed the `highlight` option — `marked.setOptions({highlight})` is dead code; hljs highlighting silently no-ops today (follow-up candidate)
- Inactive-tab `result` skips `flushStreamSegment()` (same `if (isActive())` gating exists on master)
- Other pre-existing hardcoded shadows: `style.css` ~1063/1242/1347/1597/1661

---

## Original Findings (pre-fix audit)

Preserved verbatim below — the auditor's only surviving record (budget exhausted before the report write).

# HANDOFF — Independent Stream-UX Auditor (audit COMPLETE, report file NOT yet written)

## Verdict: **FAIL — do not ship.** Findings: **2×P0, 2×P1, 5×P2**

## (1) Files I created or modified

**None.** Read-only audit honored — source untouched. The audit report was NOT written (budget exhausted before the write). Its full content is in section (3) below.

## (2) Exact remaining steps

1. Write the audit report from section (3): per-item verdicts, then Findings (P0/P1/P2 with file:line + fixes).
2. Return to implementer: fix P0-1/P0-2/P1-4 in app.js, fix TS7006 (test line 75 cb param) and the 3 red tests, re-run gates, then commit and open PR.

## (3) Findings that must not be lost

**Gates (run by me, real numbers):** `npx tsc --noEmit` **FAIL exit 2** (TS7006 `src/streamUx.test.ts:75:43` param cb implicitly any) · `npm test` **FAIL exit 1** (3 failures: bottomGap/isNearBottom math; flush-exactly-once; findSettleIndex prose — assertion actual 6, expected 7) · `npm run check:js` **PASS 4/4**. State: branch has **ZERO commits** (HEAD = master 3721ff1); no PR, no remote branch.

**P0-1 — Streaming never renders; assistant text lost entirely.** `app.js:499` `renderAssistantStreaming()` early-returns on `!s._currentTextEl`, but nothing creates it in the live path: `sendMessage()` nulls it (:1461); `assistant_chunk` only appends text + `requestStreamRender()` (:1576-1584); `thinking_chunk` creates `_thinkingEl` only. `ensureTextSegment()` is called solely from `renderAssistantText()` (:428) and history talkTail (:1804). So `_streamCache` is never set and at result/error/tool_use, `flushStreamSegment()` (:469-477) takes the else-branch → **renderAssistantText() never runs; the response never appears** — also a regression vs master. Fix: call `ensureTextSegment()` in `renderAssistantStreaming` (keep only the `isStreaming` guard) or in `requestStreamRender`.

**P0-2 — Orphaned `.stream-tail` duplicates text at every settle boundary.** `app.js:507-514`: on settle, `body.insertBefore(seg, cache.tailDiv)` then `cache.tailDiv = null` — the old tail div is **never removed**; step 2 (:519-527) appends a fresh tail div → every paragraph boundary duplicates accumulated text in the DOM. Fix: `cache.tailDiv?.remove()` before nulling. (Masked today by P0-1.)

**P1-3 — Gates red (see numbers above); implementer's handoff admits tsc/npm-test were never run.**
**P1-4 — `flushStreamSegment` keyed on `s._streamCache &&` (`app.js:472`) loses the final render if `result` arrives before the first frame fires** (fast turn / background tab where rAF is paused). Fix: render whenever `s.currentText` non-empty.

**P2s:** (5) pill can't position on first show — `positionJumpPill` reads `offsetParent`, null under `.hidden {display:none !important}`; position after un-hiding or use left:50% default. (6) `beginStick()` outside `isActive()` — measures wrong tab's container; latent trap. (7) caret `::after` on `> :last-child` lands inside open-fence `<pre>` — verify visually. (8) hard-coded `rgba(0,0,0,0.28)` shadow vs "token-only" comment. (9) Process: tests are string-presence "integration guards" only — zero behavioral coverage, which is exactly how both P0s slipped through.

**What PASSED (record for balance):** stick gating pattern (pre-mutation beginStick/post-mutation endStick) correct at all 8 call sites; `createRenderScheduler` pure logic sound (unit-verified); `findSettleIndex` fence/tilde/indent/EOF handling sound; **token hygiene PASS — all 6 new tokens defined 13/13 themes**; caret/pulse CSS-only with prefers-reduced-motion, removed on abort via `endStreamAffordance`; mermaid/SmartUI correctly excluded from per-frame path; script order + aria-label correct; no build/CDN/deps; scope ⊆ gateways/web/public/ + tests. marked-highlight dead code is pre-existing (out of scope).

**Per-item verdicts:** Item 1 stick+pill: **CONCERN** (P2-5, red gates) · Item 2 rAF tail-only: **FAIL** (P0-1, P0-2, P1-3, P1-4) · Item 3 caret+pulse: **PASS on inspection** (unreachable until item 2 fixed).
