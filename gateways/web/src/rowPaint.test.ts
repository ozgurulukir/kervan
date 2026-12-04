/**
 * What the unopenable row actually paints (#788).
 *
 * `projectsPanel.test.ts` owns the module's behaviour — which row is a control, which
 * is not. This owns the stylesheet: the sidebar labels a dead entry and then has to
 * keep the label legible, and that is a property of CSS, so it is measured against
 * rendered elements rather than asserted on source text. How it does that, and why a
 * static check had to be abandoned five times over, is in `rowPaint.test-helper.ts`.
 *
 * Everything measured here is measured twice: on the row as it rests, and on the row with
 * `:hover` and its four siblings simulated. A hover state that dims, recolours or
 * re-washes the row is the same failure as one that does it at rest, and `:hover` never
 * matches in jsdom — so the cascade is asked instead of the selector.
 */
import { test } from "node:test";
import assert from "node:assert/strict";
import * as fs from "node:fs";
import {
  contrast,
  normalizeColor,
  rgba,
  themes as cssThemes,
} from "./cssSheet.test-helper.js";
import type { Style } from "./rowPaintDom.test-helper.js";
import { auditRow, type Reading } from "./rowPaint.test-helper.js";
import { loadPanel, rowFor } from "./projectsPanelHarness.test-helper.js";

/** A length in px/em/vh/... — `auto`, `none` and `""` are not lengths. */
const length = (value: string) => {
  const match = /^(-?[\d.]+)(px|em|rem|vh|vw|%)?$/.exec(value.trim());
  return match ? parseFloat(match[1]) : null;
};

/** Normalize CSS `font-family` lists across jsdom 30 (quoted) and 31 (unquoted CSSOM). */
const normalizeFont = (value: string) =>
  value
    .split(",")
    .map((part) =>
      part
        .trim()
        .replace(/^["']|["']$/g, "")
        .replace(/\s+/g, " ")
        .toLowerCase(),
    )
    .join(", ");

/** The sides that can push a box out of a 240px sidebar. */
const DISPLACEMENT = [
  "marginTop",
  "marginBottom",
  "marginLeft",
  "marginRight",
  "paddingTop",
  "paddingBottom",
  "paddingLeft",
  "paddingRight",
  "borderTopWidth",
  "borderBottomWidth",
  "borderLeftWidth",
  "borderRightWidth",
] as const;

/** Nothing may displace a box by more than one row. */
function assertPlaced(style: Style, node: string, label: string) {
  for (const side of DISPLACEMENT) {
    assert.ok(
      Math.abs(parseFloat(style[side]) || 0) <= 48,
      `${label}: ${node} sits where the layout puts it (${side}: ${style[side]})`,
    );
  }
  // An outline is a ring drawn outside the border box, which is why it is allowlisted
  // — but an outline thick enough to cover the row is a box, and it is painted above
  // the descendants it covers.
  assert.ok(
    (parseFloat(style.outlineWidth) || 0) <= 4,
    `${label}: ${node} draws no slab over the row (outline-width: ${style.outlineWidth})`,
  );
}

/** Typography is measured rather than named, so `line-height: 1.5` passes and `0` does not. */
function assertTypography(style: Style, node: string, label: string) {
  const size = parseFloat(style.fontSize) || 0;
  const declared = style.lineHeight.trim();
  // A line-height is a length or a multiplier; both are the same number once the
  // font-size is known, and `1.5` has to pass while `0` does not.
  const height =
    declared === "normal"
      ? size * 1.2
      : /^[\d.]+$/.test(declared)
        ? size * parseFloat(declared)
        : parseFloat(declared);
  assert.ok(
    (Number.isNaN(height) ? size * 1.2 : height) >= size * 0.9,
    `${label}: ${node} has room for its lines (line-height: ${style.lineHeight} on ${style.fontSize})`,
  );
  assert.ok(
    Math.abs(parseFloat(style.wordSpacing) || 0) <= size,
    `${label}: ${node} is not word-spaced apart (${style.wordSpacing})`,
  );
  const spacing = parseFloat(style.letterSpacing);
  assert.ok(
    !(spacing < 0) && !(spacing > 1),
    `${label}: ${node} is not letter-spaced into illegibility (${style.letterSpacing})`,
  );
}

function assertLegible(reading: Reading, label: string) {
  // The sheet the audit measured has to be the sheet it was given. jsdom answers a
  // broken stylesheet with silence: it keeps the rules it understood, reports nothing,
  // and a rule whose head it could not parse is a rule it matches against nothing — so
  // round 16 read a half-inert sheet and called it legible (#788). The rewrite may not
  // change the number of rules, and the engine may not come back with fewer.
  assert.equal(
    reading.engine.parsed,
    reading.engine.expected,
    `${label}: the engine answered with every rule the sheet declares (${JSON.stringify(reading.engine)})`,
  );
  assert.deepEqual(
    reading.violations,
    [],
    `${label}: no rule reaching this row may fade, hide, clip or recolour it`,
  );
  for (const [node, style] of Object.entries(reading.computed)) {
    assert.equal(style.opacity, "1", `${label}: ${node} is not faded`);
    assert.equal(style.visibility, "visible", `${label}: ${node} is painted`);
    assert.notEqual(style.display, "none", `${label}: ${node} is rendered`);
    // Nothing on the way down is collapsed either: a sidebar of zero width, a list of
    // zero height, a `max-height: 1px` sliver. jsdom has no layout, so the computed
    // lengths stand in for one, and the floor is the height of a single row.
    for (const [side, value] of [
      ["width", style.width],
      ["height", style.height],
      ["max-height", style.maxHeight],
    ] as [string, string][]) {
      const size = length(value);
      assert.ok(
        size === null || size >= 48,
        `${label}: ${node} keeps its box (${side}: ${value || "auto"})`,
      );
    }
    // Scrollbars belong to the sidebar. A container that scrolls on one axis while a
    // pixel tall clips the row, and `overflow-y` never appears in the `overflow`
    // shorthand — jsdom does not fold it — so all three are read.
    if (reading.containers.includes(node)) {
      for (const value of [style.overflow, style.overflowX, style.overflowY]) {
        assert.ok(
          !/^(hidden|clip)$/.test(value),
          `${label}: ${node} does not clip the row (${value})`,
        );
      }
    }
    assertPlaced(style, node, label);
  }
  for (const node of reading.own) {
    const style = reading.computed[node];
    // Shrinking is a fade nobody calls a fade: `font-size: 1px` on the label, or on the
    // row for the label to inherit.
    const floor = node === "badge" || node === "path" ? 10 : 11;
    assert.ok(
      parseFloat(style.fontSize) >= floor,
      `${label}: ${node} is not shrunken (${style.fontSize})`,
    );
    assert.equal(
      style.backgroundImage,
      "none",
      `${label}: ${node} paints no image behind or over its glyphs`,
    );
    assertTypography(style, node, label);
    // The row is the whole surface of this state; a pointer anywhere in it invites the
    // click the label exists to refuse.
    if (node === "row") {
      assert.equal(
        style.cursor,
        "default",
        `${label}: the row is not a pointer`,
      );
    }
    // And in the page's own font: a symbol font renders the label as shapes nobody reads.
    assert.equal(
      normalizeFont(style.fontFamily),
      normalizeFont(reading.bodyFont),
      `${label}: ${node} is set in the page's font (${style.fontFamily})`,
    );
  }
  // The cue carries a border rather than red text, so the border is the cue: a
  // transparent or absent one leaves the badge as a word in the middle of the row.
  const badge = reading.computed.badge;
  assert.ok(
    parseFloat(badge.borderWidth) >= 1 &&
      badge.borderStyle !== "none" &&
      rgba(badge.borderColor).a === 1,
    `${label}: the badge keeps its border (${badge.borderWidth} ${badge.borderStyle} ${badge.borderColor})`,
  );
  // The theme's body text, unmodified, is what this row has to read as well as. The
  // name may not be dimmed — rounds 11 and 12 dimmed it to `--bg-secondary`, 1.00:1,
  // and the badge/name pair stayed in the right order while the row stopped naming
  // anything.
  assert.equal(
    normalizeColor(reading.nameColor),
    normalizeColor(reading.bodyText),
    `${label}: the row's name is not dimmed (${reading.nameColor} vs body text ${reading.bodyText})`,
  );
  // The path is the second line and the tooltip's source. Its contrast is a pre-existing
  // `--text-dim` debt — below AA in nine of thirteen themes, and not this row's to
  // settle — so it is not held to the name's floor. That count is asserted at the end of
  // this file, because the same paragraph appears in `style.css`. It is held to being painted in a
  // text colour: `color: var(--bg-secondary)` leaves a perfectly ordered, invisible
  // second line, and every contrast comparison here still passes.
  assert.ok(
    [reading.bodyText, reading.bodyDim]
      .map(normalizeColor)
      .includes(normalizeColor(reading.computed.path.color)),
    `${label}: the path is painted in a text colour (${reading.computed.path.color})`,
  );
  // An absolute floor, measured against what the page itself achieves in this theme, so
  // a palette already below AA (tokyo-night-day: 4.03:1) is not this row's to fix while
  // a dim of *this* row is.
  assert.ok(
    reading.nameOnSurface >= reading.bodyOnSurface - 0.01,
    `${label}: the label reads as well as body text (${reading.nameOnSurface.toFixed(2)}:1 vs ${reading.bodyOnSurface.toFixed(2)}:1)`,
  );
  // And the badge, which is the cue, may not be dimmer than the name — whichever
  // property would have done it.
  assert.ok(
    reading.badgeOnSurface >= reading.nameOnSurface - 0.01,
    `${label}: the badge (${reading.badgeOnSurface.toFixed(2)}:1) is dimmer than the name (${reading.nameOnSurface.toFixed(2)}:1)`,
  );
}

test("an unopenable row paints its label and badge without fading either", () => {
  const { panel, rows } = loadPanel();
  panel.render([
    { id: "g", cwd: "/tmp/gone2", description: "Gone", exists: false },
  ]);
  const rendered = rowFor(rows, "/tmp/gone2")!;
  const html = rendered.innerHTML;
  const row = {
    // A dead row starts collapsed behind the summary; this audit owns the row's
    // paint, so it measures it un-collapsed (#869).
    className: rendered.className.replace(/\bis-collapsed\b/g, "").trim(),
    html,
    attrs: { ...rendered.attrs, title: rendered.title },
  };

  // The badge must not be *inside* the label: a fade on the label composites it.
  assert.match(
    html,
    /class="proj-name">[^<]*<\/div><span class="proj-unopenable"/,
    "the badge follows the name box",
  );
  assert.doesNotMatch(
    html,
    /class="proj-name">[^<]*<span class="proj-unopenable"/,
  );

  const css = fs.readFileSync(
    new URL("../public/style.css", import.meta.url),
    "utf8",
  );
  const themes = cssThemes(css);
  // Pinned, not `>= 10`: three theme states could quietly disappear from this audit and
  // the suite would still pass. Adding a theme means adding it here, deliberately.
  assert.equal(
    themes.length,
    13,
    `every theme state is audited, including auto/light (${themes.length})`,
  );

  // Both states: `.project-item.active` competes with the unopenable rules for the
  // pointer and the tint, and only the active row exercises that tie.
  const states = [row.className, `${row.className} active`];
  // `style.css` and the path's exemption above both say nine of thirteen; a number
  // stated twice is a number that will disagree with itself, so it is counted here.
  const dimBelow = new Set<string>();
  for (const theme of themes) {
    for (const state of states) {
      const label = `${theme.name}${state.includes("active") ? " (active)" : ""}`;
      const { resting, interactive } = auditRow(css, theme, {
        ...row,
        className: state,
      });
      assertLegible(resting, label);
      assertLegible(interactive, `${label} while hovered, focused or pressed`);
      // Counted on the resting row: the active row's tint is a translucent layer over
      // the sidebar, and the debt `style.css` names is the palette's own.
      if (
        !state.includes("active") &&
        contrast(resting.bodyDim, resting.surface.declared) < 4.5
      )
        dimBelow.add(theme.name);
    }
  }
  assert.equal(
    dimBelow.size,
    9,
    `--text-dim stays below AA in the nine themes that predate this row (${[...dimBelow]})`,
  );
});
