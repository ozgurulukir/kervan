import { unescapeSelector } from "./cssSheet.test-helper.js";
import { IS_PSEUDO, PSEUDO } from "./rowPaintSelectors.test-helper.js";
import {
  ALLOWED,
  POSITIONAL,
  POSITIONAL_OK,
  CONTAINER,
  CONTAINER_IN_AT_RULE,
  CUTS_INK,
  MOTION,
  MOVES,
  onlyTranslates,
  declared,
  type Node,
} from "./rowPaintAllowlist.test-helper.js";

export type { Node };

/**
 * The rules pass (#788): every rule that reaches the row or what it sits in, judged
 * against the tables in `rowPaintAllowlist.test-helper.ts`.
 *
 * The tables are allowlists, so the only question here is *which* list applies — the
 * node the rule touches (measured by the DOM, not by its spelling), or the one area it
 * sits in: the four labelled nodes, a container inside the sidebar, the drawer itself
 * under an at-rule, or an ancestor loose enough that only `CUTS_INK` can judge it.
 *
 * `conditional` rules are the drawer: under a width query the sidebar leaves the flow,
 * so an ancestor may be moved — but only with properties that move it.
 */

type Reach = {
  watched: boolean;
  own: Node[];
  crowded: boolean;
  /** A container *inside* the sidebar — the part of the drawer that must not move. */
  container: boolean;
  /** `html` or `body`: the page frame, judged on its declared text alone. */
  frame: boolean;
};

/** Every rule that reaches the row or what it sits in, judged against the tables above. */
export function judgeRules(
  rules: {
    selector: string;
    body: string;
    conditional: boolean;
    unknown: boolean;
    condition: string;
  }[],
  reach: (selector: string) => Reach,
): string[] {
  const violations: string[] = [];
  // `#sidebar { visibility: hidden }` is undone by `#sidebar.drawer-open { visibility:
  // visible }`, and that pair is looked for in the sheet rather than assumed.
  const undone = (selector: string, condition: string) => {
    const base =
      selector
        .trim()
        .split(/[\s>]+/)
        .pop() ?? "";
    // The reversal has to live in the *same* query: `#sidebar { visibility: hidden }` at
    // one breakpoint is undone by `.drawer-open` at that breakpoint, and a `.drawer-open`
    // at another breakpoint restores nothing where the hide applies.
    return rules.some(
      (rule) =>
        Boolean(base) &&
        rule.conditional &&
        rule.condition === condition &&
        rule.selector.startsWith(`${base}.`) &&
        /(^|[;\s])visibility\s*:\s*visible/i.test(rule.body),
    );
  };
  for (const rule of rules) {
    // Decode first: `::befor\\65` is `::before` to a browser, and testing the raw text
    // for a pseudo-element while stripping them from the decoded text let one escape
    // land in a branch that had already decided this rule was not about a pseudo.
    const selector = unescapeSelector(rule.selector);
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

    // Where the row sits in the list is the operator's data, and the audit draws one
    // row: `:nth-child(n + 6) { display: none }` is invisible to a one-row page and
    // ordinary CSS on a real one. So position decides nothing that can hide the ink.
    if (POSITIONAL.test(selector)) {
      const extra = [...new Set(props.filter((p) => !POSITIONAL_OK.has(p)))];
      if (extra.length)
        note(
          `describes the row's position in the list and declares ${extra.join(", ")}`,
        );
      continue;
    }

    // An outline is a ring outside the border box — and jsdom computes the shorthand to
    // `medium`, so the one thing that cannot be measured is how thick it was declared.
    const slab = decls.find(
      (d) =>
        /^outline(-width|-offset)?$/i.test(d.prop) &&
        // A *length*: `outline: 2px solid #7aa2f7` must not be read as a slab because
        // its colour happens to contain digits.
        [...d.value.matchAll(/(-?[\d.]+)(px|em|rem)\b/g)].some(
          (m) => Math.abs(parseFloat(m[1])) > 4,
        ),
    );
    if (slab) {
      note(`draws a slab over the row (outline: ${slab.value})`);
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
    // An at-rule the audit does not render cannot be checked after the fact: jsdom
    // evaluates no `min-width` query at all, so `@media (min-width: 0) { .proj-name {
    // color: var(--bg) } }` paints an invisible label on every screen and nothing below
    // would ever measure it. The four nodes that carry the label therefore declare
    // nothing inside an at-rule — the sheet declares nothing there today — and a
    // responsive tweak to this row has to arrive spelled so that it can be seen.
    if (rule.conditional && touched.own.length) {
      note(
        `an at-rule this audit cannot render declares ${props.join(", ")} on the label`,
      );
      continue;
    }
    if (touched.container && !touched.own.length) {
      const extra = [...new Set(props.filter((p) => !CONTAINER.has(p)))];
      if (extra.length) note(`a container may not declare ${extra.join(", ")}`);
      continue;
    }
    // The frame is otherwise out of scope, and this is the part that is not: jsdom
    // resolves no layout for `html` or `body`, but a frame too short to hold a panel, or
    // one shifted off the page, hides the row no matter what the row declares — and both
    // are readable from the declared text. Judged before the at-rule branches, because
    // `@media (min-height: 1px) { body { height: 40px } }` needs no viewport to be fatal.
    if (touched.frame) {
      const short = decls.find(
        (d) =>
          /^(height|max-height|min-height)$/i.test(d.prop) &&
          belowPanel(d.value),
      );
      if (short) note(`the page frame is ${short.value} tall`);
      const shifted = decls.find(
        (d) =>
          /^margin(-(top|bottom|left|right))?$/i.test(d.prop) &&
          shiftedBy(d.value),
      );
      if (shifted) note(`the page frame is displaced (${shifted.value})`);
    }
    if (rule.conditional && !touched.own.length) {
      // The drawer is `#sidebar` leaving the flow. A container *inside* it is not the
      // drawer: moving or fading `.sidebar-section` hides the row on that screen size,
      // and `@media all` needs no viewport at all.
      const extra = touched.container
        ? [...new Set(props.filter((p) => !CONTAINER_IN_AT_RULE.has(p)))]
        : props.filter((p) => !MOVES.has(p));
      if (extra.length) note(`a media query sets ${extra.join(", ")}`);
      // A translation moves a drawer; anything else in `transform` is a fade with extra
      // steps, and jsdom will not evaluate the query it hides behind.
      const away = decls.find(
        (d) => /^transform$/i.test(d.prop) && !onlyTranslates(d.value),
      );
      if (away)
        note(`a media query transforms an ancestor away (${away.value})`);
      // A hide is allowed only where the sheet shows how it is undone: the drawer is
      // `#sidebar { visibility: hidden }` at one breakpoint and
      // `#sidebar.drawer-open { visibility: visible }` beside it. Nothing else may hide
      // an ancestor, because the audit never evaluates the query it hides behind.
      const hidden = decls.find(
        (d) =>
          /^visibility$/i.test(d.prop) &&
          /^(hidden|collapse)$/i.test(d.value.trim()),
      );
      if (hidden && !undone(selector, rule.condition))
        note(`a media query hides an ancestor with nothing in it to undo it`);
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

/**
 * A frame height a panel can live in. `vh`, `dvh` and a percentage are the viewport, so
 * they are never this rule's business; a length is, and `40px` or `10rem` is smaller
 * than any panel — the whole app, this row included, is then clipped by the shell's own
 * `overflow: hidden`.
 */
const FRAME_FLOOR = 200;

function belowPanel(value: string): boolean {
  const text = value.trim().toLowerCase();
  if (/^0(px|em|rem|%)?$/.test(text)) return true;
  const match = /^(-?[\d.]+)(px|em|rem)$/.exec(text);
  if (!match) return false;
  const scale = match[2] === "px" ? 1 : 16;
  return Math.abs(parseFloat(match[1])) * scale < FRAME_FLOOR;
}

/** The row's own bound, one box up: a frame moved by more than a row is off the page. */
function shiftedBy(value: string): boolean {
  return [...value.matchAll(/(-?[\d.]+)(px|em|rem|vh|vw)\b/g)].some(
    (match) => Math.abs(parseFloat(match[1])) > 48,
  );
}
