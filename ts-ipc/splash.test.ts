/**
 * Pins the CLI splash to the current brand.
 *
 * The splash previously rotted for a whole rebrand: it printed the old product
 * name beside the old mascot while `assets/logo.svg` and the favicon had already
 * moved to the K mark. Nothing failed, because no test looked at it. These
 * assertions exist so a half-finished rename — and a reintroduced mascot —
 * cannot merge silently again.
 */
import { describe, test } from "node:test";
import assert from "node:assert/strict";

import { BRAND_NAME } from "./brand.js";
import { SPLASH_MARK, renderSplash, renderWordmark } from "./splash.js";

/** Independent copy of the mark — the pin that makes the artwork assertion real. */
const EXPECTED_MARK = [
  "██   ▄█▀",
  "██ ▄█▀  ",
  "████▀   ",
  "██ ▀█▄  ",
  "██   ▀█▄",
  "▀▀▀▀▀▀▀▀",
];

/** Removes SGR colour sequences so assertions see what a user reads. */
function stripColour(text: string): string {
  return text.replace(/\x1b\[[0-9;]*m/g, "");
}

describe("cli splash", () => {
  test("wordmark derives from BRAND_NAME and is letter-spaced", () => {
    // Deliberate literal pin: the brand name is a product assertion (mirrors
    // brand.rs). A rename updates brand.ts and this one line.
    assert.equal(BRAND_NAME, "kervan");
    assert.equal(renderWordmark(), "K e r v a n");
    assert.equal(renderWordmark("acme"), "A c m e");
    // Word boundaries survive (three spaces between words, one between
    // letters) and each word is capitalised, like the single-word wordmark.
    assert.equal(renderWordmark("my brand"), "M y   B r a n d");
    assert.equal(renderWordmark(""), "");
  });

  test("splash renders the name it is given, not a hardcoded wordmark", () => {
    // If renderSplash inlined "K e r v a n" instead of rendering its argument,
    // this fails — that is the point of passing a name at all.
    const acme = stripColour(renderSplash("acme"));
    assert.ok(
      acme.includes("A c m e"),
      `splash must render the given name, got:\n${acme}`,
    );
    assert.ok(
      !acme.includes(renderWordmark()),
      "splash must not fall back to BRAND_NAME",
    );
  });

  test("splash shows the current brand wordmark", () => {
    const plain = stripColour(renderSplash());
    assert.ok(
      plain.includes(renderWordmark()),
      `splash must show "${renderWordmark()}", got:\n${plain}`,
    );
  });

  test("the mark is pinned, so old artwork cannot return", () => {
    // Snapshot, deliberately duplicated from splash.ts: comparing the render
    // against SPLASH_MARK itself would be a tautology — mutating the array
    // would move both sides. Any artwork change (a reintroduced mascot
    // included) must therefore be a conscious edit here too.
    assert.deepEqual(SPLASH_MARK, EXPECTED_MARK);

    const plain = stripColour(renderSplash());
    for (const row of EXPECTED_MARK) {
      assert.ok(
        plain.includes(row),
        `mark row missing from splash: ${JSON.stringify(row)}`,
      );
    }

    // The splash draws the mark and nothing else: exactly one rendered line
    // per expected row, and no stray glyph rows from older artwork.
    const glyphLines = plain
      .split("\n")
      .filter((line) => /[█▀▄░▒▓]/.test(line));
    assert.equal(
      glyphLines.length,
      EXPECTED_MARK.length,
      `splash must draw exactly the ${EXPECTED_MARK.length} mark rows, got:\n${glyphLines.join("\n")}`,
    );
  });

  test("no pre-rebrand name survives, even letter-spaced", () => {
    // A blocklist by nature: these tokens are historical, so they cannot be
    // derived from BRAND_NAME — deriving them would defeat the purpose.
    const squashed = stripColour(renderSplash())
      .toLowerCase()
      .replace(/\s+/g, "");
    for (const stale of ["baoclaw", "clawd"]) {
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
        line.length <= 80,
        `splash line exceeds 80 columns (${line.length}): ${JSON.stringify(line)}`,
      );
    }
  });
});
