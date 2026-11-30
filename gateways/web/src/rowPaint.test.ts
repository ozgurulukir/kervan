/**
 * What the unopenable row actually paints (#788).
 *
 * `projectsPanel.test.ts` owns the module's behaviour — which row is a control, which
 * is not. This owns the stylesheet: the sidebar labels a dead entry and then has to
 * keep the label legible, and that is a property of CSS, so it is measured against
 * rendered elements rather than asserted on source text. How it does that, and why a
 * static check had to be abandoned, is in `rowPaint.test-helper.ts`.
 */
import { test } from "node:test";
import assert from "node:assert/strict";
import * as fs from "node:fs";
import {
  hoverRules,
  normalizeColor,
  themes as cssThemes,
} from "./cssSheet.test-helper.js";
import { auditRow } from "./rowPaint.test-helper.js";
import { loadPanel, rowFor } from "./projectsPanelHarness.test-helper.js";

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
      const {
        fading,
        computed,
        badgeOnSurface,
        nameOnSurface,
        nameColor,
        bodyText,
        bodyOnSurface,
      } = auditRow(css, theme, { ...row, className: state });
      assert.deepEqual(
        fading,
        [],
        `${label}: no rule reaching this row may fade, hide, shrink or recolour it`,
      );
      for (const [node, style] of Object.entries(computed)) {
        assert.equal(style.opacity, "1", `${label}: ${node} is not faded`);
        assert.equal(
          style.visibility,
          "visible",
          `${label}: ${node} is painted`,
        );
        assert.notEqual(style.display, "none", `${label}: ${node} is rendered`);
      }
      assert.ok(
        parseFloat(computed.badge.fontSize) >= 10,
        `${label}: the badge is not shrunken (${computed.badge.fontSize})`,
      );
      assert.ok(
        parseFloat(computed.name.fontSize) >= 11,
        `${label}: the label is not shrunken (${computed.name.fontSize})`,
      );
      assert.equal(
        computed.row.cursor,
        "default",
        `${label}: the row is not a pointer target`,
      );
      // Deleting the hover rule passes every "must not fade" assertion above, and the
      // hover wash is exactly what makes a dead row look clickable — so the rule is
      // required, and required to yield to the active tint.
      const hover = hoverRules(css, [".project-item.is-unopenable"]);
      assert.ok(
        hover.length > 0,
        `${label}: the row still suppresses its hover wash`,
      );
      for (const { selector, body } of hover) {
        assert.match(
          selector,
          /:not\(\.active\)/,
          `${label}: an active-but-unopenable row keeps its accent tint`,
        );
        // The rule has to *do* it: keeping the selector and painting the wash back with a
        // different value is the same bug with a passing test.
        assert.match(
          body,
          /background\s*:\s*transparent/,
          `${label}: the hover rule paints no wash (${body.trim()})`,
        );
      }
      // The name must still be painted in the theme's body text. Ordering alone is not
      // enough — rounds 11 and 12 dimmed the label to `--bg-secondary` (1.00:1) and the
      // badge/name pair stayed in the right order while the row stopped naming anything.
      assert.equal(
        normalizeColor(nameColor),
        normalizeColor(bodyText),
        `${label}: the row's name is not dimmed (${nameColor} vs body text ${bodyText})`,
      );
      // ...and an absolute floor, measured against what the page itself achieves in this
      // theme. `background-color: var(--text)` behind the label leaves the colour
      // untouched and renders it at 1.00:1; ordering alone cannot see that, a floor can.
      // The floor is the theme's own body text on the same surface, so a palette already
      // below AA (tokyo-night-day: 4.03:1) is not this row's to fix, while a dim of *this*
      // row is.
      assert.ok(
        nameOnSurface >= bodyOnSurface - 0.01,
        `${label}: the label reads as well as body text (${nameOnSurface.toFixed(2)}:1 vs ${bodyOnSurface.toFixed(2)}:1)`,
      );
      // And the badge, which is the cue, may not be dimmer than the name — whichever
      // property would have done it.
      assert.ok(
        badgeOnSurface >= nameOnSurface - 0.01,
        `${label}: the badge (${badgeOnSurface.toFixed(2)}:1) is dimmer than the name (${nameOnSurface.toFixed(2)}:1)`,
      );
    }
  }
});
