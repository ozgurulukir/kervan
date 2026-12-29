// @vitest-environment jsdom
import { afterEach, describe, expect, it } from "vitest";
import { createComponent, createSignal } from "solid-js";
import { render } from "solid-js/web";
import { SmartUI } from "./SmartUI";
import { SmartUIContext } from "./context";
import { Feed } from "./FeedView";
import { SEEN_MAIL_MAX, recordSeenId } from "./feedSeen";
import { DatasetStore } from "./live";
import { REACTION_NS } from "./reactions";
import { TabBar } from "../chat/components/TabBar";
import type { FrameListener, Transport, WireFrame } from "../transport/types";

class FakeTransport implements Transport {
  readonly sent: WireFrame[] = [];
  private readonly listeners = new Set<FrameListener>();

  connect(): void {}
  close(): void {}
  send(frame: WireFrame | string): void {
    const parsed =
      typeof frame === "string" ? (JSON.parse(frame) as WireFrame) : frame;
    this.sent.push(parsed);
  }
  onFrame(listener: FrameListener): () => void {
    this.listeners.add(listener);
    return () => {
      this.listeners.delete(listener);
    };
  }
  emit(frame: WireFrame): void {
    for (const listener of [...this.listeners]) listener(frame);
  }
}

const cleanups: Array<() => void> = [];

function mount(fn: () => ReturnType<typeof createComponent>): HTMLDivElement {
  const container = document.createElement("div");
  document.body.append(container);
  const dispose = render(fn, container);
  cleanups.push(() => {
    dispose();
    container.remove();
  });
  return container;
}

afterEach(() => {
  while (cleanups.length) cleanups.pop()?.();
  document.body.innerHTML = "";
  localStorage.clear();
});

function emitSnapshotsFor(
  transport: FakeTransport,
  bodies: Record<string, unknown>,
): void {
  for (const frame of transport.sent) {
    if (frame.op === "watch" && typeof frame.path === "string") {
      if (frame.path in bodies) {
        transport.emit({
          type: "data",
          id: frame.id,
          op: "snapshot",
          path: frame.path,
          body: bodies[frame.path],
        });
      }
    }
  }
}

describe("LiveSmartUI fine-grained store updates", () => {
  it("preserves sibling DOM node identity when an unrelated dataset updates", async () => {
    const transport = new FakeTransport();
    const store = new DatasetStore(transport);
    cleanups.push(() => store.dispose());

    const spec = {
      data: {
        a: { path: "a.json" },
        b: { path: "b.json" },
      },
      children: [
        { type: "text", text: "A={{a.count}}" },
        { type: "text", text: "B={{b.count}}" },
        { type: "text", text: "STATIC" },
      ],
    };
    const originalSpec = JSON.stringify(spec);

    const container = mount(() => createComponent(SmartUI, { spec, store }));
    emitSnapshotsFor(transport, {
      "a.json": { count: 1, extra: "x" },
      "b.json": { count: 10 },
    });
    await Promise.resolve();

    const paragraphsBefore = [...container.querySelectorAll("p.sui-text")];
    expect(paragraphsBefore.map((p) => p.textContent)).toEqual([
      "A=1",
      "B=10",
      "STATIC",
    ]);
    const [nodeABefore, nodeBBefore, nodeCBefore] = paragraphsBefore;

    transport.emit({
      type: "data",
      op: "update",
      path: "a.json",
      body: { count: 2, extra: "x" },
    });

    const paragraphsAfter = [...container.querySelectorAll("p.sui-text")];
    expect(paragraphsAfter.map((p) => p.textContent)).toEqual([
      "A=2",
      "B=10",
      "STATIC",
    ]);
    expect(paragraphsAfter[0]).not.toBe(nodeABefore);
    expect(paragraphsAfter[1]).toBe(nodeBBefore);
    expect(paragraphsAfter[2]).toBe(nodeCBefore);

    const updatedA = paragraphsAfter[0];
    transport.emit({
      type: "data",
      op: "update",
      path: "a.json",
      body: { count: 2, extra: "y" },
    });
    expect([...container.querySelectorAll("p.sui-text")][0]).toBe(updatedA);
    expect(JSON.stringify(spec)).toBe(originalSpec);
  });

  it("re-renders a $ref-bound collection when an item is appended and another flips state", async () => {
    const transport = new FakeTransport();
    const store = new DatasetStore(transport);
    cleanups.push(() => store.dispose());

    const spec = {
      data: { a: { path: "a.json" } },
      children: [{ type: "status", items: { $ref: "a.items" } }],
    };

    const container = mount(() => createComponent(SmartUI, { spec, store }));
    emitSnapshotsFor(transport, {
      "a.json": { items: [{ label: "one", state: "ok" }] },
    });
    await Promise.resolve();

    const rowsBefore = [...container.querySelectorAll(".sui-status-row")];
    expect(rowsBefore).toHaveLength(1);
    expect(rowsBefore[0].textContent).toContain("one");
    expect(rowsBefore[0].querySelector(".sui-dot")?.className).toContain(
      "sui-state-ok",
    );

    transport.emit({
      type: "data",
      op: "update",
      path: "a.json",
      body: {
        items: [
          { label: "one", state: "error" },
          { label: "two", state: "ok" },
        ],
      },
    });

    const rowsAfter = [...container.querySelectorAll(".sui-status-row")];
    expect(rowsAfter).toHaveLength(2);
    expect(rowsAfter[0].textContent).toContain("one");
    expect(rowsAfter[0].querySelector(".sui-dot")?.className).toContain(
      "sui-state-error",
    );
    expect(rowsAfter[1].textContent).toContain("two");
    expect(rowsAfter[1].querySelector(".sui-dot")?.className).toContain(
      "sui-state-ok",
    );
  });

  it("exits loading state when a gateway reply omits body", async () => {
    const transport = new FakeTransport();
    const store = new DatasetStore(transport);
    cleanups.push(() => store.dispose());

    const spec = {
      data: { a: { path: "a.json" } },
      children: [{ type: "text", text: "val={{a}}" }],
    };

    const container = mount(() => createComponent(SmartUI, { spec, store }));
    emitSnapshotsFor(transport, { "a.json": undefined });
    await Promise.resolve();

    expect(container.querySelector(".sui-shimmer")).toBeNull();
    expect(container.querySelector("p.sui-text")?.textContent).toBe("val=—");
  });
});

describe("FeedView fine-grained reactions", () => {
  it("toggles one row's reaction without recreating sibling rows or buttons", async () => {
    const transport = new FakeTransport();
    const store = new DatasetStore(transport);
    cleanups.push(() => store.dispose());

    const ev1 = {
      ts: "2026-12-01T00:00:01Z",
      kind: "task.done",
      correlation_id: "c1",
      summary: "first",
    };
    const ev2 = {
      ts: "2026-12-01T00:00:02Z",
      kind: "task.done",
      correlation_id: "c2",
      summary: "second",
    };

    const container = mount(() =>
      createComponent(SmartUIContext.Provider, {
        value: { store },
        get children() {
          return createComponent(Feed, {
            node: { type: "activity-feed", reactions: true },
          });
        },
      }),
    );

    emitSnapshotsFor(transport, { "events/live.jsonl": [ev1, ev2] });
    await Promise.resolve();

    const rows = [...container.querySelectorAll(".sui-tl-item")];
    expect(rows).toHaveLength(2);
    const [row0, row1] = rows;
    const row0Up = row0.querySelector(".sui-react-up") as HTMLButtonElement;
    const row1Up = row1.querySelector(".sui-react-up") as HTMLButtonElement;
    const row1Down = row1.querySelector(".sui-react-down") as HTMLButtonElement;

    row0Up.click();
    expect(row0Up.getAttribute("aria-pressed")).toBe("true");
    expect(row1Up.getAttribute("aria-pressed")).toBe("false");
    expect(container.querySelectorAll(".sui-tl-item")[0]).toBe(row0);
    expect(container.querySelectorAll(".sui-tl-item")[1]).toBe(row1);
    expect(row0.querySelector(".sui-react-up")).toBe(row0Up);
    expect(row1.querySelector(".sui-react-up")).toBe(row1Up);
    expect(row1.querySelector(".sui-react-down")).toBe(row1Down);

    const saved = JSON.parse(
      localStorage.getItem(REACTION_NS) ?? "{}",
    ) as Record<string, string>;
    expect(Object.values(saved)).toEqual(["up"]);

    row0Up.click();
    expect(row0Up.getAttribute("aria-pressed")).toBe("false");
    expect(JSON.parse(localStorage.getItem(REACTION_NS) ?? "{}")).toEqual({});

    const key2 = `${ev2.ts}\n${ev2.kind}\n${ev2.correlation_id}`;
    localStorage.setItem(REACTION_NS, JSON.stringify({ [key2]: "down" }));
    window.dispatchEvent(new StorageEvent("storage", { key: REACTION_NS }));
    expect(row0Up.getAttribute("aria-pressed")).toBe("false");
    expect(row1Down.getAttribute("aria-pressed")).toBe("false");
    // Feed renders newest-first: row0 is ev2, row1 is ev1.
    expect(
      (row0.querySelector(".sui-react-down") as HTMLButtonElement).getAttribute(
        "aria-pressed",
      ),
    ).toBe("true");
  });
});

describe("recordSeenId FIFO cap", () => {
  it("caps seen IDs at SEEN_MAIL_MAX and evicts oldest first", () => {
    const seen = new Set<string>();
    for (let i = 0; i < SEEN_MAIL_MAX; i++) {
      expect(recordSeenId(seen, `m-${i}`)).toBe(true);
    }
    expect(seen.size).toBe(SEEN_MAIL_MAX);
    // Duplicate does not evict anything.
    expect(recordSeenId(seen, "m-0")).toBe(false);
    expect(seen.size).toBe(SEEN_MAIL_MAX);
    expect(seen.has("m-0")).toBe(true);
    // New ID evicts the oldest entry.
    expect(recordSeenId(seen, `m-${SEEN_MAIL_MAX}`)).toBe(true);
    expect(seen.size).toBe(SEEN_MAIL_MAX);
    expect(seen.has("m-0")).toBe(false);
    expect(seen.has("m-1")).toBe(true);
    expect(seen.has(`m-${SEEN_MAIL_MAX}`)).toBe(true);
  });
});

describe("TabBar createSelector", () => {
  it("updates only the previously active and newly active tabs", async () => {
    const [activeCwd, setActiveCwd] = createSignal("/a");
    const tabs = [
      { cwd: "/a", label: "Alpha" },
      { cwd: "/b", label: "Beta" },
      { cwd: "/c", label: "Gamma" },
    ] as Parameters<typeof TabBar>[0]["tabs"];

    const container = mount(() =>
      createComponent(TabBar, {
        tabs,
        get activeCwd() {
          return activeCwd();
        },
        onActivate: (cwd) => setActiveCwd(cwd),
        onClose: () => {},
      }),
    );

    const tabEls = [...container.querySelectorAll(".tab")];
    expect(tabEls).toHaveLength(3);
    const [tabA, tabB, tabC] = tabEls;

    const cMutations: MutationRecord[] = [];
    const observer = new MutationObserver((records) => {
      cMutations.push(...records);
    });
    observer.observe(tabC, { attributes: true, subtree: true });
    cleanups.push(() => observer.disconnect());

    expect(tabA.classList.contains("active")).toBe(true);
    expect(tabA.querySelector(".tab-name")?.getAttribute("aria-current")).toBe(
      "true",
    );

    setActiveCwd("/b");
    await Promise.resolve();

    expect(tabA.classList.contains("active")).toBe(false);
    expect(
      tabA.querySelector(".tab-name")?.getAttribute("aria-current"),
    ).toBeNull();
    expect(tabB.classList.contains("active")).toBe(true);
    expect(tabB.querySelector(".tab-name")?.getAttribute("aria-current")).toBe(
      "true",
    );
    expect(tabC.classList.contains("active")).toBe(false);
    expect(cMutations).toHaveLength(0);
  });
});
