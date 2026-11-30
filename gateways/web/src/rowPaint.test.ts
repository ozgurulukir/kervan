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
  hoverSelectors,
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
  assert.ok(themes.length >= 10, `every theme is audited (${themes.length})`);

  for (const theme of themes) {
    const {
      fading,
      computed,
      badgeOnSurface,
      nameOnSurface,
      nameColor,
      bodyText,
    } = auditRow(css, theme, row);
    assert.deepEqual(
      fading,
      [],
      `${theme.name}: no rule reaching this row may fade, hide, shrink or recolour it`,
    );
    for (const [node, style] of Object.entries(computed)) {
      assert.equal(style.opacity, "1", `${theme.name}: ${node} is not faded`);
      assert.equal(
        style.visibility,
        "visible",
        `${theme.name}: ${node} is painted`,
      );
      assert.notEqual(
        style.display,
        "none",
        `${theme.name}: ${node} is rendered`,
      );
    }
    assert.ok(
      parseFloat(computed.badge.fontSize) >= 10,
      `${theme.name}: the badge is not shrunken (${computed.badge.fontSize})`,
    );
    assert.equal(
      computed.row.cursor,
      "default",
      `${theme.name}: the row is not a pointer target`,
    );
    // Deleting the hover rule passes every "must not fade" assertion above, and the
    // hover wash is exactly what makes a dead row look clickable — so the rule is
    // required, and required to yield to the active tint.
    const hover = hoverSelectors(css, [".project-item.is-unopenable"]);
    assert.ok(
      hover.length > 0,
      `${theme.name}: the row still suppresses its hover wash`,
    );
    for (const selector of hover) {
      assert.match(
        selector,
        /:not\(\.active\)/,
        `${theme.name}: an active-but-unopenable row keeps its accent tint`,
      );
    }
    // The name must still be painted in the theme's body text. Ordering alone is not
    // enough — rounds 11 and 12 dimmed the label to `--bg-secondary` (1.00:1) and the
    // badge/name pair stayed in the right order while the row stopped naming anything.
    assert.equal(
      normalizeColor(nameColor),
      normalizeColor(bodyText),
      `${theme.name}: the row's name is not dimmed (${nameColor} vs body text ${bodyText})`,
    );
    // And the badge, which is the cue, may not be dimmer than the name — whichever
    // property would have done it. (tokyo-night-day is 4.03:1 for both: that palette's
    // `--text` is below AA everywhere, pre-existing, not this row's to fix.)
    assert.ok(
      badgeOnSurface >= nameOnSurface - 0.01,
      `${theme.name}: the badge (${badgeOnSurface.toFixed(2)}:1) is dimmer than the name (${nameOnSurface.toFixed(2)}:1)`,
    );
  }
});
