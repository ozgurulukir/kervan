// @vitest-environment jsdom
import { describe, expect, it } from "vitest";
import {
  DISMISSABLE,
  TRANSCRIPT_ATTRIBUTES,
  decorateTranscript,
  dismissTopmost,
  handleA11yKeydown,
  installA11y,
  isVisible,
  openModal,
  openSurface,
  setBusy,
  trapTab,
} from "./a11y";

function press(
  target: Element,
  key: string,
  init: KeyboardEventInit = {},
): KeyboardEvent {
  const event = new window.KeyboardEvent("keydown", {
    key,
    bubbles: true,
    cancelable: true,
    ...init,
  });
  target.dispatchEvent(event);
  return event;
}

function buildSurfaces() {
  document.body.innerHTML = "";
  const overlay = document.createElement("div");
  overlay.id = "panel-overlay";
  overlay.innerHTML =
    '<button id="panel-close">close</button><button id="inside">inside</button>';
  const panel = document.createElement("div");
  panel.id = "graph-panel";
  panel.innerHTML = '<button id="btn-close-graph">close</button>';
  const sidebar = document.createElement("aside");
  sidebar.id = "sidebar";
  sidebar.innerHTML = '<button id="btn-sidebar">toggle</button>';
  const input = document.createElement("textarea");
  input.id = "input";
  const menu = document.createElement("div");
  menu.id = "slash-menu";
  menu.innerHTML = '<div class="slash-option">/help</div>';
  document.body.append(overlay, panel, sidebar, input, menu);
  return { overlay, panel, sidebar, input, menu };
}

describe("a11y helpers", () => {
  it("stamps transcript live-region semantics", () => {
    expect(TRANSCRIPT_ATTRIBUTES).toMatchObject({
      role: "log",
      "aria-live": "polite",
      "aria-relevant": "additions",
      tabindex: "0",
    });
    const el = document.createElement("div");
    decorateTranscript(el);
    for (const [name, value] of Object.entries(TRANSCRIPT_ATTRIBUTES)) {
      expect(el.getAttribute(name)).toBe(value);
    }
    expect(isVisible(el)).toBe(true);
    el.classList.add("hidden");
    expect(isVisible(el)).toBe(false);
  });

  it("dismisses the topmost surface through its close control and restores focus", () => {
    const { overlay, panel, input } = buildSurfaces();
    let closedOverlay = 0;
    let closedPanel = 0;
    document.getElementById("panel-close")!.addEventListener("click", () => {
      closedOverlay++;
      overlay.classList.add("hidden");
    });
    document
      .getElementById("btn-close-graph")!
      .addEventListener("click", () => {
        closedPanel++;
        panel.classList.add("hidden");
      });
    overlay.classList.remove("hidden");
    panel.classList.add("hidden");
    expect(openSurface(document)?.surface).toBe("panel-overlay");
    expect(openModal(document)).toBe(overlay);
    (document.getElementById("inside") as HTMLElement).focus();
    expect(dismissTopmost(document)).toBe(true);
    expect(closedOverlay).toBe(1);
    expect(closedPanel).toBe(0);
    expect(document.activeElement).toBe(input);
  });

  it("traps Tab inside an open modal", () => {
    const { overlay } = buildSurfaces();
    const remove = installA11y(document);
    const inside = document.getElementById("inside") as HTMLElement;
    const close = document.getElementById("panel-close") as HTMLElement;
    overlay.classList.remove("hidden");
    inside.focus();
    const event = press(inside, "Tab");
    expect(event.defaultPrevented).toBe(true);
    expect(document.activeElement).toBe(close);
    close.focus();
    const shift = press(close, "Tab", { shiftKey: true });
    expect(shift.defaultPrevented).toBe(true);
    expect(document.activeElement).toBe(inside);
    remove();
    expect(trapTab).toBeTypeOf("function");
  });

  it("yields Escape to the open slash menu only for the composer", () => {
    const { overlay, input, menu } = buildSurfaces();
    const remove = installA11y(document);
    let closed = 0;
    document.getElementById("panel-close")!.addEventListener("click", () => {
      closed++;
      overlay.classList.add("hidden");
    });
    overlay.classList.remove("hidden");
    menu.classList.remove("hidden");
    input.focus();
    const yielded = press(input, "Escape");
    expect(yielded.defaultPrevented).toBe(false);
    expect(closed).toBe(0);

    menu.classList.add("hidden");
    const handled = press(input, "Escape");
    expect(handled.defaultPrevented).toBe(true);
    expect(closed).toBe(1);
    remove();
  });

  it("mutes only the visible transcript while streaming", () => {
    const a = document.createElement("div");
    a.className = "tab-messages";
    const b = document.createElement("div");
    b.className = "tab-messages";
    b.style.display = "none";
    document.body.append(a, b);
    setBusy(document, true);
    expect(a.getAttribute("aria-busy")).toBe("true");
    expect(b.getAttribute("aria-busy")).toBeNull();
    setBusy(document, false);
    expect(a.getAttribute("aria-busy")).toBeNull();
  });

  it("installs a capture-phase keydown handler and cleans it up", () => {
    const { overlay, input } = buildSurfaces();
    overlay.classList.remove("hidden");
    const cleanup = installA11y(document);
    const event = new window.KeyboardEvent("keydown", {
      key: "Escape",
      bubbles: true,
      cancelable: true,
    });
    input.dispatchEvent(event);
    expect(handleA11yKeydown).toBeTypeOf("function");
    expect(DISMISSABLE.length).toBeGreaterThan(3);
    expect(event.defaultPrevented).toBe(true);
    cleanup();
  });
});
