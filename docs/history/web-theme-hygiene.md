# Theme Hygiene — Implementation Notes (2026-10-12)

Shortlist items 4-5 from `web-ui-polish-shortlist-2026-10-12.md` (theme-token hygiene + comprehensive prefers-reduced-motion).
Branch `fix/web-theme-hygiene` · PR: https://github.com/ozgurulukir/BaoClaw-personal/pull/75 · Audit: `web-theme-hygiene-audit-2026-10-12.md`

## Motivation (audit weak point #5)

12/13 themes rendered wrong orange `.tab.active`/`.project-item.active` accents; `rgba(255,255,255,…)` hovers were invisible on the 4 light themes; dark mermaid cards rendered on jarring white; `--warning` was referenced but never defined. The systematic matrix ALSO caught a token the audit missed: `--fg` (referenced in a SmartUI heading, undefined in 13/13).

## Coverage matrix

|                            | Before                                                                   | After |
| -------------------------- | ------------------------------------------------------------------------ | ----- |
| Theme blocks parsed        | 13 (`:root` + 11 `[data-theme]` + light-auto)                            | 13    |
| Distinct referenced tokens | 24→26 counted                                                            | 26    |
| Undefined-token gaps       | **5** (--warning ×13, --fg ×13, light-auto --hover-overlay/--mermaid-bg) | **0** |

## Changes

- New tokens defined **13/13** (values derived per-theme from `--yellow`/`--accent`; light detection via `color-scheme: light`): `--warning`, `--accent-overlay` (accent @0.08), `--overlay-strong` (white .1 / black .08), `--overlay-stronger` (white .2 / black .16)
- light-auto completed: `--hover-overlay` + `--mermaid-bg` + the 4 new tokens
- `--mermaid-bg: #ffffff` → `var(--bg-secondary)` everywhere (mermaid cards now sit on the theme surface, 13/13)
- Hardcoded whites routed: hover overlays → `var(--hover-overlay)`, copy-btn → `var(--overlay-strong)`/`var(--overlay-stronger)`
- Hardcoded orange actives (`.tab.active`, `.project-item.active`) → `var(--accent-overlay)` — every theme now accents with its OWN accent
- `var(--fg, inherit)` → `var(--text, inherit)` (SmartUI heading)

## Comprehensive prefers-reduced-motion

ONE unified `@media (prefers-reduced-motion: reduce)` block (style.css ~2040-2053, supersedes PR #74's partial caret/pulse/pill block with an explanatory comment): universal `transition: none / animation: none` (20 transition sites, 5 keyframes: fadeIn, slideInRight ×3, sui-shimmer, streamCaretBlink, thinkingPulse), `scroll-behavior: auto` (style.css ~1050), plus JS parity via `prefersReducedMotion()` helper ��� `jumpToLatest` scrollTo (app.js ~183) and search-hit `scrollIntoView` (~1205) now choose `behavior: auto` under reduced motion. WCAG 2.3.3 closed.

## Judged, kept deliberately (documented per task instruction)

- 5 pre-existing black shadows (style.css ~1089/1268/1373/1623/1687): black renders correctly on light themes too (unlike white hovers), each has distinct geometry/weight vs `--shadow-lift` — routing would change overlay visual weight for no defect
- PDF export fixed print palette (app.js ~1593-1600): guarantees legibility on white paper regardless of active dark theme; per-theme PDF colors need computed-style extraction (out of S-scope)

## Auditor follow-ups (future PRs)

- F4: `--overlay-strong` uses white on dark themes but legacy `--hover-overlay` is black on tokyo-night-storm/gruvbox-dark — parity pass to white 0.04
- F6: white text on `var(--accent)` buttons (style.css:938/1184/1361/1591/1684) ~2.5:1 on classic orange — future `--accent-contrast` token
- F5: routing deltas 0.03/0.02→0.04, tab 0.06→0.08 imperceptible — documented, no action

## Regression guard (the audit's P0)

`src/themeTokens.test.ts` (5 tests): parses style.css into 13 theme blocks (indent-tolerant + brace-depth, handles light-auto inside the media query), collects `var(--)` refs from style.css AND app.js, asserts 0 gaps in every block; guards `--shadow-lift` 13/13; asserts exactly ONE unified reduced-motion block; asserts JS `prefersReducedMotion()` parity. Mutation-validated: removing `--warning` from `:root` → test FAILS.

## Gates (verified post-fix)

```
npx tsc --noEmit   → exit 0
npm test           → 83 pass / 0 fail (22 suites, duration_ms ≈2061)
npm run check:js   → 4/4 files passed
```
