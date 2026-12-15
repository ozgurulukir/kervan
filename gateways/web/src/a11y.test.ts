/**
 * Shape assertions for the browser surface's accessibility (#717).
 *
 * These pin the *form* of the wiring — which element owns which role, that the
 * live region is stamped on the container replies are actually written into,
 * that every surface Escape dismisses has a close handler to click. Behaviour
 * lives in `a11y.behaviour.test.ts`; that split is deliberate: shape-only tests
 * passed happily while the live region sat on an element nothing writes to.
 */
import { describe, test } from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import { stripHtmlTags } from "kervan-ipc/gateway";
import { escapeRegExp } from "./regexp.test-helper.js";

const publicFile = (name: string) =>
  fs.readFileSync(new URL(`../public/${name}`, import.meta.url), "utf8");

/**
 * Source with comments removed. Assertions about which API a file *uses* must
 * not match the comment that explains which API it avoids, and must not pass on
 * a commented-out call.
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

  test("no CJK left in anything that reaches the operator", () => {
    // index.html was not the only place: the attachment button shipped
    // `title="删除"` from app.js, which `lang="en"` now reads in an English
    // voice instead of a Chinese one.
    for (const name of ["index.html", "app.js", "reconnect.js"]) {
      const cjk =
        publicFile(name).match(/[\u4e00-\u9fff\u3040-\u30ff]+/g) ?? [];
      assert.deepEqual(cjk, [], `${name} still ships CJK: ${cjk.join(", ")}`);
    }
  });

  test("the sidebar is a labelled landmark", () => {
    const html = publicFile("index.html");
    assert.match(html, /<aside id="sidebar" aria-label="[^"]+"/);
    assert.match(html, /<main id="chat-area">/);
  });
});

describe("transcript live region (#717)", () => {
  test("the live region is stamped on the container replies are written into", () => {
    // `#messages` is `display: none` (style.css) and never receives a message:
    // `createTab` inserts a sibling `.tab-messages` per tab and every render
    // path writes into the active one. Pinning the roles to #messages made the
    // whole feature a no-op that every assertion here still passed.
    const app = code(publicFile("app.js"));
    assert.match(app, /msgEl\.className = "tab-messages";/);
    assert.match(
      app,
      /KervanA11y\?\.decorateTranscript\(msgEl\)/,
      "createTab must stamp the live region on the new container",
    );
    // #messages is the insertion anchor, and must not pretend to be a transcript.
    const anchor = elements(publicFile("index.html"), "div").find((a) =>
      /id="messages"/.test(a),
    );
    assert.ok(anchor, "the anchor must exist (createTab inserts against it)");
    assert.doesNotMatch(anchor, /role=|aria-live|tabindex/);
  });

  test("decorateTranscript sets the semantics a log region needs", () => {
    const a11y = publicFile("a11y.js");
    const decorate = a11y.slice(a11y.indexOf("function decorateTranscript"));
    const body = decorate.slice(0, decorate.indexOf("\n  }"));
    for (const attr of [
      /setAttribute\("role", "log"\)/,
      /setAttribute\("aria-live", "polite"\)/,
      // `additions` only: `text` would announce every in-place rewrite of a
      // streaming node.
      /setAttribute\("aria-relevant", "additions"\)/,
      /setAttribute\("aria-label"/,
      // A scroll container has to be keyboard-reachable to be scrollable.
      /setAttribute\("tabindex", "0"\)/,
    ]) {
      assert.match(body, attr);
    }
    assert.doesNotMatch(body, /aria-relevant", "additions text"/);
  });

  test("the live region is muted while a turn streams", () => {
    // A live region without aria-busy reads every streamed token aloud. The
    // mute hangs off the one turn-state choke point, not a timer, and resolves
    // the *active* tab's container rather than the static anchor.
    const a11y = publicFile("a11y.js");
    const setBusy = a11y.slice(a11y.indexOf("function setBusy("));
    const body = setBusy.slice(0, setBusy.indexOf("\n  }"));
    assert.match(body, /activeTranscript\(\)/);
    assert.match(body, /setAttribute\("aria-busy", "true"\)/);
    assert.match(body, /removeAttribute\("aria-busy"\)/);

    const app = code(publicFile("app.js"));
    const choke = app.slice(app.indexOf("function setBusy("));
    assert.match(
      choke.slice(0, choke.indexOf("\n}")),
      /KervanA11y\?\.setBusy\(b\)/,
      "setBusy is where the turn starts and ends",
    );
  });

  test("a consent card is announced: assertive, and unmuted before it lands", () => {
    // The mute exists to stop token-by-token narration, but a permission or
    // trust card blocks the turn until it is answered, and `aria-busy` on an
    // ancestor defers a nested alert — so a muted live region swallows the one
    // announcement the operator has to act on.
    //
    // Per-builder rather than whole-file counting: counts are order-blind and
    // association-blind (a third consent surface would break them, a call in the
    // wrong place would not).
    const app = code(publicFile("app.js"));
    const builders = [
      ["function addPermissionRequest", "permission"],
      ["function addTrustCard", "trust"],
    ] as const;
    for (const [marker, name] of builders) {
      const start = app.indexOf(marker);
      assert.ok(start > 0, `${name} card builder must exist`);
      const body = app.slice(start, start + 4000);
      const end = body.indexOf("\n}\n");
      const scope = end > 0 ? body.slice(0, end) : body;
      assert.match(
        scope,
        /div\.setAttribute\("role", "alert"\)/,
        `${name} is a live alert`,
      );
      // Unmuted *immediately* before the card lands, or `aria-busy` on the
      // ancestor defers the alert. Adjacency, not index order: a call moved
      // inside the button handler is still earlier in the text but unmutes
      // nothing when the card is inserted.
      // Background tabs render into their own transcript; only an active card
      // may unmute the page-wide live region (#764).
      assert.match(
        scope,
        /\n  if \(isActive\) window\.KervanA11y\?\.setBusy\(false\);\n  body\.appendChild\(div\);/,
        `${name} must unmute immediately before the card lands`,
      );
      // No socket means nothing to answer: the card must not claim it was sent.
      assert.match(
        scope,
        /if \(!w\) return;/,
        `${name} must bail without a socket`,
      );
      // Re-armed from the turn state, not unconditionally: the trust card
      // arrives with no turn running, so a blanket mute would never be released.
      assert.match(
        scope,
        /if \(target === tabs\.get\(activeTab\)\)\s*\n\s*window\.KervanA11y\?\.setBusy\(s3\.queryStartTime > 0\);/,
        `${name} must re-arm only while a turn is in flight, on its own tab`,
      );
    }
  });

  test("the reconnect status line announces itself", () => {
    const html = publicFile("index.html");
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
      // A file input is activated by its visible button.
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
        const stripped = stripHtmlTags(text).trim();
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
      "sidebar",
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
    // Whitespace-tolerant: prettier wraps a long entry across lines, and a
    // strict single-line pattern would silently skip that surface.
    const rows = [...table.matchAll(/surface: "([^"]+)",\s*close: "([^"]+)"/g)];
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

  test("every close control Escape clicks is bound by the app", () => {
    // Existing in the document is not the same as doing something. Escape
    // preventDefaults and stops propagation, so clicking an unbound button
    // swallows the key and closes nothing.
    const a11y = publicFile("a11y.js");
    const app = [
      "app.js",
      "toolCards.js",
      // #1160: the diff close control moved with the diff panel bundle.
      "diffPanel.js",
      // #770: the graph and mailbox close controls moved with their bundles.
      "graphVisualizer.js",
      "mailboxPanel.js",
    ]
      .map((f) => code(publicFile(f)))
      .join("\n");
    const table = a11y.slice(
      a11y.indexOf("const DISMISSABLE"),
      a11y.indexOf("];"),
    );
    const rows = [...table.matchAll(/close: "([^"]+)"/g)].map((m) => m[1]);
    assert.ok(rows.length >= 5);
    // Either the control is bound directly off `$("id")`, or its lookup is
    // assigned to a local and bound through that alias — the graph panel does
    // the latter (`btnCloseGraph = $("btn-close-graph")`).
    const boundBy = (owner: string): boolean => {
      const target = escapeRegExp(owner);
      return [
        new RegExp(`${target}\\s*\\??\\.\\s*onclick\\s*=`),
        new RegExp(`${target}\\s*\\??\\.addEventListener\\("click"`),
      ].some((re) => re.test(app));
    };
    const isBound = (id: string): boolean => {
      if (boundBy(`$("${id}")`)) return true;
      const alias = new RegExp(`(\\w+)\\s*=\\s*\\$\\("${id}"\\)`).exec(app);
      return Boolean(alias && boundBy(alias[1]));
    };
    for (const close of rows) {
      assert.ok(
        isBound(close),
        `${close} is clicked by Escape but never bound`,
      );
    }
  });

  test("an IME composition cancel is not a dismissal", () => {
    // Escape also cancels a candidate window. The search overlay is open while
    // the operator types in the sidebar, so an unguarded Escape would close the
    // results and wipe the query mid-composition.
    const a11y = code(publicFile("a11y.js"));
    const handler = a11y.slice(a11y.indexOf("function onKeydown"));
    assert.match(handler.slice(0, handler.indexOf("Escape")), /isComposing/);
  });

  test("an open modal traps Tab, and Tab can reach its controls", () => {
    const a11y = code(publicFile("a11y.js"));
    assert.match(a11y, /function trapTab\(/);
    assert.match(a11y, /event\.key !== "Tab"/);
    assert.match(a11y, /event\.shiftKey && document\.activeElement === first/);
    assert.match(a11y, /\.filter\(isVisible\)/);
    // Layout-derived predicates report "nothing focusable" under a fixed
    // ancestor or before layout, which disables the trap without a sound.
    assert.doesNotMatch(a11y, /offsetParent|getClientRects/);
    // The app hides with `.hidden` AND with inline style.display (the model
    // picker row inside this very dialog), so the predicate must know both.
    const predicate = a11y.slice(a11y.indexOf("function isVisible"));
    const body = predicate.slice(0, predicate.indexOf("\n  }"));
    assert.match(body, /classList\.contains\("hidden"\)/);
    assert.match(body, /style\.display === "none"/);
    assert.match(body, /hasAttribute\("hidden"\)/);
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

  test("only surfaces that promise aria-modal are the ones Tab is trapped in", () => {
    // aria-modal="true" says Tab does not leave the dialog. Anything promising
    // it without the trap is lying to a screen reader.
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
