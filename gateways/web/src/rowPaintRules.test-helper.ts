/**
 * Which declarations may reach an unopenable row, and why the rest may not (#788).
 *
 * Rounds 11–13 refused ink by *name* — `opacity`, `filter`, `mask` — and each round
 * the next name was found: `scale`, `translate`, `-webkit-mask`, `backdrop-filter`,
 * `text-indent`, `letter-spacing`, `font-family`, `position: absolute; left: -9999px`,
 * `max-height: 0; overflow: hidden` one element up. A denylist is a list of every idea
 * someone has had so far, so it cannot be finished.
 *
 * This is the other direction. The four nodes that carry the label may declare only
 * the properties below, and each of those is one of three things:
 *
 * - **measured afterwards** on the rendered node — `opacity`, `visibility`, `display`,
 *   `color`, `background`/`background-color`, `font-size`, `font-family`, `cursor`,
 *   `border*`, `letter-spacing` — so a rule that declares it is checked by what it
 *   produced, not by what it said;
 * - **bounded**: `margin`, `padding` and the border sides may move the box, and the
 *   test refuses any displacement over 48px, because a label pushed out of a 240px
 *   sidebar is a label nobody reads; or
 * - **inert**: `box-sizing`, `border-radius`, `transition`, `text-overflow`,
 *   `white-space` on the path (its pre-existing ellipsis) and the global focus
 *   `outline`, none of which can take ink out of the text.
 *
 * One property is accepted rather than settled: `font-weight`. It is a legibility knob
 * the sheet itself turns (the name is 500, the badge 600), and any numeric bound on it
 * would be invented here.
 *
 * Everything else fails as a property that is not on the list — including whatever the
 * next round thinks of.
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
const MOTION = new Set(["transition", "animation", "scroll-behavior"]);

/**
 * A container *inside* the sidebar — `#project-list`, `.sidebar-section` — has no
 * business being restyled by an at-rule at all: the drawer is `#sidebar` leaving the
 * flow, and everything inside it travels with it. Spacing is the one thing worth
 * allowing, because a narrower drawer tightens its padding.
 */
const CONTAINER_IN_AT_RULE = new Set(RESET);

export type Node = "row" | "name" | "path" | "badge";

const ALLOWED: Record<Node, Set<string>> = {
  row: new Set([
    ...RESET,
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
  name: new Set([...RESET, "color", "font-weight"]),
  path: new Set([
    ...RESET,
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
const MOVES = new Set([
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
 * Names that composite or remove ink wherever they land — the net for *ancestors*,
 * which are too general to allowlist (`body` and `#sidebar` declare a dozen properties
 * each and gain more over time). Vague on purpose: anything here on the way up is
 * refused first and argued about afterwards.
 */
const CUTS_INK =
  /^(opacity|filter|backdrop-filter|visibility|transform|scale|rotate|translate|zoom|mix-blend-mode|background-blend-mode|text-shadow|box-shadow|clip-path|clip|mask|mask-image|-webkit-mask|mask-mode|mask-composite|content-visibility|text-indent|text-fill-color|-webkit-text-fill-color|-webkit-text-stroke|color-scheme|forced-color-adjust|background-image|position|inset|top|right|bottom|left|float|order|line-height|word-spacing|font-style|text-transform|text-decoration|writing-mode|direction|unicode-bidi|white-space|letter-spacing)$/i;

export type Declaration = { prop: string; value: string };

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

/**
 * A class no element carries, so `:not(.kervan-interactive-state)` matches everything — and
 * `:not()` takes its argument's specificity, so the rewritten state resolves through the
 * cascade exactly as the real one would. Without the dot it is a *type* selector,
 * `:not(kervan-hover-probe)`, worth (0,0,1): a hover rule would silently lose to the
 * rule it is meant to override and the second pass would measure the at-rest styles.
 */
export const STATE_PROBE = ".kervan-interactive-state";

/** The interactive states a browser reaches without a class: all of them are rendered. */
export const INTERACTIVE =
  /:(hover|active|focus-within|focus-visible|focus)\b/gi;

const PSEUDO_AT =
  "::?(before|after|first-line|first-letter|selection|backdrop|marker|placeholder|file-selector-button)\\b";
const PSEUDO = new RegExp(PSEUDO_AT, "gi");
const IS_PSEUDO = new RegExp(PSEUDO_AT, "i");

/** What a selector turned out to touch, decided by the DOM rather than by spelling. */
export type Reach = {
  watched: boolean;
  own: Node[];
  crowded: boolean;
  /** A container *inside* the sidebar — the part of the drawer that must not move. */
  container: boolean;
};

/**
 * Every rule that reaches the row or what it sits in, judged against the tables above.
 *
 * `conditional` rules are the drawer: under a width query the sidebar leaves the flow,
 * so an ancestor may be moved — but only with properties that move it.
 */
export function judgeRules(
  rules: {
    selector: string;
    body: string;
    conditional: boolean;
    unknown: boolean;
  }[],
  reach: (selector: string) => Reach,
): string[] {
  const violations: string[] = [];
  for (const rule of rules) {
    // Decode first: `::befor\\65` is `::before` to a browser, and testing the raw text
    // for a pseudo-element while stripping them from the decoded text let one escape
    // land in a branch that had already decided this rule was not about a pseudo.
    const selector = unescape(rule.selector);
    const pseudo = IS_PSEUDO.test(selector);
    // A bare `::first-line` names no owner and belongs to every element, so an empty
    // base is the universal selector rather than "no node reached".
    const base = selector.replace(PSEUDO, "").trim() || "*";
    const touched = reach(base);
    if (!touched.watched) continue;
    const decls = declared(rule.body);
    const props = decls.map((d) => d.prop);
    const note = (why: string) =>
      violations.push(`${selector.trim()} — ${why}`);

    // jsdom evaluates neither `@container` nor `@scope`, and applies `@layer` with no
    // query at all — so a rule inside one is neither measured nor safely exempt.
    if (rule.unknown && props.length) {
      note("sits in an at-rule this audit cannot evaluate");
      continue;
    }

    // A token is invisible to every measurement here — the sheet had its variables
    // substituted textually before parsing — so `--text: #16213e` on the row paints it
    // the colour of its own background while all the contrast maths still reads the
    // substituted value. Refused wherever it could be inherited, which is anywhere but
    // the root and the theme blocks (they reach nothing below `<html>`).
    if (props.some((p) => p.startsWith("--"))) {
      if (touched.crowded) note("redefines a custom property above the row");
      continue;
    }
    // A pseudo-element is a box jsdom does not build. It can paint over the text and no
    // measurement here can see it, so only motion may be declared on one.
    if (pseudo) {
      const painted = [...new Set(props.filter((p) => !MOTION.has(p)))];
      // `watched`, not `crowded`: `html::before` with `position: fixed; inset: 0;
      // background: #000` covers the page, and `<html>` is exempt only from the custom
      // property rule, not from painting over the row.
      if (painted.length && touched.watched)
        note(`paints a pseudo-element with ${painted.join(", ")}`);
      continue;
    }
    if (rule.conditional && !touched.own.length) {
      // The drawer is `#sidebar` leaving the flow. A container *inside* it is not the
      // drawer: moving or fading `.sidebar-section` hides the row on that screen size,
      // and `@media all` needs no viewport at all.
      const extra = touched.container
        ? [...new Set(props.filter((p) => !CONTAINER_IN_AT_RULE.has(p)))]
        : props.filter((p) => !MOVES.has(p));
      if (extra.length) note(`a media query sets ${extra.join(", ")}`);
      // A resize is a drawer; a collapse is a fade. `width: 0` needs no layout to be
      // fatal, and jsdom never evaluates the query it hides behind.
      const collapsed = decls
        .filter((d) => /^(width|height|max-height|max-width)$/i.test(d.prop))
        .filter((d) => /^0(px|em|rem|%|vh|vw|dvh)?$/.test(d.value));
      if (collapsed.length)
        note(
          `a media query collapses ${collapsed.map((d) => d.prop).join(", ")}`,
        );
      continue;
    }
    for (const key of touched.own) {
      const extra = [...new Set(props.filter((p) => !ALLOWED[key].has(p)))];
      if (extra.length) note(`${key} may not declare ${extra.join(", ")}`);
    }
    // Ancestors are too general to allowlist — `body` and `#sidebar` declare a dozen
    // properties each and gain more — so they keep the denylist net instead.
    if (!touched.own.length) {
      const extra = [...new Set(props.filter((p) => CUTS_INK.test(p)))];
      if (extra.length) note(`an ancestor sets ${extra.join(", ")}`);
    }
  }
  return violations;
}

/** CSS escapes decoded, so `is-unopen\\61 ble` is the class a browser sees. */
function unescape(selector: string): string {
  return selector.replace(/\\\\([0-9a-f]{1,6})\\s?/gi, (_, hex: string) =>
    String.fromCodePoint(parseInt(hex, 16)),
  );
}
