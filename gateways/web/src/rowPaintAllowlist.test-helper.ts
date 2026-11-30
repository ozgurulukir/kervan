/**
 * The tables (#788): what each node that carries the label may declare at all.
 *
 * Rounds 11–13 refused ink by *name* — `opacity`, `filter`, `mask` — and each round the
 * next name was found: `scale`, `translate`, `-webkit-mask`, `backdrop-filter`,
 * `text-indent`, `letter-spacing`, `font-family`, `position: absolute; left: -9999px`,
 * and `max-height: 0; overflow: hidden` one element up. A denylist is a list of every
 * idea someone has had so far, so it cannot be finished. This is the other direction:
 * the four nodes that carry the label may declare only these, and each is *measured* on
 * the rendered node, *bounded* (`margin`, `padding` and the border widths, against
 * `DISPLACEMENT` in `rowPaint.test.ts`), or *inert*.
 *
 * `font-weight` is accepted rather than settled: it is a legibility knob the sheet
 * itself turns (the name is 500, the badge 600) and any numeric bound would be invented
 * here.
 *
 * The page frame — `html`, `body` — is judged on its declared text instead of measured:
 * jsdom resolves no layout for it, and the shell itself declares `height: 100vh;
 * overflow: hidden` there, so neither can be refused by name. Two things on the frame are
 * refused by value — one too short to hold a panel, and one shifted off the page —
 * because either clips every panel, this row included.
 *
 */

/**
 * Present on every node: the sheet's universal reset, and the global `:focus-visible`
 * ring. A focus ring is drawn outside the border box and never reduces the contrast of
 * the text it marks, which is all this audit is about.
 */
const RESET = [
  "margin",
  "padding",
  "box-sizing",
  "outline",
  "outline-color",
  "outline-offset",
  "outline-style",
  "outline-width",
];

/** Animated, never painted: the row's `transition`, the reduced-motion reset. */
export const MOTION = new Set(["transition", "animation", "scroll-behavior"]);

/**
 * A container *inside* the sidebar — `#project-list`, `.sidebar-section` — has no
 * business being restyled by an at-rule at all: the drawer is `#sidebar` leaving the
 * flow, and everything inside it travels with it. Spacing is the one thing worth
 * allowing, because a narrower drawer tightens its padding.
 */
export const CONTAINER_IN_AT_RULE = new Set(RESET);

/**
 * A container inside the sidebar — `#project-list`, `.sidebar-section` — lays rows out
 * and nothing else. It may not clip, scroll, position or resize itself. At rest it may
 * declare any of these; under an at-rule only `CONTAINER_IN_AT_RULE` above, because a
 * narrower drawer tightens its padding and does nothing else to what is inside it.
 */
export const CONTAINER = new Set([
  ...RESET,
  "display",
  "flex",
  "flex-direction",
  "flex-wrap",
  "flex-flow",
  "gap",
  "row-gap",
  "column-gap",
  "align-items",
  "justify-content",
]);

/**
 * The row's place in the project list is data, not design (#788 round 17).
 *
 * A selector that reaches the row through its *position* — `:nth-child(n + 6)`,
 * `+ .project-item`, `:only-child` — describes a page this audit does not render: it
 * draws one row, and there is no number of decoys that covers `n + 6`. Rendering the row
 * as an only child let `#project-list .project-item + .project-item { opacity: 0.6 }`
 * pass, which is the most ordinary CSS in the world. So a positional rule may not
 * declare anything that can fade or remove the row's ink; what a list *divider* needs —
 * spacing, borders, the inert set — stays open.
 */
export const POSITIONAL = /:(nth|first|last|only)-[a-z-]*\b|[+~]|:has\(/i;

/** What a positional selector may still declare: it moves a box or draws a border. */
export const POSITIONAL_OK = new Set([
  ...RESET,
  // `transition` only, not all of `MOTION`: an `animation` runs by itself and `forwards`
  // keeps the last frame, so a positional rule could fade the row with no state at all.
  "transition",
  "border",
  "border-top",
  "border-bottom",
  "border-left",
  "border-right",
  "border-color",
  "border-style",
  "border-width",
  "border-radius",
  "border-collapse",
  "gap",
  // Longhands of `RESET`'s shorthands: a list row declares `margin-bottom`, not `margin`.
  "margin-top",
  "margin-right",
  "margin-bottom",
  "margin-left",
  "padding-top",
  "padding-right",
  "padding-bottom",
  "padding-left",
  "text-overflow",
  "white-space",
  "font-weight",
]);

/**
 * What a `transform` may be when an at-rule is allowed to move an ancestor: a
 * translation, and nothing else (#788 rounds 17–18).
 *
 * jsdom evaluates no `min-width` query at all — `@media (min-width: 0)`, the `always`
 * idiom, matches nothing there — so a conditional rule has to be judged on its text. The
 * drawer is a *translation*; anything else in the list removes the row on a screen size
 * the audit never renders. Parsed, not prefix-matched: `translate3d(0, 0, 0) scale(0)`
 * starts with a translation and is a fade, which is what a prefix test said was fine.
 */
export function onlyTranslates(value: string): boolean {
  const text = value.trim().toLowerCase();
  if (text === "none") return true;
  const calls = [...text.matchAll(/([a-z0-9]+)\(([^)]*)\)/g)];
  if (!calls.length) return false;
  if (text.replace(/([a-z0-9]+)\(([^)]*)\)/g, "").replace(/[\s,]/g, ""))
    return false;
  return calls.every(([, name, list]) => {
    if (/^translate(x|y|3d|z)?$/.test(name)) return true;
    if (name !== "matrix") return false;
    const n = list
      .split(/[\s,]+/)
      .filter(Boolean)
      .map(Number);
    return (
      n.length === 6 && n[0] === 1 && n[1] === 0 && n[2] === 0 && n[3] === 1
    );
  });
}

export type Node = "row" | "name" | "path" | "badge";

export const ALLOWED: Record<Node, Set<string>> = {
  row: new Set([
    ...RESET,
    "display",
    "flex",
    "flex-direction",
    "flex-wrap",
    "align-items",
    "justify-content",
    "gap",
    "color",
    "font-size",
    "cursor",
    "background",
    "background-color",
    "border-left",
    "border-left-color",
    "border-radius",
    "transition",
  ]),
  name: new Set([...RESET, "display", "color", "font-weight"]),
  path: new Set([
    ...RESET,
    "display",
    "color",
    "font-size",
    "overflow",
    "text-overflow",
    "white-space",
  ]),
  badge: new Set([
    ...RESET,
    "color",
    "display",
    "font-size",
    "font-weight",
    "letter-spacing",
    "border",
    "border-color",
    "border-style",
    "border-width",
    "border-radius",
  ]),
};

/**
 * Behind `@media`/`@supports`, an *ancestor* may legitimately be moved or hidden: the
 * sidebar becomes an off-canvas drawer under a width query, which is not a fade of this
 * row. Painting it, or clipping it once it is on screen, is never that.
 */
export const MOVES = new Set([
  ...MOTION,
  ...RESET,
  "position",
  "top",
  "bottom",
  "left",
  "right",
  "z-index",
  "width",
  "height",
  "transform",
  "visibility",
  "overscroll-behavior",
  "-webkit-overflow-scrolling",
  "-webkit-text-size-adjust",
  "padding-top",
]);

/**
 * Names that composite, move or clip ink wherever they land — the net for *ancestors*,
 * which are too general to allowlist (`body` and `#sidebar` declare a dozen properties
 * each and gain more over time).
 *
 * Typography is deliberately absent. `line-height`, `word-spacing`, `letter-spacing`
 * and `white-space` on `body` are ordinary good practice, and refusing them by name
 * made `line-height: 1.5` fail as though the row had been faded. They are *measured*
 * on the label instead, which tells `1.5` from `0`.
 *
 * `height` and `width` are absent for the same reason — `body` owns the viewport's
 * height and `#sidebar` owns its own width — but the frame's *values* are still judged,
 * in `rowPaintRules.test-helper.ts`: a frame too short for a panel is refused there.
 * The containers *inside* the sidebar are allowlisted separately (`CONTAINER`) and every
 * node's box is measured.
 */
export const CUTS_INK =
  /^(animation|animation-name|opacity|filter|backdrop-filter|visibility|transform|scale|rotate|translate|zoom|mix-blend-mode|background-blend-mode|text-shadow|box-shadow|clip-path|clip|mask|mask-image|-webkit-mask|mask-mode|mask-composite|content-visibility|text-indent|text-fill-color|-webkit-text-fill-color|-webkit-text-stroke|background-image|position|inset|top|right|bottom|left|float|order)$/i;

type Declaration = { prop: string; value: string };

/**
 * A body → its declarations, property names lowercased. CSS property names are
 * case-insensitive, so `OPACITY: .2` is `opacity: .2` and has to be read as such.
 */
export function declared(body: string): Declaration[] {
  return body
    .split(";")
    .map((decl) => {
      const colon = decl.indexOf(":");
      if (colon === -1) return null;
      const prop = decl.slice(0, colon).trim().toLowerCase();
      const value = decl.slice(colon + 1).trim();
      return prop && value ? { prop, value } : null;
    })
    .filter((decl): decl is Declaration => decl !== null);
}
