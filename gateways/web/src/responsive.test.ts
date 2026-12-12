/**
 * Mobile-first layout and `auto`-theme contrast (#719, part 4 of #714).
 *
 * The contrast assertions are computed, not asserted as strings: every pair is
 * measured with the WCAG relative-luminance formula against the tokens the
 * stylesheet actually ships, so a palette tweak cannot quietly drop below the
 * line while a "text-dim is set" assertion stays green.
 *
 * Layout cannot be measured without a browser (jsdom does no layout), so the
 * layout assertions are structural: the breakpoint exists, the rules that would
 * otherwise overflow are reset inside it, and the drawer's closed state is one
 * that also removes it from the tab order.
 */
import { describe, test } from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import { escapeRegExp } from "./regexp.test-helper.js";

const read = (name: string) =>
  fs.readFileSync(new URL(`../public/${name}`, import.meta.url), "utf8");

const style = read("style.css");

/** The declaration body of the first rule whose selector matches. */
function block(css: string, selector: RegExp): string {
  const match = selector.exec(css);
  assert.ok(match, `rule not found: ${selector}`);
  const open = css.indexOf("{", match.index + match[0].length - 1);
  let depth = 0;
  for (let i = open; i < css.length; i += 1) {
    if (css[i] === "{") depth += 1;
    else if (css[i] === "}") {
      depth -= 1;
      if (depth === 0) return css.slice(open + 1, i);
    }
  }
  throw new Error(`unbalanced braces after ${selector}`);
}

/** Every `--token: #hex` pair in a block; non-hex values are skipped. */
function tokens(body: string): Record<string, string> {
  const out: Record<string, string> = {};
  for (const [, name, value] of body.matchAll(/(--[\w-]+)\s*:\s*([^;]+);/g)) {
    const hex = value.trim().match(/^#([0-9a-f]{3}|[0-9a-f]{6})$/i);
    if (hex) out[name.slice(2)] = `#${hex[1]}`;
  }
  return out;
}

const channel = (c: number) => {
  const v = c / 255;
  return v <= 0.03928 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4;
};
const luminance = (hex: string) => {
  const n =
    hex.length === 4
      ? [...hex.slice(1)].map((c) => c + c).join("")
      : hex.slice(1);
  const [r, g, b] = [0, 2, 4].map((i) => parseInt(n.slice(i, i + 2), 16));
  return 0.2126 * channel(r) + 0.7152 * channel(g) + 0.0722 * channel(b);
};
const contrast = (a: string, b: string) => {
  const [hi, lo] = [luminance(a), luminance(b)].sort((x, y) => y - x);
  return (hi + 0.05) / (lo + 0.05);
};

/**
 * Every (text token, surface) pair the stylesheet actually paints, each with the
 * selector that justifies it. Checking every token against every surface would
 * fail on pairings that never occur (a semantic colour inside a user bubble) and
 * force palette churn outside the operator's scope. The claim that matters is
 * "what is painted is legible", so the table is the claim.
 */
const PAIRS: [token: string, surface: string, why: string][] = [
  ["text", "bg", ".msg.assistant body"],
  ["text", "bg-secondary", "sidebar, tab bar"],
  ["text", "bg-msg-user", ".msg.user body"],
  ["text", "bg-tool", ".tool-call"],
  ["text", "code-bg", ".msg-body pre"],
  ["text-dim", "bg", ".stats-bar"],
  ["text-dim", "bg-secondary", ".section-title"],
  ["text-dim", "bg-msg-user", ".msg .msg-header span"],
  // The label on a saturated surface is its own pair: white on --accent is
  // 3.04:1 in the dark theme, which is why --on-accent exists.
  ["on-accent", "accent", "#btn-send, .graph-primary-btn, .scrub-btn.active"],
  ["on-accent", "red", "#btn-abort, .preview-thumb-del"],
  ["border-control", "bg", "#input, #uploadBtn, .sidebar-btn (border only)"],
  ["border-control", "bg-secondary", "#search-input, .diff-btn"],
  ["border-control", "bg-tool", "#panel-body input, #graph-urn-input"],
  ["text-dim", "bg-tool", ".tool-call .tool-body"],
  ["text-dim", "code-bg", ".msg-body pre"],
  ["text-bright", "bg", "headings"],
  ["text-bright", "bg-secondary", ".logo"],
  ["accent", "bg", "focus rings"],
  ["accent", "bg-secondary", ".logo, .tab.active, .project-item.active"],
  ["accent", "bg-msg-ai", ".msg.assistant .msg-header, .sui-tone-accent"],
  ["accent", "bg-tool", "#panel-body textarea:focus"],
  ["green", "bg-secondary", ".status .connected (sidebar)"],
  ["red", "bg-msg-ai", ".sui-card.sui-tone-error"],
  ["green", "bg-secondary", ".inspector-badge.fresh"],
  ["green", "bg-msg-ai", ".sui-card.sui-tone-ok"],
  ["green", "bg-tool", ".tool-result-ok"],
  ["red", "bg-secondary", ".status .error (sidebar)"],
  ["red", "code-bg", "pre.mermaid-error"],
  ["red", "bg-tool", ".tool-result-err, .permission-dialog button.deny"],
  ["cyan", "bg", ".stats-bar .stat-tools"],
  ["cyan", "bg-tool", ".tool-call summary"],
  ["yellow", "bg", ".stats-bar .stat-cost"],
  ["yellow", "bg-msg-ai", ".sui-card.sui-tone-warn"],
  ["yellow", "bg-tool", ".permission-dialog .perm-title"],
  ["blue", "bg", ".stats-bar .stat-tokens"],
  ["blue", "bg-msg-ai", ".sui-card.sui-tone-info"],
];

const darkRoot = tokens(block(style, /^:root\s*\{/m));
const lightRoot = {
  ...darkRoot,
  ...tokens(block(style, /:root:not\(\[data-theme\]\)\s*\{/)),
};

describe("auto-theme contrast (#719)", () => {
  for (const [mode, root] of [
    ["dark", darkRoot],
    ["light", lightRoot],
  ] as const) {
    test(`${mode}: every painted token clears 4.5:1 where it is painted`, () => {
      const failures: string[] = [];
      for (const [token, surface, why] of PAIRS) {
        const fg = root[token];
        const bg = root[surface];
        assert.ok(fg, `${mode}: --${token} must be a hex colour`);
        assert.ok(bg, `${mode}: --${surface} must be a hex colour`);
        // Non-text contrast (WCAG 1.4.11) is 3:1; a control boundary is not a
        // text pair.
        const minimum = token === "border-control" ? 3 : 4.5;
        const ratio = contrast(fg, bg);
        if (ratio < minimum) {
          failures.push(
            `--${token} on --${surface}: ${ratio.toFixed(2)}:1 ` +
              `(need ${minimum}) — ${why}`,
          );
        }
      }
      assert.deepEqual(failures, [], `below WCAG AA:\n${failures.join("\n")}`);
    });
  }

  test("the pair table is not vacuous", () => {
    // A table that only ever listed `text` would pass while `text-dim`
    // regressed, which is the token that actually failed.
    assert.ok(PAIRS.length >= 30);
    const covered = new Set(PAIRS.map(([token]) => token));
    for (const token of [
      "text",
      "text-dim",
      "accent",
      "green",
      "red",
      "cyan",
      "yellow",
      "blue",
      "on-accent",
      "border-control",
    ]) {
      assert.ok(covered.has(token), `--${token} must be covered`);
    }
  });

  test("every colour a pair cites is a token the stylesheet defines", () => {
    for (const [, surface] of PAIRS) {
      assert.ok(darkRoot[surface] || lightRoot[surface], `--${surface} exists`);
    }
  });

  test("the inverse pairs are the ones the buttons actually paint", () => {
    // `#btn-send` and `#btn-abort` put a label on a saturated background: white
    // failed there (3.00:1 and 2.77:1), so the label is a token now.
    assert.equal(darkRoot["on-accent"], "#12122a");
    assert.equal(lightRoot["on-accent"], "#ffffff");
    const app = read("style.css");
    const white = [...app.matchAll(/color: #fff\b/g)];
    assert.deepEqual(white, [], "no hard-coded white label on a token surface");
  });

  test("a control whose border is its only boundary uses --border-control", () => {
    // #1083: the composer's boundary moved from the textarea to the pill
    // that floats it — #composer-pill is now the control whose border is
    // its only boundary, and #input inside it carries no border at all.
    for (const selector of [
      "#composer-pill",
      "#uploadBtn",
      ".sidebar-btn",
      "#search-input",
    ]) {
      const rule = new RegExp(`${escapeRegExp(selector)}\\s*\\{([^}]*)\\}`);
      const body = rule.exec(style)?.[1] ?? "";
      assert.match(body, /border: 1px solid var\(--border-control\)/, selector);
    }
    const inputRule = new RegExp(`${escapeRegExp("#input")}\\s*\\{([^}]*)\\}`);
    assert.doesNotMatch(
      inputRule.exec(style)?.[1] ?? "",
      /border:\s*1px/,
      "#input carries no 1px border of its own — the pill is the boundary",
    );
  });

  test("the retuned tokens are the measured ones, not a guess", () => {
    // Pinned so a palette edit has to re-run the numbers above.
    assert.equal(darkRoot["text-dim"], "#9aa0a8");
    assert.equal(lightRoot["text-dim"], "#626267");
    assert.equal(lightRoot["green"], "#177f44");
  });

  test("the themes left out of scope are named, and the debt is recorded", () => {
    // The operator scoped contrast work to `auto`. Three primitive themes are
    // light, and their semantic colours measure below AA (gruvbox-light
    // --green is 2.73:1 on its own --bg) — so the debt has to be written down
    // rather than implied by a comment.
    const light = ["catppuccin-latte", "tokyo-night-day", "gruvbox-light"];
    for (const theme of light) {
      assert.ok(
        style.includes(`[data-theme="${theme}"]`),
        `${theme} must still exist`,
      );
    }
    const docs = fs.readFileSync(
      new URL("../../../docs/INTERNALS.md", import.meta.url),
      "utf8",
    );
    for (const theme of light) {
      assert.ok(docs.includes(theme), `INTERNALS must name ${theme}`);
    }
  });
});

describe("mobile-first layout (#719)", () => {
  const narrow = block(style, /@media \(max-width: 52rem\) \{/);

  test("there is a width breakpoint, and exactly one", () => {
    const widthQueries = [...style.matchAll(/@media[^{]*\((?:max|min)-width/g)];
    assert.equal(
      widthQueries.length,
      1,
      "one breakpoint, or the rules drift apart",
    );
    assert.match(style, /@media \(max-width: 52rem\)/);
  });

  test("the sidebar's rail fallback is hidden wide, shown narrow (#1085)", () => {
    // The element carries both classes. `.sidebar-section` sets `display:
    // flex` at the same specificity, later in the file, so a single-class
    // hide loses by source order — which is how the TOOLS section came to
    // duplicate the rail on wide screens. Both sides must stay compound and
    // no single-class rule may return.
    const compound = /\.sidebar-section\.rail-tools-fallback\s*\{([^}]*)\}/g;
    const rules = [...style.matchAll(compound)];
    assert.equal(
      rules.length,
      2,
      "exactly one rule per side of the breakpoint",
    );
    const breakpoint = style.indexOf("@media (max-width: 52rem)");
    const sideOf = (i: number) =>
      (rules[i].index ?? 0) < breakpoint ? "wide" : "narrow";
    assert.match(rules[0][1], /display:\s*none/, `${sideOf(0)} hides`);
    assert.match(rules[1][1], /display:\s*flex/, `${sideOf(1)} shows`);
    assert.equal(sideOf(0), "wide");
    assert.equal(sideOf(1), "narrow");
    // Nothing may outrank the compound hide. Walk every rule whose subject
    // (rightmost compound) is one of the element's classes and carries a
    // `display`: only the base rule and the two compounds may do that. This
    // rejects the shapes a regex for one spelling misses — an id-prefixed
    // ancestor (`#sidebar > .sidebar-section`), a descendant or selector
    // list, a pseudo-class (`.rail-tools-fallback:not(.zzz)`) — each of
    // which would beat or tie-and-follow the hide while the count above
    // stayed green.
    const css = style.replace(/\/\*[\s\S]*?\*\//g, "");
    for (const [, selector, body] of css.matchAll(/([^{}]+)\{([^{}]*)\}/g)) {
      if (!/display\s*:/.test(body)) continue;
      for (const single of selector.split(",")) {
        const subject =
          single
            .trim()
            .split(/[\s>+~]+/)
            .filter(Boolean)
            .pop() ?? "";
        if (
          !subject.includes(".sidebar-section") &&
          !subject.includes(".rail-tools-fallback")
        ) {
          continue;
        }
        const trimmed = single.trim();
        assert.ok(
          trimmed === ".sidebar-section" ||
            trimmed === ".sidebar-section.rail-tools-fallback",
          `only the base and compound selectors may set display here, got ${trimmed}`,
        );
        assert.doesNotMatch(
          body,
          /display\s*:[^;]*!important/,
          "!important display outranks the hide",
        );
      }
    }
    // Right by order as well as by specificity.
    const baseRule = style.indexOf(".sidebar-section {");
    const hideRule = style.indexOf(".sidebar-section.rail-tools-fallback");
    assert.ok(
      baseRule > 0 && hideRule > baseRule,
      "the hide follows the .sidebar-section rule it overrides",
    );
  });

  test("the viewport is dynamic, with a static fallback", () => {
    // 100vh is the *largest* viewport on a phone: the last transcript line hides
    // behind the browser chrome until the user scrolls.
    assert.match(style, /height: 100dvh/);
    const vh = style.indexOf("height: 100vh");
    const dvh = style.indexOf("height: 100dvh");
    assert.ok(vh > 0 && dvh > vh, "100vh must come first as the fallback");
  });

  test("the side panels stop being wider than the screen", () => {
    // `min-width: 320px/360px` on a 390px phone is a panel wider than the
    // viewport, and `body { overflow: hidden }` then clips what does not fit.
    assert.match(
      narrow,
      /#diff-panel,\s*#graph-panel,\s*#mailbox-panel \{\s*width: 100%;\s*min-width: 0;/,
    );
    // The percentages they replace are still the desktop layout.
    assert.match(style, /#diff-panel \{[^}]*width: 45%/s);
    assert.match(style, /#graph-panel \{[^}]*width: 50%/s);
    assert.match(style, /#mailbox-panel \{[^}]*width: 50%/s);
  });

  test("the sidebar becomes a drawer that is out of the tab order when closed", () => {
    assert.match(
      narrow,
      /#sidebar \{[\s\S]*?transform: translateX\(-100%\)[\s\S]*?\}/,
    );
    // `visibility` is the part that also removes it from the tab order and from
    // a screen reader; a bare transform leaves a closed drawer focusable.
    assert.match(narrow, /#sidebar \{[\s\S]*?visibility: hidden/);
    assert.match(narrow, /#sidebar\.drawer-open \{[^}]*transform: none/);
    assert.match(narrow, /#sidebar\.drawer-open \{[^}]*visibility: visible/);
    assert.match(narrow, /#sidebar-backdrop \{[^}]*position: fixed/);
  });

  test("the park's Retry is reachable in the transcript when the drawer is shut (#782)", () => {
    // The status-bar twin lives inside the drawer, which is `visibility:hidden`
    // when closed, so it cannot be focused or tapped on a phone. The row button
    // must be hidden on desktop (one control per layout) and shown here.
    assert.match(
      style,
      /\.msg-retry \{[^}]*display: none/,
      "the transcript button is hidden above the breakpoint",
    );
    assert.match(
      narrow,
      /\.msg-retry \{[^}]*display: inline-flex/,
      "and shown below it, where the status bar is unreachable",
    );
  });

  test("controls grow to a thumb-sized target, and every selector resolves", () => {
    assert.match(narrow, /min-height: 44px/);
    // Structural, not textual: the list is a multi-selector group, so a
    // `doesNotMatch(/\.preview-thumb-del \{/)` would still pass with the badge
    // re-added to it. The badge grows a `::after` target instead, because
    // stretching an 18px disc to `min-height: 44px` paints an 18x44 ellipse.
    const targetGroup = narrow.slice(
      narrow.indexOf(".sidebar-btn,\n  .jump-latest,"),
      narrow.indexOf("min-height: 44px", narrow.indexOf(".sidebar-btn,")),
    );
    assert.ok(targetGroup.length > 0, "the 44px selector group must exist");
    assert.doesNotMatch(
      targetGroup,
      /\.preview-thumb-del/,
      "the badge must not be stretched to 44px",
    );
    // A selector in this list that matches nothing is dead CSS protecting
    // nothing: `.panel-close` did not exist, and `#panel-close` did.
    const html = read("index.html");
    const app = read("app.js");
    const corpus = html + app;
    for (const control of [
      "#btn-send",
      "#btn-abort",
      "#uploadBtn",
      "#docUploadBtn",
      "#panel-close",
      "#btn-close-inspector",
      ".sidebar-btn",
      ".tab-close",
    ]) {
      assert.ok(
        narrow.includes(control),
        `${control} must be in the touch-target set`,
      );
      const name = control.slice(1);
      const found = control.startsWith("#")
        ? corpus.includes(`id="${name}"`)
        : corpus.includes(`"${name}"`);
      assert.ok(found, `${control} matches nothing in index.html or app.js`);
    }
  });

  test("the 16px rule outranks the 12px rules it has to beat", () => {
    // `#panel-body textarea` and `input#graph-urn-input` are 12px and are more
    // specific than a bare `textarea`, so a naive list loses the cascade and iOS
    // zooms the page anyway.
    const sizeGroup = narrow.slice(
      narrow.indexOf("#input,"),
      narrow.indexOf("font-size: 16px", narrow.indexOf("#input,")),
    );
    assert.ok(sizeGroup.includes("16px") === false, "slice ends at the rule");
    // Membership, not "the string appears somewhere in the block": these come
    // from comments that name the selectors, so a loose match passes with the
    // selector deleted. Anchored to a line that holds only the selector.
    const declared = (selector: string) =>
      new RegExp(
        `^\\s*${selector.replace(/[.*+?^${}()|[\]\\]/g, "\\$&")}[,\\s]*(\\{)?\\s*$`,
        "m",
      );
    for (const selector of [
      "#input",
      "#search-input",
      "select",
      "textarea",
      "#panel-body input",
      "#panel-body textarea",
      "input#graph-urn-input",
      "#theme-picker",
      ".sui-input",
      ".sui-feed-search",
      ".sui-feed-kind",
    ]) {
      assert.match(sizeGroup, declared(selector), `${selector} is not 16px`);
    }
    // `input#graph-team-id-input` was a third restatement: the element is in no
    // HTML and no JS, so it styled nothing (wire-or-remove, arm 1).
    assert.doesNotMatch(style, /graph-team-id-input/);
    // The sizes the group has to beat, each from its own theme-independent rule.
    assert.match(style, /\.sui-input \{[^}]*font-size: 0\.95em/);
    assert.match(style, /\.sui-feed-search \{[^}]*font-size: 0\.72em/);
    assert.match(style, /#theme-picker \{[^}]*font-size: 12px/);
    // `smartui.js` renders each of those as an input or select.
    const smartui = read("smartui.js");
    assert.match(smartui, /el\("input", "sui-feed-search"\)/);
    assert.match(smartui, /el\("select", "sui-feed-kind"\)/);
    assert.match(smartui, /el\("input", "sui-input"\)/);
  });

  test("the tab strip owns the band its floating button paints in", () => {
    // The toggle is 44px at top:6px left:6px, so a strip that is only as tall as
    // its tabs lets the button hang over the transcript; and `:empty` would
    // remove the strip entirely.
    assert.match(narrow, /#tab-bar \{[\s\S]*?padding-left: 52px/);
    assert.match(narrow, /#tab-bar \{[\s\S]*?min-height: 52px/);
    assert.match(narrow, /#tab-bar:empty \{\s*display: flex;/);
    assert.match(style, /#tab-bar:empty \{\s*display: none;/);
    // The ✕ hit area cannot be a pseudo-element: `overflow-x: auto` on the strip
    // also makes overflow-y auto, clipping the vertical half of it.
    assert.match(style, /#tab-bar \{[^}]*overflow-x: auto/);
    assert.match(narrow, /\.tab-close \{[^}]*min-width: 44px/);
    assert.doesNotMatch(narrow, /\.tab-close::after/);
  });

  test("the thumbnail delete badge grows its target, not its shape", () => {
    // Stretching an 18px circle to `min-height: 44px` paints an ellipse over a
    // 64px thumbnail; the pseudo-element grows the hit area instead.
    // 33x44, and it starts at the wrap's top edge: a symmetric box would reach
    // past the neighbouring thumbnail's left edge (6px row gap), and upward
    // growth lands on the thumbnail of the row above.
    assert.match(
      narrow,
      /\.preview-thumb-del::after \{[\s\S]*?inset: 4px -2px -30px -13px/,
    );
    // `app.js` reuses the badge for document chips, which had no rule at all, so
    // the absolute badge anchored to an arbitrary ancestor. The rule belongs to
    // the base sheet: scoped to the media query it pinned the badge to the
    // viewport's top-right corner on every desktop width.
    // Everything below is a base-sheet property, so it is asserted against the
    // sheet *above* the breakpoint: `style` alone would go green if the rule were
    // moved into the media query, which is exactly the round-5 bug.
    const breakpoint = style.indexOf("@media (max-width: 52rem)");
    // Without the sentinel a renamed marker makes `slice(0, -1)` the whole sheet
    // and every `base` assertion passes trivially — the round-5 bug class.
    assert.ok(breakpoint > 0, "the width-breakpoint marker must be findable");
    const base = style.slice(0, breakpoint);
    assert.match(base, /\.preview-doc-wrap \{[^}]*position: relative;/);
    assert.match(base, /\.preview-doc-wrap \{[^}]*padding-right: 22px/);
    // `display` here is a style rule, not a layout claim: a flex item blockifies,
    // so `inline-flex` would compute the same. `align-items` is the load-bearing
    // half; `center` keeps the filename on the ✕'s line inside a 44px narrow chip.
    assert.match(base, /\.preview-doc-wrap \{[^}]*align-items: center/);
    assert.match(narrow, /\.preview-doc-wrap \{[^}]*padding-right: 33px/);
    // The chip is a flex row in the base sheet; the breakpoint only sizes it.
    assert.match(base, /\.preview-doc-wrap \{[^}]*display: flex/);
    assert.doesNotMatch(
      narrow,
      /\.preview-doc-wrap \{[^}]*(display|align-items):/,
    );
    // And this is what makes a long filename truncate instead of overflow.
    assert.match(base, /\.preview-doc-info \{[^}]*overflow: hidden/);
    assert.match(base, /\.preview-doc-info \{[^}]*white-space: nowrap/);
    assert.match(base, /\.preview-doc-info \{[^}]*text-overflow: ellipsis/);
    assert.match(base, /\.doc-preview \{[^}]*display: none/);
    // `app.js` sets only `display` on `#docPreview` inline, so without a rule
    // two long filenames shrink and overflow the composer.
    assert.match(base, /\.doc-preview \{[^}]*flex-wrap: wrap/);
    assert.match(base, /\.doc-preview \{[^}]*gap: 6px/);
    // `#docInput` is `multiple` and the queue is uncapped: fourteen chips at 44px
    // would push the composer out of a `body { overflow: hidden }` column with no
    // way to scroll to it, so on a phone the strip scrolls itself.
    assert.match(narrow, /\.doc-preview \{[^}]*max-height: 30dvh/);
    assert.match(narrow, /\.doc-preview \{[^}]*overflow-y: auto/);
    assert.doesNotMatch(
      narrow,
      /\.preview-doc-wrap \{[^}]*position: relative;/,
    );
    // And on a phone the chip is tall enough to hold the 44px target.
    assert.match(narrow, /\.preview-doc-wrap \{[^}]*min-height: 44px/);
    // The tone chips share the feed row, so they get the same floor.
    assert.match(narrow, /\.sui-feed-tone \{[^}]*min-height: 44px/);
    assert.match(read("attachments.js"), /className = "preview-doc-wrap"/);
    // The strip becomes a scroll region on a phone, so it needs a name.
    assert.match(
      read("index.html"),
      /id="docPreview"[\s\S]*?role="group"[\s\S]*?aria-label="Attached documents"/,
    );
    assert.match(
      read("attachments.js"),
      /del\.className = "preview-thumb-del"/,
    );
    assert.doesNotMatch(narrow, /\.preview-thumb-del \{[^}]*min-height/);
    assert.match(style, /\.preview-thumb-del \{[^}]*position: absolute/);
    assert.match(style, /\.preview-thumb-wrap \{[^}]*position: relative/);
  });

  test("the drawer button is hidden above the breakpoint", () => {
    assert.match(style, /\.narrow-only \{\s*display: none;/);
    assert.match(
      narrow,
      /#chat-area > \.narrow-only \{[\s\S]*?display: inline-flex/,
    );
  });
});

describe("drawer wiring (#719)", () => {
  const html = read("index.html");
  const app = read("app.js");
  const a11y = read("a11y.js");

  test("the toggle names the element it controls and its state", () => {
    const tag =
      /<button[\s\S]*?id="btn-sidebar"[\s\S]*?>/.exec(html)?.[0] ?? "";
    assert.match(tag, /aria-controls="sidebar"/);
    assert.match(tag, /aria-expanded="false"/);
    assert.match(tag, /aria-label="[^"]+"/);
    assert.match(tag, /class="narrow-only"/);
  });

  test("one function owns the drawer state", () => {
    assert.match(app, /function setSidebarOpen\(open\)/);
    // aria-expanded is set in exactly one place, so it cannot disagree with the
    // class that actually shows the drawer.
    const occurrences = app.match(/setAttribute\("aria-expanded"/g) ?? [];
    assert.equal(occurrences.length, 1);
    assert.match(app, /setSidebarOpen\(!.*drawer-open/);
    assert.match(
      app,
      /sidebar-backdrop"\)\?\.addEventListener\("click", \(\) => setSidebarOpen\(false\)\)/,
    );
  });

  test("choosing a tab dismisses the drawer", () => {
    // Otherwise the drawer covers the transcript it just opened.
    const activate = app.slice(app.indexOf("function activateTab("));
    assert.match(
      activate.slice(0, activate.indexOf("\n}")),
      /setSidebarOpen\(false\)/,
    );
  });

  test("the dismissal order follows the paint order", () => {
    // The table is "topmost first". The dialog is z-index 100 and the drawer 60,
    // so a drawer listed first would swallow Escape while the dialog is open —
    // and `openModal()` would read the drawer's `modal: false` and stop trapping
    // Tab inside a `role="dialog" aria-modal="true"`.
    const order = [
      ...a11y
        .slice(a11y.indexOf("const DISMISSABLE"), a11y.indexOf("];"))
        .matchAll(/surface: "([^"]+)"/g),
    ].map((m) => m[1]);
    assert.ok(order.length >= 6, `expected the table, got ${order.length}`);
    const at = (id: string) => order.indexOf(id);
    assert.ok(at("panel-overlay") < at("sidebar"), "dialog above drawer");
    assert.ok(at("sidebar") < at("search-overlay"), "drawer above z-10 search");
    // z-index 20: the graph node inspector covers the z-10 panels, not vice versa.
    assert.ok(
      at("sidebar") < at("graph-inspector-drawer"),
      "drawer above z-20 inspector",
    );
    assert.ok(
      at("graph-inspector-drawer") < at("search-overlay"),
      "inspector above z-10 panels",
    );
    assert.equal(at("panel-overlay"), 0);
  });

  test("hiding the graph panel also hides the inspector nested inside it", () => {
    // A z-20 child inside a z-10 surface: if the panel goes but the drawer stays
    // un-hidden, `DISMISSABLE` holds an invisible surface and Escape spends
    // itself clicking a control nobody can see.
    // #770: the graph panel's handlers moved with its bundle.
    const app = read("app.js") + "\n" + read("graphVisualizer.js");
    for (const handler of ["btnGraph.onclick", "btnCloseGraph.onclick"]) {
      const at = app.indexOf(handler);
      assert.ok(at > 0, `${handler} must exist`);
      const body = app.slice(at, app.indexOf("\n  };", at));
      assert.match(
        body,
        /inspectorDrawer\.classList\.add\("hidden"\)/,
        `${handler} must hide the nested inspector`,
      );
      if (handler === "btnGraph.onclick") {
        // Toggling the panel *open* must not clear the inspector: the guard is
        // the semantic, and an unguarded call would still pass the line above.
        assert.match(
          body,
          /if \(isHidden\) inspectorDrawer\.classList\.add\("hidden"\)/,
        );
      }
    }
    // And the two surfaces it names are the ones the table dismisses.
    assert.match(
      a11y,
      /surface: "graph-inspector-drawer",\s*close: "btn-close-inspector"/,
    );
    assert.match(a11y, /surface: "graph-panel",\s*close: "btn-close-graph"/);
  });

  test("Escape closes the drawer through the same toggle", () => {
    // Reuses the a11y table from #717 rather than adding a second Escape path;
    // `openClass` is what makes a class-toggled surface visible to it.
    assert.match(
      a11y,
      /surface: "sidebar",\s*close: "btn-sidebar",\s*modal: false,\s*openClass: "drawer-open"/,
    );
    assert.match(
      a11y,
      /entry\.openClass\s*\?\s*el\.classList\.contains\(entry\.openClass\)/,
    );
  });
});
