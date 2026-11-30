/**
 * The retry control, alone (#781).
 *
 * `reconnect.js` used to own both the connection policy and this DOM protocol.
 * Every bug the #779 review rounds found was in the protocol half: arming twice
 * stacked listeners until one click fired N reconnects, a release left "click to
 * retry" on screen with nothing behind it, another tab's reconnect disarmed this
 * tab's control. Those assertions live here, against the bundle by itself — it
 * loads with no policy on the page, which is what "one responsibility" means in
 * practice. `reconnect.test.ts` still covers the composition.
 */
import { describe, test } from "node:test";
import assert from "node:assert/strict";
import * as fs from "fs";
import * as path from "path";
import * as vm from "vm";
import { fileURLToPath } from "url";

const here = path.dirname(fileURLToPath(import.meta.url));
const publicDir = path.resolve(here, "../public");

interface StubEl {
  tagName: string;
  className: string;
  textContent: string;
  click(): void;
  remove(): void;
}

type Control = {
  offer: (
    onRetry: () => void,
    statusText?: string,
    cwd?: string,
    rowEl?: StubEl,
  ) => (() => void) | null;
  release: () => void;
};

function loadControl(opts: { withBar?: boolean } = {}) {
  const barChildren: StubEl[] = [];
  const windowListeners = new Map<string, Set<(evt?: unknown) => void>>();
  const text = { textContent: "Connected", className: "ok" };
  /** The transcript row the park writes into (#782), as a DOM-ish stub. */
  const rowEl = {
    appendChild(el: StubEl) {
      barChildren.push(el);
    },
  } as unknown as StubEl;

  const makeEl = (tagName: string): StubEl => {
    const handlers: (() => void)[] = [];
    const el = {
      tagName,
      className: "",
      textContent: "",
      click() {
        for (const fn of [...handlers]) fn();
      },
      remove() {
        const i = barChildren.indexOf(el);
        if (i >= 0) barChildren.splice(i, 1);
      },
      addEventListener(type: string, fn: () => void) {
        if (type === "click") handlers.push(fn);
      },
    };
    return el as unknown as StubEl;
  };

  const bar = {
    appendChild(el: StubEl) {
      barChildren.push(el);
    },
  };

  const sandbox: Record<string, unknown> = {
    document: {
      createElement: (tag: string) => makeEl(tag),
      getElementById: (id: string) => {
        if (!opts.withBar) return null;
        if (id === "status-bar") return bar;
        if (id === "status-text") return text;
        return null;
      },
    },
    addEventListener: (type: string, fn: (evt?: unknown) => void) => {
      let set = windowListeners.get(type);
      if (!set) {
        set = new Set();
        windowListeners.set(type, set);
      }
      set.add(fn);
    },
    removeEventListener: (type: string, fn: (evt?: unknown) => void) => {
      windowListeners.get(type)?.delete(fn);
    },
  };
  sandbox.window = sandbox;

  const src = fs.readFileSync(
    path.join(publicDir, "reconnectControl.js"),
    "utf-8",
  );
  vm.runInNewContext(src, sandbox, { filename: "reconnectControl.js" });

  return {
    ctl: sandbox.KervanReconnectControl as Control,
    text,
    rowEl,
    /** The one armed control, or null. */
    button: () => barChildren.find((el) => el.tagName === "button") ?? null,
    /** The phone-surface button in the transcript row (#782). */
    rowButton: () =>
      barChildren.find((el) => el.className === "msg-retry") ?? null,
    press: () => barChildren.find((el) => el.tagName === "button")?.click(),
    listenerCount: (type: string) => windowListeners.get(type)?.size ?? 0,
    fire: (evt: { type: string; detail?: unknown }) => {
      for (const fn of [...(windowListeners.get(evt.type) ?? [])]) fn(evt);
    },
  };
}

describe("reconnectControl: the one control a parked tab exposes (#781)", () => {
  test("a click disarms first, then runs onRetry", () => {
    const env = loadControl({ withBar: true });
    const seen: string[] = [];
    env.ctl.offer(() => {
      // Disarmed BEFORE the retry runs: a control still on the bar while the
      // retry is in flight is a second press waiting to happen.
      seen.push(
        (env.button() ? "armed" : "disarmed") +
          ":" +
          env.text.textContent +
          ":" +
          env.text.className,
      );
    }, "Workspace not allowed");
    assert.equal(env.text.textContent, "Workspace not allowed");
    assert.equal(env.text.className, "error");
    assert.equal(env.listenerCount("kervan:connected"), 1);

    env.press();
    assert.deepEqual(seen, ["disarmed:Connected:ok"]);
    assert.equal(env.button(), null);
    assert.equal(env.listenerCount("kervan:connected"), 0);
  });

  test("a second arm replaces the first, so one click is one retry", () => {
    const env = loadControl({ withBar: true });
    let first = 0;
    let second = 0;
    env.ctl.offer(() => (first += 1), "Auth failed");
    env.ctl.offer(() => (second += 1), "Auth failed");
    // Stacking listeners made one click fire N reconnects, and N grew with
    // every tab switch for the life of the page (#779 review).
    assert.equal(env.listenerCount("kervan:connected"), 1);
    env.press();
    assert.equal(first, 0, "the replaced control's binding is gone");
    assert.equal(second, 1);
  });

  test("release is idempotent, and puts the line back exactly once", () => {
    const env = loadControl({ withBar: true });
    env.text.textContent = "Reconnecting in 3s…";
    env.text.className = "warning";
    const released = env.ctl.offer(() => {}, "Disconnected");
    env.ctl.release();
    assert.equal(env.button(), null);
    assert.equal(env.text.textContent, "Reconnecting in 3s…");
    assert.equal(env.text.className, "warning");
    // A stale release (the closure held past its disarm) must not repaint the
    // line with a `beforeText` that is now a frame late.
    env.text.textContent = "Connected";
    env.text.className = "ok";
    released?.();
    env.ctl.release();
    assert.equal(env.text.textContent, "Connected");
    assert.equal(env.text.className, "ok");
  });

  test("a reconnect releases the control, but only for its own tab", () => {
    const env = loadControl({ withBar: true });
    env.ctl.offer(() => {}, "Disconnected", "/tmp/gone");
    env.fire({ type: "kervan:connected", detail: { cwd: "/home/me/other" } });
    assert.ok(
      env.button(),
      "another tab coming back must not disarm this one (#779 review)",
    );
    env.fire({ type: "kervan:connected", detail: { cwd: "/tmp/gone" } });
    assert.equal(env.button(), null);
  });

  test("no status bar, no control — and no listener left behind", () => {
    const env = loadControl();
    assert.equal(
      env.ctl.offer(() => {}),
      null,
    );
    assert.equal(env.listenerCount("kervan:connected"), 0);
    // Releasing with nothing armed is what `activateTab` does on every switch.
    env.ctl.release();
  });

  test("the row button is a second surface for the SAME one-shot control (#782)", () => {
    const env = loadControl({ withBar: true });
    let retries = 0;
    env.ctl.offer(
      () => (retries += 1),
      "Workspace not allowed",
      "/gone",
      env.rowEl,
    );
    const rowBtn = env.rowButton();
    assert.ok(rowBtn, "the transcript row gets a reachable Retry button");
    assert.equal(rowBtn.className, "msg-retry");
    assert.equal(rowBtn.textContent, "Retry");
    assert.ok(env.button(), "the status-bar button stays for wide layouts");
    // Both surfaces are buttons (keyboard reachable), and one listener still
    // owns them — not two bindings waiting to fire two reconnects.
    assert.equal(env.listenerCount("kervan:connected"), 1);

    // Pressing the ROW surface spends both: arming once must never leave a live
    // control behind on the other surface.
    rowBtn.click();
    assert.equal(retries, 1, "one click is one reconnect");
    assert.equal(env.button(), null, "the status-bar twin is disarmed too");
    assert.equal(env.rowButton(), null, "the row button is gone");
    assert.equal(env.listenerCount("kervan:connected"), 0);
    assert.equal(
      env.text.textContent,
      "Connected",
      "the line is restored once",
    );
  });

  test("arming a second time releases both surfaces of the first (#782)", () => {
    const env = loadControl({ withBar: true });
    let first = 0;
    let second = 0;
    env.ctl.offer(() => (first += 1), "Auth failed", "/gone", env.rowEl);
    env.ctl.offer(() => (second += 1), "Auth failed", "/gone", env.rowEl);
    assert.equal(env.listenerCount("kervan:connected"), 1);
    assert.equal(
      env.rowButton()?.textContent,
      "Retry",
      "exactly one row control is live",
    );
    env.rowButton()?.click();
    assert.equal(first, 0, "the replaced control's binding is gone");
    assert.equal(second, 1);
  });
});
