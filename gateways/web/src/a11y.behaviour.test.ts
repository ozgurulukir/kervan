/**
 * Behaviour of `public/a11y.js` against the real `index.html` (#717).
 *
 * The source-shape assertions in `a11y.test.ts` pin the *form* of the wiring;
 * these run it. That distinction is not academic: a keyboard module wired to an
 * id that is not in the document, a live region stamped onto an element that is
 * `display: none`, or a focus trap keyed on a layout value that is null inside a
 * fixed-position overlay all pass every text assertion and do nothing in a
 * browser. Each of those was a real bug in this branch.
 *
 * `index.html` is loaded with `runScripts: "outside-only"`, so the page's own
 * `<script>` tags do NOT execute — `app.js` needs a live WebSocket and would
 * take the whole document down. `a11y.js` is injected into that document with
 * `window.eval`, which is what the page's `<script src>` would do, minus the
 * network. Where the tests need an app-side effect (the drawer toggle, the
 * panel close button), the real code is lifted out of `app.js` source and
 * executed here (`bindDrawer`/`bindClose`, the technique
 * `webIssueFixes.test.ts` uses) — reproducing the handler in the test would
 * let `app.js` change while these stay green (#965, #991: the click-binding
 * glue is lifted too, not just `setSidebarOpen`).
 */
import { describe, test } from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import { JSDOM } from "jsdom";

const read = (name: string) =>
  fs.readFileSync(new URL(`../public/${name}`, import.meta.url), "utf8");

const APP_SRC = read("app.js");

/**
 * Execute the real drawer code from `public/app.js` (#991): slice from
 * `setSidebarOpen` through the click-binding block that follows it (up to
 * `const messagesEl`) and run it against the jsdom document. Lifting only
 * the function (the old `liftApp`) left the `addEventListener` glue
 * reproduced in-test, so a binding change in app.js stayed green. The
 * marker assertions fail loudly if a binding is dropped or renamed.
 * Call once per `page()` — the slice binds real listeners.
 */
function bindDrawer(
  window: { document: Document },
  $: (id: string) => HTMLElement | null,
) {
  const at = APP_SRC.indexOf("function setSidebarOpen(");
  assert.ok(at > 0, "setSidebarOpen must exist in app.js");
  const end = APP_SRC.indexOf("const messagesEl", at);
  assert.ok(end > at, "drawer binding block must precede const messagesEl");
  const src = APP_SRC.slice(at, end);
  for (const marker of [
    '$("btn-sidebar")?.addEventListener',
    '$("sidebar-backdrop")?.addEventListener',
    '$("sidebar")?.addEventListener',
  ]) {
    assert.ok(
      src.includes(marker),
      `app.js drawer slice must contain ${marker}`,
    );
  }
  new Function("$", "document", `${src}\nreturn setSidebarOpen;`)(
    $,
    window.document,
  );
}

/** The real document with `a11y.js` executed in it. */
function page() {
  const dom = new JSDOM(read("index.html"), {
    runScripts: "outside-only",
    url: "http://127.0.0.1:8099/",
  });
  dom.window.eval(read("a11y.js"));
  const { window } = dom;
  const $ = (id: string) => window.document.getElementById(id);
  /**
   * Bind the panel close control with app.js's own handler (#991): slice
   * `const panelOverlay …` through the `$("panel-close").onclick` line and
   * execute it, so Escape has the shipping wiring to click. Only
   * "panel-close" is bound this way in app.js.
   */
  const bindClose = (id: string) => {
    assert.equal(id, "panel-close", "only panel-close is bound in app.js");
    const at = APP_SRC.indexOf("const panelOverlay");
    const marker = APP_SRC.indexOf('$("panel-close").onclick', at);
    assert.ok(
      at > 0 && marker > at,
      "panel-close binding must exist in app.js",
    );
    const end = APP_SRC.indexOf("\n", marker);
    assert.ok(end > marker, "panel-close binding line must end in app.js");
    new Function("$", APP_SRC.slice(at, end))($);
  };
  const show = (id: string) => $(id)!.classList.remove("hidden");
  const hidden = (id: string) => $(id)!.classList.contains("hidden");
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
  /** A transcript container as `createTab` builds it, already decorated. */
  const transcript = (visible: boolean) => {
    const el = window.document.createElement("div");
    el.className = "tab-messages";
    el.style.display = visible ? "block" : "none";
    window.document.getElementById("messages")!.before(el);
    window.KervanA11y.decorateTranscript(el);
    return el;
  };
  return { window, $, bindClose, show, hidden, press, transcript };
}

type A11yWindow = Window & {
  KervanA11y: {
    setBusy: (busy: boolean) => void;
    decorateTranscript: (el: unknown) => void;
  };
};

describe("Escape dismisses the surface the app opened (#717)", () => {
  test("the open panel is closed through its own close control", () => {
    const { $, bindClose, show, hidden, press } = page();
    bindClose("panel-close");
    show("panel-overlay");
    assert.equal(hidden("panel-overlay"), false);

    const event = press("Escape");

    assert.equal(hidden("panel-overlay"), true, "Escape must close the panel");
    assert.ok(event.defaultPrevented, "handled Escape must not also reach app");
    assert.ok($("panel-overlay"));
  });

  test("one press dismisses one surface, outermost first", () => {
    const { bindClose, show, hidden, press } = page();
    bindClose("panel-close");
    show("panel-overlay");
    show("graph-panel");

    press("Escape");

    assert.equal(hidden("panel-overlay"), true, "the modal is on top");
    assert.equal(
      hidden("graph-panel"),
      false,
      "the panel behind the modal stays open",
    );
  });

  test("the narrow-screen drawer closes on Escape like any other surface", () => {
    // The drawer is toggled with a class, not `.hidden`, so it is the entry that
    // proves `openClass` works. app.js owns the toggle — lifted here, so the
    // class, `aria-expanded` and backdrop behaviour are the shipping code's.
    const { window, $, hidden, press } = page();
    bindDrawer(window, $);
    const sidebar = $("sidebar")!;
    const toggle = $("btn-sidebar")!;
    toggle.click();
    assert.ok(sidebar.classList.contains("drawer-open"));
    assert.equal(
      hidden("sidebar"),
      false,
      "the drawer is not a .hidden surface",
    );

    press("Escape");

    assert.equal(sidebar.classList.contains("drawer-open"), false);
    assert.equal(toggle.getAttribute("aria-expanded"), "false");
  });

  test("the backdrop and an inner button close the drawer through the app.js bindings (#991)", () => {
    const { window, $, hidden } = page();
    bindDrawer(window, $);
    const sidebar = $("sidebar")!;
    const toggle = $("btn-sidebar")!;

    toggle.click();
    assert.ok(sidebar.classList.contains("drawer-open"), "toggle opens");
    $("sidebar-backdrop")!.click();
    assert.equal(
      sidebar.classList.contains("drawer-open"),
      false,
      "backdrop click closes",
    );
    assert.equal(hidden("sidebar-backdrop"), true);

    toggle.click();
    assert.ok(sidebar.classList.contains("drawer-open"), "toggle reopens");
    $("btn-compact")!.click();
    assert.equal(
      sidebar.classList.contains("drawer-open"),
      false,
      "an inner button click closes",
    );
  });

  test("closing the drawer moves focus out of it, and leaves it alone otherwise", () => {
    const { window, $, press } = page();
    bindDrawer(window, $);
    const sidebar = $("sidebar")!;
    const toggle = $("btn-sidebar")!;

    // A tap on the toggle: focus is on the button, which is outside the drawer,
    // so closing it must not steal focus.
    sidebar.classList.add("drawer-open");
    toggle.focus();
    press("Escape");
    assert.equal(window.document.activeElement, toggle);

    // A tap on a session inside the drawer: that row is about to be off-canvas,
    // so focus has to come back to something reachable. The real `setSidebarOpen`
    // returns it to the drawer's own toggle (the topbar button, outside the
    // off-canvas aside), and a11y.js sees focus already moved out and leaves it.
    sidebar.classList.add("drawer-open");
    $("search-input")!.focus();
    press("Escape");
    assert.equal(sidebar.classList.contains("drawer-open"), false);
    assert.equal(window.document.activeElement, toggle);
  });

  test("a dialog over an open drawer owns Escape and the Tab trap", () => {
    // Regression for the ordering bug: with the drawer listed first, Escape
    // closed it while the dialog stayed on screen, and `openModal()` read the
    // drawer's `modal: false`, so Tab leaked out of the dialog.
    const { window, $, bindClose, show, hidden, press } = page();
    bindDrawer(window, $);
    const sidebar = $("sidebar")!;
    const toggle = $("btn-sidebar")!;
    bindClose("panel-close");
    toggle.click();
    show("panel-overlay");
    assert.ok(sidebar.classList.contains("drawer-open"), "drawer starts open");

    press("Escape");
    assert.equal(hidden("panel-overlay"), true, "the dialog closes first");
    assert.ok(
      sidebar.classList.contains("drawer-open"),
      "the drawer behind it is untouched",
    );

    press("Escape");
    assert.equal(
      sidebar.classList.contains("drawer-open"),
      false,
      "the second press reaches the drawer",
    );

    // And with the dialog open, Tab is still trapped inside it.
    show("panel-overlay");
    $("input")!.focus();
    const trapped = press("Tab");
    assert.ok(trapped.defaultPrevented);
    assert.ok($("panel-overlay")!.contains(window.document.activeElement));
  });

  test("with nothing open Escape is left alone", () => {
    const { press } = page();
    const event = press("Escape");
    assert.equal(event.defaultPrevented, false);
  });

  test("Escape during an IME composition closes nothing", () => {
    // The search overlay is open while the operator types in the sidebar, so an
    // unguarded Escape would wipe a half-typed CJK query.
    const { show, hidden, press } = page();
    show("search-overlay");

    const event = press("Escape", { isComposing: true });

    assert.equal(hidden("search-overlay"), false);
    assert.equal(event.defaultPrevented, false);
  });
});

describe("focus is not stranded (#717)", () => {
  test("closing the panel returns focus to the composer", () => {
    const { window, $, bindClose, show, press } = page();
    bindClose("panel-close");
    show("panel-overlay");
    $("panel-close")!.focus();
    assert.equal(window.document.activeElement, $("panel-close"));

    press("Escape");

    assert.equal(
      window.document.activeElement,
      $("input"),
      "a hidden panel must not keep focus",
    );
  });

  test("Tab wraps at both ends of the modal", () => {
    const { window, $, show, press } = page();
    show("panel-overlay");
    // `#panel-body` is filled at runtime (openPanel), so the static document has
    // one control in the dialog and the wrap needs two more.
    $("panel-body")!.innerHTML =
      '<button id="act-a">A</button><button id="act-b">B</button>';
    const first = $("panel-close") as HTMLElement;
    const last = $("act-b") as HTMLElement;

    last.focus();
    const forward = press("Tab");
    assert.ok(forward.defaultPrevented, "Tab at the last stop wraps");
    assert.equal(window.document.activeElement, first);

    const back = press("Tab", { shiftKey: true });
    assert.ok(back.defaultPrevented, "Shift+Tab at the first stop wraps");
    assert.equal(window.document.activeElement, last);
  });

  test("a control the app hid inline is not a Tab stop", () => {
    // `#panel-model-custom-row` (app.js) is `style="display:none"` until the
    // model picker selects a custom model. Counting it as the last stop would
    // make `activeElement === last` false and let Tab walk out of the dialog.
    const { window, $, show, press } = page();
    show("panel-overlay");
    $("panel-body")!.innerHTML =
      '<button id="act-a">A</button>' +
      '<div style="display: none"><button id="act-hidden">C</button></div>';
    ($("act-a") as HTMLElement).focus();

    const event = press("Tab");

    assert.ok(event.defaultPrevented, "the visible last stop must still wrap");
    assert.equal(window.document.activeElement, $("panel-close"));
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

describe("the active transcript is announced, not narrated (#717)", () => {
  test("decorateTranscript makes a created container a log region", () => {
    const { transcript } = page();
    const el = transcript(true);
    assert.equal(el.getAttribute("role"), "log");
    assert.equal(el.getAttribute("aria-live"), "polite");
    assert.equal(el.getAttribute("aria-relevant"), "additions");
    assert.equal(el.getAttribute("tabindex"), "0", "scrollable by keyboard");
    assert.ok(el.getAttribute("aria-label"));
  });

  test("aria-busy lands on the visible container, not the hidden anchor", () => {
    // This is the bug the first draft shipped: the mute went to `#messages`,
    // which is `display: none` and never receives a message.
    const { window, $, transcript } = page();
    const background = transcript(false);
    const foreground = transcript(true);
    const anchor = $("messages")!;

    (window as unknown as A11yWindow).KervanA11y.setBusy(true);

    assert.equal(foreground.getAttribute("aria-busy"), "true");
    assert.equal(background.hasAttribute("aria-busy"), false);
    assert.equal(anchor.hasAttribute("aria-busy"), false);

    (window as unknown as A11yWindow).KervanA11y.setBusy(false);
    assert.equal(foreground.hasAttribute("aria-busy"), false);
  });

  test("a reply arriving mid-turn is not announced until the turn settles", () => {
    const { window, transcript } = page();
    const el = transcript(true);
    const a11y = (window as unknown as A11yWindow).KervanA11y;

    a11y.setBusy(true);
    // The render path appends into the busy container.
    const reply = window.document.createElement("div");
    reply.textContent = "streaming to" + "kens";
    el.appendChild(reply);
    assert.equal(el.getAttribute("aria-busy"), "true", "muted while streaming");

    a11y.setBusy(false);
    assert.equal(el.hasAttribute("aria-busy"), false, "announced once");
    assert.ok(el.textContent?.includes("tokens"));
  });

  test("without a visible transcript setBusy is a no-op, not a crash", () => {
    const { window, $ } = page();
    (window as unknown as A11yWindow).KervanA11y.setBusy(true);
    assert.equal($("messages")!.hasAttribute("aria-busy"), false);
  });
});
