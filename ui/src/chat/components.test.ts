// @vitest-environment jsdom
import { afterEach, describe, expect, it } from "vitest";
import { createComponent } from "solid-js";
import { render } from "solid-js/web";
import { ChatShell } from "./components/ChatShell";
import { createChatController } from "./controller";
import type {
  ConnectionHandle,
  Transport,
  TransportCloseInfo,
  TransportState,
} from "./types";

function fakeConnection() {
  const sent: Array<Record<string, unknown>> = [];
  let stateListener:
    ((state: TransportState, detail?: TransportCloseInfo) => void) | null =
    null;
  const transport: Transport = {
    connect() {
      stateListener?.("open");
    },
    send(frame) {
      sent.push(
        typeof frame === "string"
          ? (JSON.parse(frame) as Record<string, unknown>)
          : frame,
      );
    },
    onFrame() {
      return () => {};
    },
    close() {},
  };
  const connection: ConnectionHandle = {
    transport,
    isOpen: () => true,
    retry() {},
    onClose() {
      return () => {};
    },
    onStateChange(listener) {
      stateListener = listener;
      return () => {
        stateListener = null;
      };
    },
  };
  return {
    connection,
    sent,
    emitState(state: TransportState, detail?: TransportCloseInfo) {
      stateListener?.(state, detail);
    },
  };
}

const cleanups: Array<() => void> = [];

function mount() {
  const { connection, sent, emitState } = fakeConnection();
  const controller = createChatController({
    createConnection: () => connection,
  });
  controller.createTab("/a", "Alpha");
  controller.activateTab("/a");
  controller.handleFrame("/a", {
    type: "init",
    data: { session_id: "sa", message_count: 0, turn_active: false },
  });
  const container = document.createElement("div");
  document.body.append(container);
  const dispose = render(
    () => createComponent(ChatShell, { controller, boot: false }),
    container,
  );
  cleanups.push(() => {
    dispose();
    container.remove();
  });
  return { controller, container, sent, emitState };
}

afterEach(() => {
  while (cleanups.length) cleanups.pop()?.();
  document.body.innerHTML = "";
  delete (window as unknown as Record<string, unknown>).__pwned;
});

describe("ChatShell", () => {
  it("renders chat landmarks, live regions, and composer ARIA", () => {
    const { container } = mount();
    expect(container.querySelector("#sidebar")).not.toBeNull();
    const messages = container.querySelector(".tab-messages")!;
    expect(messages.getAttribute("role")).toBe("log");
    expect(messages.getAttribute("aria-live")).toBe("polite");
    expect(messages.getAttribute("aria-relevant")).toBe("additions");
    expect(messages.getAttribute("tabindex")).toBe("0");
    expect(messages.getAttribute("aria-label")).toBe("Conversation");
    expect(container.querySelector("#status-text")?.getAttribute("role")).toBe(
      "status",
    );
    expect(
      container.querySelector(".tab-name")?.getAttribute("aria-selected"),
    ).toBe("true");
    const input = container.querySelector("#input") as HTMLTextAreaElement;
    expect(input.getAttribute("aria-controls")).toBe("slash-menu");
    expect(input.getAttribute("aria-expanded")).toBe("false");
    expect(input.getAttribute("aria-autocomplete")).toBe("list");
    expect(container.querySelector("#slash-menu")?.getAttribute("role")).toBe(
      "listbox",
    );
  });

  it("keeps hostile history values inert text and sanitizes stream markdown", () => {
    const hostile = '<img src=x onerror="window.__pwned=1">';
    const { controller, container } = mount();
    controller.handleFrame("/a", {
      type: "rpcResult",
      method: "talkTail",
      data: {
        count: hostile,
        total: 3,
        messages: [
          {
            role: "assistant",
            text: hostile,
            tools: [{ name: hostile, detail: hostile }],
          },
        ],
      },
    });
    controller.handleFrame("/a", {
      type: "stream",
      data: {
        type: "assistant_chunk",
        content:
          "**bold** <img src=x onerror=window.__pwned=2> [bad](javascript:alert(1)) [bad-data](data:text/html;base64,PHNjcmlwdD5hbGVydCgxKTwvc2NyaXB0Pg==) [bad-vb](vbscript:msgbox(1)) [good](https://example.test/path)",
      },
    });
    expect(
      (window as unknown as Record<string, unknown>).__pwned,
    ).toBeUndefined();
    expect(container.querySelectorAll("[onerror]")).toHaveLength(0);
    expect(container.querySelectorAll("script")).toHaveLength(0);
    expect(container.querySelector("img")?.getAttribute("onerror")).toBeNull();
    expect(container.textContent).toContain(hostile);
    expect(container.querySelector("strong")?.textContent).toBe("bold");
    const anchors = [...container.querySelectorAll("a")];
    // Allowlist, not denylist: a javascript:-only check misses data: and
    // vbscript: hrefs. Only http(s), root-relative, fragment, and empty
    // (inert) hrefs may survive sanitization.
    const safeHref = /^(?:https?:\/\/|\/|#)/i;
    expect(
      anchors.every((anchor) => {
        const href = anchor.getAttribute("href");
        return href === null || href === "" || safeHref.test(href);
      }),
    ).toBe(true);
    expect(
      anchors.some((anchor) =>
        anchor.getAttribute("href")?.startsWith("https://example.test/"),
      ),
    ).toBe(true);
  });

  it("answers permission and trust cards through their accessible buttons", () => {
    const { controller, container, sent } = mount();
    controller.handleFrame("/a", {
      type: "stream",
      data: {
        type: "permission_request",
        tool_name: "Shell",
        input: { command: "ls" },
        tool_use_id: "p1",
        target_path: "/outside/dir",
      },
    });
    controller.handleFrame("/a", {
      type: "trustCard",
      data: { canonical_path: "/outside", path_sha256: "abcdef1234567890" },
    });
    const permission = container.querySelector(".permission-dialog");
    expect(permission?.getAttribute("role")).toBe("alert");
    expect(permission?.getAttribute("aria-label")).toBe("Permission: Shell");
    expect(permission?.textContent).toContain("/outside/dir");
    const allow = [...container.querySelectorAll("button")].find(
      (button) => button.textContent === "Allow",
    ) as HTMLButtonElement;
    allow.click();
    expect(sent).toContainEqual({
      action: "permission",
      tool_use_id: "p1",
      decision: "allow",
    });
    expect(permission!.querySelector(".perm-decision")?.textContent).toContain(
      "Shell: allow",
    );
    expect(
      [...permission!.querySelectorAll("button")].some(
        (button) => button.textContent === "Allow",
      ),
    ).toBe(false);

    const trust = container.querySelector(".trust-dialog");
    expect(trust?.getAttribute("aria-label")).toBe("Workspace trust required");
    expect(trust?.textContent).toContain("sha256: abcdef123456\u2026");
    const trustButton = [...trust!.querySelectorAll("button")].find(
      (button) => button.textContent === "Trust this workspace",
    ) as HTMLButtonElement;
    trustButton.click();
    expect(sent.filter((frame) => frame.action === "trustDecision")).toEqual([
      { action: "trustDecision", choice: "full" },
    ]);
    expect(trust!.querySelector(".trust-decision")?.textContent).toContain(
      "Workspace trust: full sent",
    );
  });

  it("renders diff preview and image modal from tool cards", () => {
    const { controller, container } = mount();
    const diff = [
      "diff --git a/x.ts b/x.ts",
      "--- a/x.ts",
      "+++ b/x.ts",
      "@@ -1,1 +1,2 @@",
      "-const a = 1;",
      "+const a = 2;",
      "+const b = 3;",
    ].join("\n");
    controller.handleFrame("/a", {
      type: "stream",
      data: {
        type: "tool_use",
        tool_name: "Shell",
        tool_use_id: "t1",
        input: { command: "git diff" },
      },
    });
    controller.handleFrame("/a", {
      type: "stream",
      data: {
        type: "tool_result",
        tool_use_id: "t1",
        output: { stdout: diff, output: diff },
        is_error: false,
      },
    });
    const viewDiff = container.querySelector(
      ".tool-diff-btn",
    ) as HTMLButtonElement;
    expect(viewDiff.getAttribute("aria-label")).toContain("View diff:");
    viewDiff.click();
    const panel = container.querySelector("#diff-panel");
    expect(panel?.getAttribute("role")).toBe("dialog");
    expect(panel?.textContent).toContain("+const b = 3;");
    (container.querySelector("#btn-close-diff") as HTMLButtonElement).click();
    expect(container.querySelector("#diff-panel")).toBeNull();

    controller.handleFrame("/a", {
      type: "stream",
      data: {
        type: "tool_use",
        tool_name: "ViewImage",
        tool_use_id: "t2",
        input: {},
      },
    });
    controller.handleFrame("/a", {
      type: "stream",
      data: {
        type: "tool_result",
        tool_use_id: "t2",
        output: {
          type: "image",
          source: { media_type: "image/png", data: "AAAA" },
        },
        is_error: false,
      },
    });
    const img = container.querySelector("img.tool-image") as HTMLImageElement;
    expect(img.getAttribute("src")).toBe("data:image/png;base64,AAAA");
    img.click();
    const modal = container.querySelector(".image-modal");
    expect(modal?.getAttribute("role")).toBe("dialog");
    document.dispatchEvent(
      new KeyboardEvent("keydown", { key: "Escape", bubbles: true }),
    );
    expect(container.querySelector(".image-modal")).toBeNull();
  });

  it("navigates the slash menu from the keyboard and applies the command", () => {
    const { container, controller } = mount();
    const input = container.querySelector("#input") as HTMLTextAreaElement;
    input.focus();
    input.value = "/help";
    input.dispatchEvent(new Event("input", { bubbles: true }));
    expect(input.getAttribute("aria-expanded")).toBe("true");
    const options = [...container.querySelectorAll('[role="option"]')];
    expect(options.length).toBeGreaterThan(0);
    expect(options[0]?.textContent).toContain("/help");
    expect(input.getAttribute("aria-activedescendant")).toBe(options[0]?.id);
    const accept = new KeyboardEvent("keydown", {
      key: "Tab",
      bubbles: true,
      cancelable: true,
    });
    input.dispatchEvent(accept);
    expect(accept.defaultPrevented).toBe(true);
    expect(controller.state.tabs["/a"]?.draft).toBe("/help ");
    expect(input.getAttribute("aria-expanded")).toBe("false");

    input.value = "/zzz";
    input.dispatchEvent(new Event("input", { bubbles: true }));
    expect(input.getAttribute("aria-expanded")).toBe("false");
  });

  it("keeps a parked panel RPC method name inert in the transcript", () => {
    const { controller, container, emitState } = mount();
    emitState("parked", {
      code: 4403,
      reason: "workspace trust card required",
      terminal: true,
      label: "",
      hint: "",
    });
    const hostile = '<img src=x onerror="window.__pwned=1">';
    expect(controller.panelRpc(hostile)).toBe(false);
    expect(
      (window as unknown as Record<string, unknown>).__pwned,
    ).toBeUndefined();
    expect(container.querySelectorAll("img")).toHaveLength(0);
    expect(container.textContent).toContain(hostile + " needs a connection");
    expect(container.querySelector("#status-text")?.textContent).toBe(
      "Not connected \u2014 press Retry",
    );
  });

  it("switches to a background tab's streamed reply on click", () => {
    const { controller, container } = mount();
    controller.createTab("/b", "Beta");
    controller.handleFrame("/b", {
      type: "stream",
      data: { type: "assistant_chunk", content: "background reply" },
    });
    expect(container.textContent).not.toContain("background reply");
    const betaTab = [...container.querySelectorAll('[role="tab"]')].find(
      (button) => button.textContent === "Beta",
    ) as HTMLButtonElement;
    betaTab.click();
    expect(container.textContent).toContain("background reply");
    expect(container.querySelector("#input")).not.toBeNull();
  });
});
