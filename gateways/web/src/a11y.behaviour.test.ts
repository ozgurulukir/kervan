/**
 * Behaviour of `public/a11y.js` against the real `index.html` (#717).
 *
 * The source-text assertions in `a11y.test.ts` pin the *shape* of the module;
 * these run it. That distinction is not academic: a keyboard module wired to an
 * id that is not in the document, or a focus trap keyed on a layout value that
 * is null inside a fixed-position overlay, passes every text assertion and does
 * nothing in a browser.
 *
 * `index.html` is loaded with `runScripts: "outside-only"`, so the page's own
 * `<script>` tags do NOT execute — `app.js` needs a live WebSocket and would
 * take the whole document down. `a11y.js` is injected into that document with
 * `window.eval`, which is exactly how the page's `<script src>` would run it,
 * minus the network.
 */
import { describe, test } from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import { JSDOM } from "jsdom";

const read = (name: string) =>
  fs.readFileSync(new URL(`../public/${name}`, import.meta.url), "utf8");

/** The real document with `a11y.js` executed in it. */
function page() {
  const dom = new JSDOM(read("index.html"), {
    runScripts: "outside-only",
    url: "http://127.0.0.1:8099/",
  });
  dom.window.eval(read("a11y.js"));
  const { window } = dom;
  const $ = (id: string) => window.document.getElementById(id);
  /** Click spy on a control the app owns; a11y.js must route through it. */
  const spy = (id: string) => {
    const seen = { clicks: 0 };
    $(id)!.addEventListener("click", () => {
      seen.clicks += 1;
    });
    return seen;
  };
  const show = (id: string) => $(id)!.classList.remove("hidden");
  const hide = (id: string) => $(id)!.classList.add("hidden");
  const press = (key: string, init: KeyboardEventInit = {}) => {
    const event = new window.KeyboardEvent("keydown", {
      key,
      bubbles: true,
      cancelable: true,
      ...init,
    });
    (window.document.activeElement ?? window.document.body).dispatchEvent(
      event,
    );
    return event;
  };
  return { dom, window, $, spy, show, hide, press };
}

describe("Escape dismisses the surface the app opened (#717)", () => {
  test("the open panel is closed through its own close control", () => {
    const { $, spy, show, press } = page();
    const close = spy("panel-close");
    show("panel-overlay");

    const event = press("Escape");

    assert.equal(close.clicks, 1, "Escape must click #panel-close");
    assert.ok(event.defaultPrevented, "handled Escape must not also reach app");
    // The stub close control does not hide anything, so the surface is still
    // open here on purpose: this asserts the *route*, not the side effect.
    assert.ok($("panel-overlay"));
  });

  test("the close control, not the class list, is the escape hatch", () => {
    // `btn-close-graph` also leaves full-width mode; hiding by class would leave
    // the graph panel stretched behind a closed panel.
    const { spy, show, press } = page();
    const close = spy("btn-close-graph");
    show("graph-panel");
    press("Escape");
    assert.equal(close.clicks, 1);
  });

  test("one press dismisses one surface, outermost first", () => {
    const { spy, show, press } = page();
    const panel = spy("panel-close");
    const graph = spy("btn-close-graph");
    show("panel-overlay");
    show("graph-panel");

    press("Escape");

    assert.equal(panel.clicks, 1, "the modal is on top");
    assert.equal(graph.clicks, 0, "the panel behind it stays open");
  });

  test("with nothing open Escape is left alone", () => {
    const { spy, press } = page();
    const panel = spy("panel-close");
    const event = press("Escape");
    assert.equal(panel.clicks, 0);
    assert.equal(event.defaultPrevented, false);
  });
});

describe("focus is not stranded (#717)", () => {
  test("Escape returns focus to the composer", () => {
    const { window, $, show, press } = page();
    show("diff-panel");
    $("btn-close-diff")!.focus();
    assert.equal(window.document.activeElement, $("btn-close-diff"));

    press("Escape");

    assert.equal(
      window.document.activeElement,
      $("input"),
      "a hidden panel must not keep focus",
    );
  });

  test("Tab stays inside the open modal", () => {
    const { window, $, show, press } = page();
    show("panel-overlay");
    // `#panel-body` is filled at runtime (openPanel), so the static document has
    // one control in the dialog and the wrap needs two more.
    const body = $("panel-body")!;
    body.innerHTML =
      '<button id="act-a">A</button><button id="act-b">B</button>';
    const stops = [
      ...$("panel-overlay")!.querySelectorAll(
        'button:not([disabled]), input:not([disabled]), a[href], [tabindex]:not([tabindex="-1"])',
      ),
    ].filter((el) => !el.closest(".hidden"));
    assert.equal(stops.length, 3, "close + two injected actions");
    const first = stops[0] as HTMLElement;
    const last = stops[stops.length - 1] as HTMLElement;

    last.focus();
    const forward = press("Tab");
    assert.ok(forward.defaultPrevented, "Tab at the last stop wraps");
    assert.equal(window.document.activeElement, first);

    const back = press("Tab", { shiftKey: true });
    assert.ok(back.defaultPrevented, "Shift+Tab at the first stop wraps");
    assert.equal(window.document.activeElement, last);
  });

  test("Tab from outside the modal is caught, not dropped", () => {
    const { window, $, show, press } = page();
    show("panel-overlay");
    $("input")!.focus();

    const event = press("Tab");

    assert.ok(event.defaultPrevented);
    assert.ok(
      $("panel-overlay")!.contains(window.document.activeElement),
      "focus must land inside the dialog",
    );
  });

  test("Tab is untouched when no modal is open", () => {
    const { $, press } = page();
    $("input")!.focus();
    const event = press("Tab");
    assert.equal(event.defaultPrevented, false);
  });
});

describe("the transcript is announced, not narrated (#717)", () => {
  test("aria-busy follows the turn", () => {
    const { window, $ } = page();
    const transcript = $("messages")!;
    const a11y = (
      window as unknown as {
        KervanA11y: { setBusy: (busy: boolean) => void };
      }
    ).KervanA11y;

    a11y.setBusy(true);
    assert.equal(transcript.getAttribute("aria-busy"), "true");

    a11y.setBusy(false);
    assert.equal(transcript.hasAttribute("aria-busy"), false);
  });

  test("a reply is not announced while it streams", () => {
    const { window, $ } = page();
    const transcript = $("messages")!;
    (
      window as unknown as { KervanA11y: { setBusy: (b: boolean) => void } }
    ).KervanA11y.setBusy(true);
    // A busy live region is silent: this is the whole reason for the mute.
    assert.equal(transcript.getAttribute("aria-busy"), "true");
    assert.equal(transcript.getAttribute("aria-live"), "polite");
    assert.equal(transcript.getAttribute("role"), "log");
  });
});
