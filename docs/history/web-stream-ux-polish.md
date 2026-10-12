# Stream-UX Polish — Implementation Notes (2026-10-12)

Shortlist items 1-3 from `web-ui-polish-shortlist-2026-10-12.md`, implemented as one cohesive PR.
Branch `fix/web-stream-ux-polish` · PR: https://github.com/ozgurulukir/BaoClaw-personal/pull/74 · Audit resolution: `web-stream-ux-polish-audit-2026-10-12.md`

## Item 1 — Stick-to-bottom scroll + jump-to-latest pill

- `STREAM_STICK_THRESHOLD_PX = 96`, `bottomGap`, `isNearBottom` — `stream-ux.js:22, 25, 29-32`
- `beginStick` / `endStick` (pre-mutation proximity, post-mutation scroll) — `app.js:89 / 92` (rationale comment :85-88)
- Jump pill: `positionJumpPill` :110, `showJumpPill` :119 (un-hide BEFORE positioning — audit P2-5), `hideJumpPill` :128, `updateJumpPill` :131, `jumpToLatest` :140, rAF-throttled `onMsgScroll` :149-157, click + scroll wiring :158-159
- CSS: `.jump-latest` `style.css:1930-1944` (`--shadow-lift` :1944, hover :1945-1949); `left:50%` first-paint default :1933
- `index.html`: `#jump-latest` button after `#messages`; `<script src="stream-ux.js">` before `app.js`
- Stick conversion at 8 sites: app.js:434, 521, 570, 614, 756, 794, 840, 1609

## Item 2 — rAF-coalesced tail-only streaming re-render

- `ensureTextSegment` app.js:386 · `renderAssistantText` :431 (full re-parse :436)
- `streamScheduler` :454 · `requestStreamRender` :458 · `flushStreamSegment` :473 (keyed on `s.currentText` :480 — audit P1-4) · `endStreamAffordance` :486
- `renderAssistantStreaming` :501 (gates ONLY on `isStreaming` + calls `ensureTextSegment()` — audit P0-1)
- Settle boundary + orphan-tail insert-then-remove :528-537 (audit P0-2)
- Wiring: `assistant_chunk` :1584 → `if (isActive()) requestStreamRender()` :1599; `thinking_chunk` beginStick :1609 + `is-thinking` :1618; flush sites: `tool_use` :1634, `result` :1683 (before addStatsBar — exactly-once final render), `error` :1705, history-load final render :1821-1822
- Incremental scheme: immutable `.stream-segment` divs parsed once + per-frame `.stream-tail` re-parse; mermaid/SmartUI stay out of the per-frame path

## Item 3 — Streaming caret + thinking pulse

- CSS `style.css:1951-1970`: `:has()` hybrid (audit P2-7) — inline caret on prose tails (:1965-1966 prose branch), container-level caret below a tail-ending `<pre>`; `streamCaretBlink` :1972-1975; `prefers-reduced-motion` static :1988-1989
- `endThinkingPulse` app.js:496; thinking pulse on `.thinking-block.is-thinking > summary`

## Edge cases

- Reference-link definitions / loose-list continuations / raw-HTML blocks spanning blank lines may render slightly differently mid-stream — the final `result` flush does a full re-parse, so the settled state is exactly correct
- Caret appears solid while chunks flow fast, blinks during pauses (spec-sanctioned ::after approach)
- Pill centers over the active message container (`#content-split` is position:relative); hidden automatically when the container is empty/collapsed

## Gates (verified in two independent sessions)

```
npx tsc --noEmit   → exit 0
npm test           → 78 pass / 0 fail (22 suites, duration_ms ≈1982)
npm run check:js   → 4/4 files passed
```

Pre-existing, out of scope: `marked` `highlight` option dead code (jsDelivr latest removed it); inactive-tab `result` skips flush (same on master); other hardcoded shadows style.css ~1063/1242/1347/1597/1661.
