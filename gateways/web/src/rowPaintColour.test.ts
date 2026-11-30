import assert from "node:assert/strict";
import test from "node:test";

import { contrast, rgba } from "./cssSheet.test-helper.js";

test("a colour's percentages are read per token, not per value", () => {
  // `rgb(90% 90% 90%)` is 229 on every channel: reading the percentages as 0..255 gave
  // 90 — a colour nobody declared — and the same harvest made `rgb(0% 0% 0% / 50%)`
  // opaque, so a *legitimate* percentage colour failed the audit as if it were a fade.
  assert.deepEqual(rgba("rgb(90% 90% 90%)"), {
    r: 229.5,
    g: 229.5,
    b: 229.5,
    a: 1,
  });
  assert.deepEqual(rgba("rgb(0% 0% 0% / 50%)"), { r: 0, g: 0, b: 0, a: 0.5 });
  assert.deepEqual(rgba("rgb(255 255 255 / 50%)"), {
    r: 255,
    g: 255,
    b: 255,
    a: 0.5,
  });
  assert.deepEqual(rgba("rgba(255, 255, 255, 0.5)"), {
    r: 255,
    g: 255,
    b: 255,
    a: 0.5,
  });
  // Half-transparent white on black is a mid grey, not white.
  assert.ok(contrast("rgb(255 255 255 / 50%)", "#000000") < 6);
  // Not a colour: `rgba("#e0e0e0")` used to come back opaque black.
  assert.throws(() => rgba('rgba("#e0e0e0")'));
  assert.throws(() => rgba("rgb(none none none)"));
});
