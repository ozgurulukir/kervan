/**
 * Pins the CLI splash to the current brand.
 *
 * The splash previously rotted for a whole rebrand: it printed the old product
 * name while `assets/logo.svg` and the favicon had already moved to the K mark.
 * Nothing failed, because no test looked at it. These assertions exist so that
 * a half-finished rename cannot merge silently again.
 */
import { describe, test } from "node:test";
import assert from "node:assert/strict";

import { BRAND_NAME } from "./brand.js";
import { renderSplash, renderWordmark } from "./splash.js";

/** Removes SGR colour sequences so assertions see what a user reads. */
function stripColour(text: string): string {
  return text.replace(/\x1b\[[0-9;]*m/g, "");
}

describe("cli splash", () => {
  test("wordmark derives from BRAND_NAME and is letter-spaced", () => {
    assert.equal(renderWordmark(), "K e r v a n");
    assert.equal(renderWordmark(BRAND_NAME), "K e r v a n");
    assert.equal(renderWordmark("acme"), "A c m e");
  });

  test("splash shows the current brand wordmark", () => {
    const plain = stripColour(renderSplash());
    assert.ok(
      plain.includes(renderWordmark()),
      `splash must show "${renderWordmark()}", got:\n${plain}`,
    );
  });

  test("no pre-rebrand name survives, even letter-spaced", () => {
    const squashed = stripColour(renderSplash())
      .toLowerCase()
      .replace(/\s+/g, "");
    for (const stale of ["baoclaw", "clawd", "bao"]) {
      assert.ok(
        !squashed.includes(stale),
        `stale brand token "${stale}" must not appear in the splash`,
      );
    }
  });

  test("taglines are present", () => {
    const plain = stripColour(renderSplash());
    assert.ok(
      plain.includes("AI Coding Assistant"),
      "splash must keep the tagline",
    );
    assert.ok(
      plain.includes("Powered by Rust"),
      "splash must keep the rust tagline",
    );
  });

  test("fits an 80-column terminal", () => {
    for (const line of stripColour(renderSplash()).split("\n")) {
      assert.ok(
        line.length <= 79,
        `splash line exceeds 79 columns (${line.length}): ${JSON.stringify(line)}`,
      );
    }
  });
});
