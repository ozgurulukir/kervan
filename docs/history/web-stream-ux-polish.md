# Stream-UX Polish — Implementation Notes (2026-10-12, review round 2026-10-13)

Shortlist items 1-3 from `web-ui-polish-shortlist-2026-10-12.md`, implemented as one cohesive PR.
Branch `fix/web-stream-ux-polish` · PR: https://github.com/ozgurulukir/BaoClaw-personal/pull/74 · Audit resolution: `web-stream-ux-polish-audit-2026-10-12.md`

## Item 1 — Stick-to-bottom scroll + jump-to-latest pill

- `STREAM_STICK_THRESHOLD_PX = 96`, `bottomGap`, `isNearBottom` — `stream-ux.js:22, 25, 29-32`
- `beginStick` / `endStick` (pre-mutation proximity, post-mutation scroll) — `app.js:113 / 125` (rationale comment :106-112)
- `stickScroll` :121 — instant programmatic scroll (review I2; `.tab-messages` has `scroll-behavior:smooth`, so a bare `scrollTop` assignment animates, the next frame's proximity check measures mid-animation and auto-follow disengages)
- Jump pill: `positionJumpPill` :144, `showJumpPill` :153 (un-hide BEFORE positioning — audit P2-5), `hideJumpPill` :162, `updateJumpPill` :165, `jumpToLatest` :174 (smooth, user-initiated), settle-suppression `suppressPillUntilScrollSettles` :188-196 (review I2 — gates pill updates while a programmatic smooth scroll is in flight, so the just-clicked pill cannot flicker back mid-animation), rAF-throttled `onMsgScroll` :198-207, click + scroll + resize wiring :208-213
- CSS: `.jump-latest` `style.css:1930-1946` (`--shadow-lift`, hover :1947-1952); `left:50%` first-paint default :1933
- `index.html`: `#jump-latest` button after `#messages`; `<script src="stream-ux.js">` before `app.js`
- Stick conversion at 8 sites: app.js:489, 579, 633, 677, 819, 857, 903, 1672

## Item 2 — rAF-coalesced tail-only streaming re-render

- `ensureTextSegment` app.js:441 · `renderAssistantText` :486 (full re-parse :495)
- `streamScheduler` :509 · `requestStreamRender` :513 · `flushStreamSegment` :528 (keyed on `s.currentText` :535 — audit P1-4) · `endStreamAffordance` :541
- `renderAssistantStreaming` :556 (gates ONLY on `isStreaming` + calls `ensureTextSegment()` — audit P0-1)
- Settle boundary + orphan-tail insert-then-remove :585-600 (audit P0-2); plain-tail parse :610-616 (review S1)
- Cache reuse guards :566-570 + `tool_use` reset :1700-1705 (review I1 — a background tab skips `flushStreamSegment()`, so the text reset must null `_streamCache` or the post-switch catch-up render keeps a `settledIdx` from the pre-tool turn and drops the new turn's head; the defensive in-render rebuild covers any other reset path)
- Wiring: `assistant_chunk` :1647 → `if (isActive()) requestStreamRender()` :1662; `thinking_chunk` beginStick :1672 + `is-thinking` :1681; flush sites: `tool_use` :1697, `result` :1752 (before addStatsBar — exactly-once final render), `error` :1774, history-load final render :1890-1892
- Incremental scheme: immutable `.stream-segment` divs parsed once + per-frame `.stream-tail` re-parse; mermaid/SmartUI stay out of the per-frame path

## Item 3 — Streaming caret + thinking pulse

- CSS `style.css:1965-1974`: `:has()` hybrid (audit P2-7) — inline caret on prose tails (:1965 prose branch), container-level caret below a tail-ending `<pre>` (:1966); `streamCaretBlink` :1972-1974; thinking pulse :1977-1984; `prefers-reduced-motion` static :1987-1992
- `endThinkingPulse` app.js:551; thinking pulse on `.thinking-block.is-thinking > summary`

## Code highlighting (marked v15 renderer — review S1)

- jsDelivr `npm/marked` is unpinned → serves marked ≥ v5, which REMOVED the `highlight` option: the old `setOptions({ highlight })` callback was dead code and nothing on the page was ever highlighted (previously deferred as "document, don't fix"; wired in the review round instead — the hljs script + theme stylesheets were already shipped in `index.html`)
- `highlightCode` app.js:38 (plain-escape path while `streamTailPlainRender` is set and when the CDN is unavailable), `renderCodeBlock` :45 (preserves the `language-<lang>` class that `renderMermaidBlocks` / SmartUI key on; fence info string is model-controlled → class chars sanitized), renderer registration :58
- Live tail renders escaped-plain :610-616; highlighting runs at settle/turn-boundary full renders

## Review round (2026-10-13, five-axis PR review)

| Finding                                                                                               | Fix                                                                                                                                                                              |
| ----------------------------------------------------------------------------------------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| I1 stale `_streamCache.settledIdx` after a background-tab `tool_use` reset                            | `s._streamCache = null` next to the `s.currentText = ""` reset (app.js:1705) + defensive rebuild when `text.length < cache.settledIdx` (:567-569); integration-guard test added  |
| I2 `scroll-behavior:smooth` vs proximity-gated stick; pill flicker during programmatic smooth scrolls | `stickScroll` = `behavior:"instant"` at both stick paths (:121, :625); `suppressPillUntilScrollSettles` gates `updateJumpPill` for ~150 ms after `jumpToLatest`/`scrollToBottom` |
| S1 per-frame hljs on the open tail                                                                    | Root cause was deeper: highlighting never worked (marked ≥ v5 dropped the option). Wired via the v15 renderer API; live tail renders plain, highlight at settle/turn boundaries  |
| S2 untested closing-fence strictness                                                                  | Fence test case added: `"```js\nx\n``` trailing\n\nafter"` → 0 (mutation-verified: a lax `rest.trim()` check survives the old suite)                                             |
| Nit: system-light `--shadow-lift` 0.28 alpha + indent                                                 | 0.18 like the other light themes, indentation aligned (`style.css:326`)                                                                                                          |
| Nit: pill position stale after window resize                                                          | `resize` listener repositions a visible pill (app.js:210-212)                                                                                                                    |

## Edge cases

- Reference-link definitions / loose-list continuations / raw-HTML blocks spanning blank lines may render slightly differently mid-stream — the final `result` flush does a full re-parse, so the settled state is exactly correct
- 4+ backtick fences (used for nesting): `findSettleIndex` tracks only 3-char markers, so a blank line inside one may settle mid-block — transient; the final full render re-parses correctly
- Caret appears solid while chunks flow fast, blinks during pauses (spec-sanctioned ::after approach)
- Pill centers over the active message container (`#content-split` is position:relative); hidden automatically when the container is empty/collapsed

## Gates (verified in two independent sessions + review round)

```
npx tsc --noEmit   → exit 0
npm test           → 78 pass / 0 fail (web suite); repo-wide 375 pass / 0 fail
npm run check:js   → 4/4 files passed
```

Pre-existing, out of scope: inactive-tab `result` skips flush (same on master); other hardcoded shadows style.css ~1063/1242/1347/1597/1661. (marked `highlight` dead code — resolved by the S1 wiring above.)
