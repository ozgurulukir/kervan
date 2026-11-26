/**
 * Accessibility invariants for the browser surface (#717).
 *
 * These are audits, not decorations: each one fails on the specific regression
 * that motivated it. The expensive ones (accessible-name coverage, CJK
 * leftovers, invisible focus) are cheap heuristics over the markup, which is
 * enough because the markup is hand-written and small — but each carries a
 * comment saying what it cannot see, so nobody mistakes it for a full audit.
 */
import { describe, test } from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";

const publicFile = (name: string) =>
  fs.readFileSync(new URL(`../public/${name}`, import.meta.url), "utf8");

/**
 * Source with comments removed. Assertions about which API a file *uses* must
 * not match the comment that explains which API it avoids.
 */
const code = (src: string): string =>
  src.replace(/\/\*[\s\S]*?\*\//g, "").replace(/^\s*\/\/.*$/gm, "");

/** Every element of `tag` with its attribute string, in document order. */
const elements = (html: string, tag: string): string[] =>
  [...html.matchAll(new RegExp(`<${tag}\\b([^>]*)>`, "gi"))].map((m) => m[1]);

/**
 * An accessible name for a control, in the precedence the spec uses: aria-label,
 * aria-labelledby, a `title` fallback, or visible text. A `placeholder` is NOT
 * an accessible name — that is the mistake this catches.
 */
const hasAccessibleName = (attrs: string, text: string): boolean =>
  /aria-label\s*=/.test(attrs) ||
  /aria-labelledby\s*=/.test(attrs) ||
  /\btitle\s*=/.test(attrs) ||
  text.trim().length > 0;

describe("document language and landmarks (#717)", () => {
  test("the document declares the language it is written in", () => {
    const html = publicFile("index.html");
    // The interface is English; it claimed zh-CN, so a screen reader picked a
    // Chinese voice for English text.
    assert.match(html, /<html lang="en">/);
  });

  test("no CJK leftovers in the entry document", () => {
    const html = publicFile("index.html");
    const cjk = html.match(/[\u4e00-\u9fff\u3040-\u30ff]+/g) ?? [];
    assert.deepEqual(
      cjk,
      [],
      `untranslated CJK text reaches the operator: ${cjk.join(", ")}`,
    );
  });

  test("the sidebar is a labelled landmark", () => {
    const html = publicFile("index.html");
    assert.match(html, /<aside id="sidebar" aria-label="[^"]+"/);
    assert.match(html, /<main id="chat-area">/);
  });
});

describe("transcript live region (#717)", () => {
  const html = publicFile("index.html");

  test("the transcript is a polite log", () => {
    const tag = elements(html, "div").find((a) => /id="messages"/.test(a));
    assert.ok(tag, "the transcript container must exist");
    assert.match(tag, /role="log"/);
    assert.match(tag, /aria-live="polite"/);
    assert.match(tag, /aria-label="[^"]+"/);
    // Keyboard users must be able to scroll the transcript they are reading.
    assert.match(tag, /tabindex="0"/);
  });

  test("the live region is muted while a turn streams", () => {
    // A live region without aria-busy reads every streamed token aloud. The
    // mute must be wired to the one turn-state choke point, not to a timer.
    const a11y = publicFile("a11y.js");
    assert.match(a11y, /setAttribute\("aria-busy", "true"\)/);
    assert.match(a11y, /removeAttribute\("aria-busy"\)/);
    const app = publicFile("app.js");
    const setBusy = app.slice(app.indexOf("function setBusy("));
    const body = setBusy.slice(0, setBusy.indexOf("\n}"));
    assert.match(
      body,
      /KervanA11y\?\.setBusy\(b\)/,
      "setBusy is where the turn starts and ends",
    );
  });

  test("the reconnect status line announces itself", () => {
    assert.match(html, /id="status-text"[^>]*role="status"/);
    assert.match(html, /id="status-text"[^>]*aria-live="polite"/);
  });
});

describe("control names (#717)", () => {
  test("every input, textarea and select has an accessible name", () => {
    const html = publicFile("index.html");
    const fields = [
      ...elements(html, "input"),
      ...elements(html, "textarea"),
      ...elements(html, "select"),
    ];
    const unnamed = fields.filter((attrs) => {
      // Hidden inputs carry no user-facing control.
      if (/type="hidden"/.test(attrs)) return false;
      // A file input is activated by its visible button; label it too, but do
      // not fail the file input itself (it is `hidden`).
      if (/\bhidden\b/.test(attrs)) return false;
      return !hasAccessibleName(attrs, "");
    });
    assert.deepEqual(unnamed, [], "every field needs aria-label or a label");
  });

  test("every icon-only button has an accessible name", () => {
    const html = publicFile("index.html");
    // Heuristic limit: it cannot tell whether an emoji is a name; it checks that
    // a button whose text is only a symbol also carries an explicit label.
    const buttons = [
      ...html.matchAll(/<button\b([^>]*)>([\s\S]*?)<\/button>/gi),
    ];
    const unnamed = buttons
      .filter(([, attrs, text]) => {
        const stripped = text.replace(/<[^>]+>/g, "").trim();
        const symbolic = /^[\p{Emoji}\p{S}\s]+$/u.test(stripped);
        if (!symbolic) return false;
        return !hasAccessibleName(attrs, "");
      })
      .map(([, attrs]) => attrs.trim().slice(0, 60));
    assert.deepEqual(unnamed, [], "icon-only buttons need aria-label");
  });
});

describe("keyboard access (#717)", () => {
  test("Escape dismisses overlays and focus is returned", () => {
    const a11y = publicFile("a11y.js");
    assert.match(a11y, /"Escape"/);
    // Closing by clicking the surface's own control keeps one close path.
    assert.match(a11y, /close\.click\(\)/);
    assert.match(a11y, /function returnFocus\(/);
    for (const surface of [
      "panel-overlay",
      "search-overlay",
      "diff-panel",
      "graph-panel",
      "mailbox-panel",
    ]) {
      assert.ok(
        a11y.includes(`"${surface}"`),
        `${surface} must be dismissable from the keyboard`,
      );
    }
  });

  test("every surface named for Escape exists, with the close control it clicks", () => {
    // A surface wired to an id that is not in the document is a dead keyboard
    // path that no source-text assertion can see (#716 round 1, twice over).
    const a11y = publicFile("a11y.js");
    const html = publicFile("index.html");
    const table = a11y.slice(
      a11y.indexOf("const DISMISSABLE"),
      a11y.indexOf("];"),
    );
    const rows = [...table.matchAll(/surface: "([^"]+)", close: "([^"]+)"/g)];
    assert.ok(
      rows.length >= 5,
      `expected the dismissable table, got ${rows.length}`,
    );
    for (const [, surface, close] of rows) {
      assert.ok(
        html.includes(`id="${surface}"`),
        `${surface} is not in index.html`,
      );
      assert.ok(
        html.includes(`id="${close}"`),
        `${close} (Escape target for ${surface}) is not in index.html`,
      );
    }
  });

  test("an open modal traps Tab, and Tab can reach its controls", () => {
    const a11y = publicFile("a11y.js");
    assert.match(a11y, /function trapTab\(/);
    assert.match(a11y, /event\.key !== "Tab"/);
    assert.match(a11y, /event\.shiftKey && document\.activeElement === first/);
    // `offsetParent` is null under a position:fixed ancestor, so a trap keyed on
    // it silently matches nothing inside `#panel-overlay`.
    assert.match(a11y, /!el\.closest\("\.hidden"\)/);
    // Layout-derived predicates report "nothing focusable" under a fixed
    // ancestor or before layout, which disables the trap without a sound.
    assert.doesNotMatch(code(a11y), /offsetParent|getClientRects/);
  });

  test("the surfaces claiming aria-modal are the ones Tab is trapped in", () => {
    // aria-modal="true" is a promise that the rest of the page is inert.
    const a11y = publicFile("a11y.js");
    const html = publicFile("index.html");
    const modals = [
      ...html.matchAll(/id="([^"]+)"[^>]*aria-modal="true"/g),
    ].map((m) => m[1]);
    assert.ok(modals.length > 0, "the modal surfaces should still be modals");
    for (const id of modals) {
      assert.match(
        a11y,
        new RegExp(`surface: "${id}", close: "[^"]+", modal: true`),
        `${id} promises aria-modal but nothing traps Tab in it`,
      );
    }
  });

  test("the modals declare themselves as such", () => {
    const html = publicFile("index.html");
    const tag = elements(html, "div").find((a) => /id="panel-overlay"/.test(a));
    assert.ok(tag, "panel-overlay must exist");
    assert.match(tag, /role="dialog"/);
    assert.match(tag, /aria-modal="true"/);
    // The panel's name comes from its own title element.
    assert.match(tag, /aria-labelledby="panel-title"/);
  });

  test("the search overlay is not dressed up as a modal", () => {
    // Search is typed in the sidebar, so trapping Tab in the results would pull
    // the caret out of the input mid-query. It is a labelled region, not a
    // dialog, and it dismisses through its own close control.
    const html = publicFile("index.html");
    const tag = elements(html, "div").find((a) =>
      /id="search-overlay"/.test(a),
    );
    assert.ok(tag, "search-overlay must exist");
    assert.match(tag, /role="region"/);
    assert.doesNotMatch(tag, /aria-modal/);
    assert.match(tag, /aria-label="[^"]+"/);
  });

  test("keyboard focus is visible", () => {
    const css = publicFile("style.css");
    assert.match(css, /:focus-visible\s*\{/);
    // The nine `outline: none` rules stay, so the ring has to win on purpose.
    assert.match(css, /:focus-visible\s*\{[^}]*outline:[^;]*!important/);
    const suppressions = css.match(/outline:\s*none/g) ?? [];
    assert.ok(
      suppressions.length > 0,
      "if these are gone, the !important above can be dropped",
    );
  });

  test("the a11y module loads before the script that calls into it", () => {
    const html = publicFile("index.html");
    const a11yAt = html.indexOf('src="a11y.js"');
    assert.ok(a11yAt > 0, "index.html must load a11y.js");
    assert.ok(a11yAt < html.indexOf('src="app.js"'));
  });
});
