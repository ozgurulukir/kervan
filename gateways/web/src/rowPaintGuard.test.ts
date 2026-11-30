import assert from "node:assert/strict";
import fs from "node:fs";
import test from "node:test";

import { themes } from "./cssSheet.test-helper.js";
import { auditRow } from "./rowPaint.test-helper.js";

/**
 * The audit is a guard, so the guard is tested too (#788).
 *
 * `rowPaint.test.ts` asks whether the sheet as it stands is legible. That is a claim about
 * today; the guard exists to be a claim about tomorrow, and a guard nobody has ever seen
 * refuse anything is indistinguishable from a test that always passes.
 *
 * Each entry is one declaration the guard must refuse — with the reason it must give, so a
 * mechanism that is quietly deleted fails its own entry rather than being covered by a
 * neighbour — and one it must let through. The second list matters as much as the first:
 * a guard that refuses `height: 100vh` on `body` is a guard someone deletes.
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
  return [...new Set([...resting.violations, ...interactive.violations])];
};

/** The row's ink on something the audit cannot see, or on something that cannot hold it. */
const REFUSED: [string, string, string][] = [
  ["a frame too short to hold a panel", "body { height: 40px }", "40px tall"],
  [
    "a frame height that is a length",
    "body { max-height: 10rem }",
    "10rem tall",
  ],
  ["a frame shifted off the page", "body { margin-top: -5000px }", "displaced"],
  [
    "a fade inside an at-rule",
    "@media all { .project-item { opacity: 0.2 } }",
    "an at-rule this audit cannot render declares opacity",
  ],
  [
    "a declaration nested inside the label's own rule",
    ".project-item.is-unopenable .proj-name { @media all { color: var(--bg); } }",
    "an at-rule this audit cannot render declares color",
  ],
  [
    "a fade spelled after a translation",
    "@media (min-width: 0) { #sidebar { transform: translate3d(0, 0, 0) scale(0) } }",
    "transforms an ancestor away",
  ],
  [
    "a fade spelled after an identity matrix",
    "@media (min-width: 0) { #sidebar { transform: matrix(1, 0, 0, 1, 0, 0) scale(0) } }",
    "transforms an ancestor away",
  ],
  [
    "an ancestor hidden at a breakpoint that cannot undo it",
    "@media (max-width: 900px) { #sidebar { visibility: hidden } }",
    "hides an ancestor with nothing in it to undo it",
  ],
  [
    "a row hidden by its place from the end",
    "#project-list .project-item:nth-last-child(2) { opacity: 0.5 }",
    "describes the row's position in the list",
  ],
  [
    "a row hidden by its type from the end",
    "#project-list .project-item:nth-last-of-type(2) { display: none }",
    "describes the row's position in the list",
  ],
  [
    "a row faded when it has a sibling after it",
    "#project-list .project-item:has(+ .project-item) { opacity: 0.65 }",
    "describes the row's position in the list",
  ],
  [
    "an animation that fades the row by position",
    "#project-list .project-item + .project-item { animation: vanish 1s forwards }",
    "declares animation",
  ],
  [
    "a label recoloured behind a query jsdom never evaluates",
    "@media (min-width: 0) { .project-item.is-unopenable .proj-name { color: var(--bg) } }",
    "an at-rule this audit cannot render",
  ],
  [
    "a layer jsdom cannot evaluate",
    "@layer x { .proj-name { opacity: 0.2 } }",
    "at-rule this audit cannot evaluate",
  ],
  [
    "text painted transparent while hovered",
    ".project-item:hover .proj-name { -webkit-text-fill-color: transparent }",
    "name may not declare -webkit-text-fill-color",
  ],
  [
    "one fragment of a selector list carrying the fade",
    ".project-item :is(.proj-name, .proj-path) { opacity: 0.2 }",
    "path may not declare opacity",
  ],
  [
    "a row hidden by its place in the list",
    "#project-list .project-item:nth-child(n + 6) { display: none }",
    "describes the row's position in the list",
  ],
  [
    "a row faded because it is not the first",
    "#project-list .project-item + .project-item { opacity: 0.6 }",
    "describes the row's position in the list",
  ],
  [
    "a row hidden when it is the only project",
    ".project-item:only-child { visibility: hidden }",
    "describes the row's position in the list",
  ],
  [
    "a zebra stripe over the label",
    "#project-list .project-item:nth-child(even) { color: var(--bg) }",
    "describes the row's position in the list",
  ],
  [
    "a clip one node up",
    ".sidebar-section { max-height: 0; overflow: hidden }",
    "a container may not declare",
  ],
  [
    "a sidebar scaled out of the page",
    "@media all { #sidebar { transform: scale(0) } }",
    "transforms an ancestor away",
  ],
  [
    "a scaled sidebar behind a query jsdom never evaluates",
    "@media (min-width: 0) { #sidebar { transform: scale(0) } }",
    "transforms an ancestor away",
  ],
  [
    "a rotated sidebar behind the same query",
    "@media (min-width: 0) { #sidebar { transform: rotate(90deg) } }",
    "transforms an ancestor away",
  ],
  [
    "a filtered ancestor",
    "@media (min-width: 0) { #sidebar { filter: opacity(0) } }",
    "a media query sets filter",
  ],
  [
    "a clipped project list",
    "#project-list { clip-path: inset(50%) }",
    "paints the row somewhere else (clipPath",
  ],
  [
    "a list painted into nothing",
    "#project-list { content-visibility: hidden }",
    "paints the row somewhere else (contentVisibility",
  ],
  [
    "a container shrunk to nothing",
    ".sidebar-section { zoom: 0.01 }",
    "paints the row somewhere else (zoom",
  ],
  [
    "a pseudo-element over the row",
    '.project-item::after { content: ""; position: absolute; inset: 0; background: #000 }',
    "paints a pseudo-element",
  ],
  [
    "a size the label cannot be read at",
    ".proj-name { font-size: 0 }",
    "font-size",
  ],
  [
    "a transform while pressed",
    ".project-item:active { transform: scale(0.9) }",
    "paints the row somewhere else (transform",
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
  [
    "a drawer that is not translated anywhere",
    "@media all { #sidebar { transform: none } }",
  ],
  [
    "a list divider",
    "#project-list .project-item + .project-item { border-top: 1px solid #000 }",
  ],
];

test("the audit refuses what would hide the label", () => {
  for (const [what, extra, reason] of REFUSED) {
    const heard = objections(extra);
    assert.ok(
      heard.some((objection) => objection.includes(reason)),
      `the audit let through ${what}: ${extra}\n  wanted an objection containing "${reason}"\n  got ${JSON.stringify(heard)}`,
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

test("the interactive pass measures the state it rewrote", () => {
  // Half of the audit reads a rewrite of the sheet, and a guard that never checks the
  // rewrite happened passes with `rewriteHeads` returning its input — which is how four
  // stray `}` sat in it unnoticed (#788 round 16). `:hover` is false for
  // `Element.matches()`, so only a rule that is rewritten *and* measured can answer this.
  const hovered = `${css}\n.project-item.is-unopenable:hover { opacity: 0.3 }`;
  const { resting, interactive } = auditRow(hovered, theme, row);
  assert.equal(resting.computed.row.opacity, "1", "the row rests opaque");
  assert.equal(
    interactive.computed.row.opacity,
    "0.3",
    "the row is measured in the state the rewrite created",
  );
});
