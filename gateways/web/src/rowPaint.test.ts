/**
 * What the unopenable row actually paints (#788).
 *
 * `projectsPanel.test.ts` owns the module's behaviour — which row is a control, which
 * is not. This owns the stylesheet: the sidebar labels a dead entry and then has to
 * keep the label legible, and that is a property of CSS, so it is measured against
 * rendered elements rather than asserted on source text. How it does that, and why a
 * static check had to be abandoned five times over, is in `rowPaint.test-helper.ts`.
 *
 * Every assertion below is applied twice: to the row as it rests, and to the row with
 * `:hover` simulated. A hover state that dims, recolours or re-washes the row is the
 * same failure as one that does it at rest, and `:hover` never matches in jsdom — so
 * the cascade is asked instead of the selector.
 */
import { test } from "node:test";
import assert from "node:assert/strict";
import * as fs from "node:fs";
import {
  normalizeColor,
  rgba,
  themes as cssThemes,
} from "./cssSheet.test-helper.js";
import { auditRow, type Reading } from "./rowPaint.test-helper.js";
import { loadPanel, rowFor } from "./projectsPanelHarness.test-helper.js";

/** A length that erases what it measures: `0`, `0px`, `0%`, `0em`. */
const isNothing = (value: string) =>
  /^0(px|em|rem|%|vh|vw)?$/.test(value.trim());

function assertLegible(reading: Reading, label: string) {
  assert.deepEqual(
    reading.violations,
    [],
    `${label}: no rule reaching this row may fade, hide, clip or recolour it`,
  );
  for (const [node, style] of Object.entries(reading.computed)) {
    assert.equal(style.opacity, "1", `${label}: ${node} is not faded`);
    assert.equal(style.visibility, "visible", `${label}: ${node} is painted`);
    assert.notEqual(style.display, "none", `${label}: ${node} is rendered`);
    // Nor is anything on the way down collapsed: a sidebar of zero width, a list of
    // zero height, a `max-height: 0` one element up. jsdom has no layout, so the
    // computed lengths are what stands in for one.
    assert.ok(
      !isNothing(style.width) &&
        !isNothing(style.height) &&
        !isNothing(style.maxHeight),
      `${label}: ${node} keeps its box (${style.width} × ${style.height}, max ${style.maxHeight})`,
    );
  }
  // The containers between the row and the sidebar scroll, or they do nothing. A
  // `height: 0; overflow: hidden` there hides the row without touching the row.
  for (const node of reading.containers) {
    const style = reading.computed[node];
    assert.ok(
      !/^(hidden|clip)$/.test(style.overflow) &&
        !isNothing(style.height) &&
        !isNothing(style.maxHeight),
      `${label}: ${node} does not clip the row (${style.overflow}, ${style.height}, ${style.maxHeight})`,
    );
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
    const spacing = parseFloat(style.letterSpacing);
    assert.ok(
      !(spacing < 0) && !(spacing > 1),
      `${label}: ${node} is not letter-spaced into illegibility (${style.letterSpacing})`,
    );
    // The row is the whole surface of this state; a pointer anywhere in it invites the
    // click the label exists to refuse.
    if (node === "row") {
      assert.equal(
        style.cursor,
        "default",
        `${label}: the row is not a pointer`,
      );
    }
    // Nor can it be pushed off the page: `margin: 0 -9999px` moves the row out of a
    // 240px sidebar while declaring nothing that "removes ink", and `padding: 0 2000px`
    // does the same from the inside.
    for (const side of [
      style.marginTop,
      style.marginBottom,
      style.marginLeft,
      style.marginRight,
      style.paddingTop,
      style.paddingBottom,
      style.paddingLeft,
      style.paddingRight,
      style.borderLeftWidth,
      style.borderRightWidth,
    ]) {
      assert.ok(
        Math.abs(parseFloat(side) || 0) <= 48,
        `${label}: ${node} sits where the list puts it (${side})`,
      );
    }
    // And in the page's own font: a symbol font renders the label as shapes nobody reads.
    assert.equal(
      style.fontFamily.replace(/\s+/g, " ").toLowerCase(),
      reading.bodyFont.replace(/\s+/g, " ").toLowerCase(),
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
  // settle — so it is not held to the name's floor. It is held to being painted in a
  // text colour: `color: var(--bg-secondary)` leaves a perfectly ordered, invisible
  // second line, and every contrast comparison here still passes.
  assert.ok(
    [reading.bodyText, reading.bodyDim]
      .map(normalizeColor)
      .includes(normalizeColor(reading.computed.path.color)),
    `${label}: the path is painted in a text colour (${reading.computed.path.color})`,
  );
  // ...and the backdrop it sits on is the one the theme declares, not one the row
  // paints. Without this the floor below would be a row compared against itself:
  // `background: var(--text)` on the row scored 1.00:1 and passed every other check.
  assert.equal(
    normalizeColor(reading.surface.measured),
    normalizeColor(reading.surface.declared),
    `${label}: the row sits on the sidebar, not on a backdrop of its own (${reading.surface.measured} vs ${reading.surface.declared})`,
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
    className: rendered.className,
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
  for (const theme of themes) {
    for (const state of states) {
      const label = `${theme.name}${state.includes("active") ? " (active)" : ""}`;
      const { resting, interactive } = auditRow(css, theme, {
        ...row,
        className: state,
      });
      assertLegible(resting, label);
      assertLegible(interactive, `${label} while hovered, focused or pressed`);
    }
  }
});
