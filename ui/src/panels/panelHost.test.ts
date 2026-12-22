// @vitest-environment jsdom
import { afterEach, describe, expect, it } from "vitest";
import { createComponent } from "solid-js";
import { render } from "solid-js/web";
import { PanelHost } from "./PanelHost";
import { FakeTransport } from "./fakeTransport";

const cleanups: Array<() => void> = [];

function mount() {
  const transport = new FakeTransport();
  const opened: string[] = [];
  const submitted: string[] = [];
  const container = document.createElement("div");
  document.body.append(container);
  const dispose = render(
    () =>
      createComponent(PanelHost, {
        transport,
        activeCwd: "/work/a",
        currentModel: "m1",
        onOpenProject: (cwd: string) => opened.push(cwd),
        onSubmitPrompt: (command: string) => {
          submitted.push(command);
        },
      }),
    container,
  );
  cleanups.push(() => {
    dispose();
    container.remove();
  });
  return { transport, container, opened, submitted };
}

async function tick(): Promise<void> {
  await new Promise((resolve) => setTimeout(resolve, 0));
}

function click(container: HTMLElement, selector: string): void {
  const el = container.querySelector(selector) as HTMLElement | null;
  if (!el) throw new Error(`no element matching ${selector}`);
  el.dispatchEvent(new MouseEvent("click", { bubbles: true }));
}

afterEach(() => {
  while (cleanups.length) cleanups.pop()?.();
  document.body.innerHTML = "";
});

describe("PanelHost", () => {
  it("renders the icon rail with every panel destination", () => {
    const { container } = mount();
    const labels = [...container.querySelectorAll(".rail-btn")].map((b) =>
      b.getAttribute("aria-label"),
    );
    expect(labels).toEqual([
      "Model",
      "Memory",
      "Cron",
      "Tasks",
      "Live",
      "Graph",
      "Mailbox",
      "MCP",
      "Projects",
      "Diff",
    ]);
    expect(container.querySelector("#panel-overlay")).toBeNull();
  });

  it("sends memoryList on open and renders the rpcResult rows", async () => {
    const { transport, container } = mount();
    click(container, '.rail-btn[aria-label="Memory"]');
    await tick();
    expect(transport.sent).toContainEqual({
      action: "rpc",
      method: "memoryList",
    });
    expect(container.querySelector("#panel-title")?.textContent).toContain(
      "Memory Management",
    );
    transport.emit({
      type: "rpcResult",
      method: "memoryList",
      data: {
        memories: [{ id: "1", content: "hello fact", category: "fact" }],
        count: 1,
      },
    });
    await tick();
    expect(container.querySelector("#panel-body")?.textContent).toContain(
      "hello fact",
    );
    click(container, "#panel-close");
    await tick();
    expect(container.querySelector("#panel-overlay")).toBeNull();
  });

  it("sends config.model on open and offers primary plus fallbacks", async () => {
    const { transport, container } = mount();
    click(container, '.rail-btn[aria-label="Model"]');
    await tick();
    expect(transport.sent).toContainEqual({
      action: "rpc",
      method: "config.model",
    });
    transport.emit({
      type: "rpcResult",
      method: "config.model",
      data: {
        primary_model: "m1",
        primary_api_type: "anthropic",
        fallback_chain: [{ model: "m2", api_type: "openai" }],
      },
    });
    await tick();
    const body = container.querySelector("#panel-body")?.textContent ?? "";
    expect(body).toContain("m1");
    expect(body).toContain("Current Model:");
    const values = [...container.querySelectorAll('[role="option"]')].map((o) =>
      o.getAttribute("data-value"),
    );
    expect(values).toContain("m2");
  });

  it("routes projectsList rows and opens the clicked project", async () => {
    const { transport, container, opened } = mount();
    click(container, '.rail-btn[aria-label="Projects"]');
    await tick();
    transport.emit({
      type: "rpcResult",
      method: "projectsList",
      data: {
        projects: [
          { id: "p1", cwd: "/work/a", description: "Alpha", exists: true },
        ],
      },
    });
    await tick();
    expect(container.querySelector("#panel-body")?.textContent).toContain(
      "Alpha",
    );
    const row = [...container.querySelectorAll("*")].find(
      (el) => el.children.length === 0 && el.textContent === "Alpha",
    ) as HTMLElement | undefined;
    if (!row) throw new Error("project row not rendered");
    row.dispatchEvent(new MouseEvent("click", { bubbles: true }));
    await tick();
    expect(opened).toContain("/work/a");
  });
});
