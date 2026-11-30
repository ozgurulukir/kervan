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
 * the properties below, and each of those is one of two things:
 *
 * - **measured afterwards** on the rendered node — `opacity`, `visibility`, `display`,
 *   `color`, `background`/`background-color`, `font-size`, `cursor`, `border*`,
 *   `letter-spacing` — so a rule that declares it is checked by what it produced, not
 *   by what it said; or
 * - **geometry or motion** that moves the box or animates it without taking ink out of
 *   it: `padding`, `margin`, `box-sizing`, `border-radius`, `transition`,
 *   `text-overflow`, `white-space`.
 *
 * Everything else fails as a property that is not on the list — including whatever the
 * next round thinks of.
 */

/** Declared by the sheet's universal reset, so present on every node. */
const RESET = ["margin", "padding", "box-sizing"];

/** Animated, never painted: the row's `transition`, the reduced-motion reset. */
export const MOTION = new Set(["transition", "animation", "scroll-behavior"]);

export type Node = "row" | "name" | "path" | "badge";

export const ALLOWED: Record<Node, Set<string>> = {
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
 * Names that composite or remove ink wherever they land — the net for *ancestors*,
 * which are too general to allowlist (`body` and `#sidebar` declare a dozen properties
 * each and gain more over time). Vague on purpose: anything here on the way up is
 * refused first and argued about afterwards.
 */
export const CUTS_INK =
  /^(opacity|filter|backdrop-filter|visibility|transform|scale|rotate|translate|zoom|mix-blend-mode|background-blend-mode|text-shadow|box-shadow|clip-path|clip|mask|mask-image|-webkit-mask|mask-mode|mask-composite|content-visibility|text-indent|text-fill-color|-webkit-text-fill-color|-webkit-text-stroke|color-scheme|forced-color-adjust)$/i;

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

/** Matches every element, so a rewritten `:hover` keeps its specificity (one class). */
export const HOVER_PROBE = "kervan-hover-probe";

const PSEUDO_AT =
  "::?(before|after|first-line|first-letter|selection|backdrop|marker|placeholder|file-selector-button)\\b";
const PSEUDO = new RegExp(PSEUDO_AT, "gi");
const IS_PSEUDO = new RegExp(PSEUDO_AT, "i");

/** What a selector turned out to touch, decided by the DOM rather than by spelling. */
export type Reach = { watched: boolean; own: Node[]; crowded: boolean };

/**
 * Every rule that reaches the row or what it sits in, judged against the tables above.
 *
 * `conditional` rules are the drawer: under a width query the sidebar leaves the flow,
 * so an ancestor may be moved — but only with properties that move it.
 */
export function judgeRules(
  rules: { selector: string; body: string; conditional: boolean }[],
  reach: (selector: string) => Reach,
): string[] {
  const violations: string[] = [];
  for (const rule of rules) {
    const selector = rule.selector;
    const pseudo = IS_PSEUDO.test(selector);
    const base = unescape(selector).replace(PSEUDO, "");
    const touched = reach(base);
    if (!touched.watched) continue;
    const props = declared(rule.body).map((d) => d.prop);
    const note = (why: string) =>
      violations.push(`${selector.trim()} — ${why}`);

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
      if (painted.length && touched.crowded)
        note(`paints a pseudo-element with ${painted.join(", ")}`);
      continue;
    }
    if (rule.conditional && !touched.own.length) {
      const extra = props.filter((p) => !MOVES.has(p));
      if (extra.length) note(`a media query sets ${extra.join(", ")}`);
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
