import assert from "node:assert/strict";
import fs from "node:fs";
import test from "node:test";

import { themes } from "./cssSheet.test-helper.js";
import { auditRow } from "./rowPaint.test-helper.js";

/**
 * The audit is a guard, so the guard is tested too (#788).
 *
 * `rowPaint.test.ts` asks whether the sheet as it stands is legible. That is a claim
 * about today; the guard exists to be a claim about tomorrow, and a guard nobody has
 * ever seen refuse anything is indistinguishable from a test that always passes. Each
 * entry below is one declaration the guard must refuse, and one it must let through —
 * the second list matters as much as the first, because a guard that refuses
 * `height: 100vh` on `body` is a guard someone deletes.
 */
const css = fs.readFileSync(
  new URL("../public/style.css", import.meta.url),
  "utf8",
);
const theme = themes(css)[0];
const row = {
  className: "project-item is-unopenable",
  html:
    '<div class="proj-name">Gone</div>' +
    '<div class="proj-path">/tmp/gone</div>' +
    '<span class="proj-unopenable">missing</span>',
  attrs: { title: "/tmp/gone" },
};

/** Every reason the audit gives for `extra` appended to the sheet. */
const objections = (extra: string) => {
  const { resting, interactive } = auditRow(`${css}\n${extra}`, theme, row);
  return [...resting.violations, ...interactive.violations];
};

const REFUSED: [string, string][] = [
  ["a frame too short to hold a panel", "body { height: 40px }"],
  ["a frame height that is a length", "body { max-height: 10rem }"],
  ["a frame shifted off the page", "body { margin-top: -5000px }"],
  ["a fade inside an at-rule", "@media all { .project-item { opacity: 0.2 } }"],
  ["a layer jsdom cannot evaluate", "@layer x { .proj-name { opacity: 0.2 } }"],
  [
    "a clip one node up",
    ".sidebar-section { max-height: 0; overflow: hidden }",
  ],
  [
    "a pseudo-element over the row",
    '.project-item::after { content: ""; position: absolute; inset: 0; background: #000 }',
  ],
  ["a size the label cannot be read at", ".proj-name { font-size: 0 }"],
  [
    "a transform while pressed",
    ".project-item:active { transform: scale(0.9) }",
  ],
  [
    "text painted transparent",
    ".proj-path { -webkit-text-fill-color: transparent }",
  ],
];

const ACCEPTED: [string, string][] = [
  [
    "the shell's own viewport height",
    "body { height: 100vh; overflow: hidden }",
  ],
  ["a dynamic viewport height for the frame", "body, #app { height: 100dvh }"],
  ["ordinary line height", "body { line-height: 1.5 }"],
  ["the row's transition", ".project-item { transition: background 0.2s }"],
  [
    "the sidebar leaving the flow under a width query",
    "@media (max-width: 52rem) { #sidebar { transform: translateX(-100%) } }",
  ],
];

test("the audit refuses what would hide the label", () => {
  for (const [what, extra] of REFUSED) {
    assert.ok(
      objections(extra).length > 0,
      `the audit let through ${what}: ${extra}`,
    );
  }
});

test("the audit leaves the page's own layout alone", () => {
  for (const [what, extra] of ACCEPTED) {
    assert.deepEqual(
      objections(extra),
      [],
      `the audit refused ${what}: ${extra}`,
    );
  }
});
