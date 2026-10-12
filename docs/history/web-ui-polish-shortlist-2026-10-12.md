Deliverable written to `docs/history/web-ui-polish-shortlist-2026-10-12.md` — 12 ranked items, top-5 implementation sketches with re-verified file:line anchors (all audit anchors checked against `gateways/web/public/`; a few had drifted and were corrected), 9 rejected/out-of-scope ideas, 33 sources. Research only — no UI code touched.

**Top-5 shortlist (ranked by impact/effort, all vanilla-feasible):**

1. **Stick-to-bottom scroll + "jump to latest" pill** (S, impact 5) — gate `scrollToBottom()` (app.js:72-75) on reader proximity + add a floating "↓ Latest" pill; fixes the #1 evidenced pain, the exact anti-pattern mieweb/ui#499 documented.
2. **rAF-coalesced stream re-render** (S-M, impact 5) — coalesce `assistant_chunk` → `renderAssistantText()` (app.js:1367-1369, 312-346) to one parse per frame and re-render only the tail block; kills the O(n²) re-parse/flicker, the canonical LangChain-documented fix.
3. **Streaming caret + thinking affordance** (S, impact 4) — CSS-only blinking "▍" cursor while `isStreaming` + pulse on the 💭 Thought row; zero streaming affordance exists today (0 grep hits), and the caret is "the cheapest possible alive signal" (Setproduct chat anatomy).
4. **Theme-token hygiene** (S, impact 4) — define missing `--warning` (app.js:584), route the hard-coded whites (style.css:620/732/741/960/1011) and orange actives (style.css:439/965) through tokens, complete light-auto's missing `--hover-overlay`/`--mermaid-bg`; makes all 13 themes render correctly.
5. **`prefers-reduced-motion` block** (S, impact 3) — one `@media` block collapsing the 18 transitions + smooth scroll to instant; currently 0 hits, a WCAG 2.3.3 gap (W3C technique C39).

Honorable mentions for later PRs: code-block header bar, composer stays enabled during turns, vendoring CDN deps for offline safety. Items 1-2 target the auditor's two weakest surfaces with S-sized diffs — that's the defensible core of the ranking.
