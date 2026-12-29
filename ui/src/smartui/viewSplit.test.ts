// @vitest-environment jsdom
import { afterEach, describe, expect, it } from "vitest";
import { createComponent } from "solid-js";
import { render } from "solid-js/web";
import { SmartUIContext } from "./context";
import {
  Feed,
  recordSeenId as feedViewRecordSeenId,
  SEEN_MAIL_MAX as feedViewSeenMax,
} from "./FeedView";
import { FEED_PATH } from "./feed";
import * as feedSeen from "./feedSeen";
import { DatasetStore } from "./live";
import { Telemetry } from "./TelemetryView";
import type { SpecNode } from "./types";
import type { FrameListener, Transport, WireFrame } from "../transport/types";

class FakeTransport implements Transport {
  readonly sent: WireFrame[] = [];
  private readonly listeners = new Set<FrameListener>();

  connect(): void {}
  close(): void {}
  send(frame: WireFrame | string): void {
    this.sent.push(
      typeof frame === "string" ? (JSON.parse(frame) as WireFrame) : frame,
    );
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
let store: DatasetStore;

function setup(transport: FakeTransport): void {
  store = new DatasetStore(transport);
  cleanups.push(() => store.dispose());
}

function mount(
  component: typeof Feed | typeof Telemetry,
  node: SpecNode,
): HTMLDivElement {
  const container = document.createElement("div");
  document.body.append(container);
  const dispose = render(
    () =>
      createComponent(SmartUIContext.Provider, {
        value: { store },
        get children() {
          return createComponent(component, { node });
        },
      }),
    container,
  );
  cleanups.push(() => {
    dispose();
    container.remove();
  });
  return container;
}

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

afterEach(() => {
  while (cleanups.length) cleanups.pop()?.();
  document.body.innerHTML = "";
  localStorage.clear();
});

describe("split SmartUI view modules", () => {
  it("keeps feedSeen helpers identical to the FeedView re-exports", () => {
    expect(feedViewRecordSeenId).toBe(feedSeen.recordSeenId);
    expect(feedViewSeenMax).toBe(feedSeen.SEEN_MAIL_MAX);

    const seen = new Set<string>();
    expect(feedSeen.recordSeenId(seen, "a", 2)).toBe(true);
    expect(feedSeen.recordSeenId(seen, "b", 2)).toBe(true);
    expect(feedSeen.recordSeenId(seen, "a", 2)).toBe(false);
    expect(feedSeen.recordSeenId(seen, "c", 2)).toBe(true);
    expect([...seen]).toEqual(["b", "c"]);
    // Non-positive max falls back to the bounded default, never unbounded.
    expect(feedSeen.recordSeenId(seen, "d", 0)).toBe(true);
    expect(seen.size).toBe(3);
  });

  it("filters FeedView rows without recreating surviving row DOM", async () => {
    const transport = new FakeTransport();
    setup(transport);
    const ev1 = {
      ts: "2026-12-01T00:00:01Z",
      kind: "task.done",
      correlation_id: "c1",
      summary: "alpha",
    };
    const ev2 = {
      ts: "2026-12-01T00:00:02Z",
      kind: "task.failed",
      correlation_id: "c2",
      summary: "beta",
    };
    const container = mount(Feed, {
      type: "activity-feed",
      searchable: true,
      reactions: true,
    });
    emitSnapshotsFor(transport, { [FEED_PATH]: [ev1, ev2] });
    await Promise.resolve();

    const rows = [...container.querySelectorAll(".sui-tl-item")];
    expect(rows).toHaveLength(2);
    expect(rows[0].textContent).toContain("beta");
    expect(rows[1].textContent).toContain("alpha");

    const errorChip = [
      ...container.querySelectorAll<HTMLButtonElement>(".sui-feed-tone"),
    ].find((b) => b.textContent === "errors only");
    expect(errorChip).toBeDefined();
    errorChip?.click();
    const narrowed = [...container.querySelectorAll(".sui-tl-item")];
    expect(narrowed).toHaveLength(1);
    expect(narrowed[0]).toBe(rows[0]);
    expect(errorChip?.getAttribute("aria-pressed")).toBe("true");
    errorChip?.click();
    const restored = [...container.querySelectorAll(".sui-tl-item")];
    expect(restored).toHaveLength(2);

    const search =
      container.querySelector<HTMLInputElement>(".sui-feed-search");
    expect(search).not.toBeNull();
    if (search) {
      search.value = "alpha";
      search.dispatchEvent(new Event("input", { bubbles: true }));
    }
    // Debounce uses a real timer; the filter only fires after it elapses.
    await new Promise((resolve) => setTimeout(resolve, 160));
    const searched = [...container.querySelectorAll(".sui-tl-item")];
    expect(searched).toHaveLength(1);
    expect(searched[0]).toBe(restored[1]);
  });

  it("emits mailbox-delivered host events once per correlation id", async () => {
    const transport = new FakeTransport();
    setup(transport);
    const delivered: string[][] = [];
    const onDelivered = (e: Event): void => {
      delivered.push((e as CustomEvent<{ ids: string[] }>).detail.ids);
    };
    document.addEventListener("kervan:mailbox-delivered", onDelivered);
    cleanups.push(() =>
      document.removeEventListener("kervan:mailbox-delivered", onDelivered),
    );

    const ev1 = {
      ts: "2026-12-01T00:00:01Z",
      kind: "mailbox.delivered",
      correlation_id: "m1",
    };
    const ev2 = {
      ts: "2026-12-01T00:00:02Z",
      kind: "mailbox.delivered",
      correlation_id: "m2",
    };
    mount(Feed, { type: "activity-feed" });
    emitSnapshotsFor(transport, { [FEED_PATH]: [ev1] });
    await Promise.resolve();
    transport.emit({
      type: "data",
      op: "update",
      path: FEED_PATH,
      body: [ev1, ev2],
    });

    expect(delivered).toEqual([["m1"], ["m2"]]);
  });

  it("releases the rotating-feed watch when FeedView unmounts", async () => {
    const transport = new FakeTransport();
    setup(transport);
    mount(Feed, { type: "activity-feed" });
    emitSnapshotsFor(transport, { [FEED_PATH]: [] });
    await Promise.resolve();
    expect(transport.sent.some((f) => f.op === "unwatch")).toBe(false);
    cleanups.pop()?.();
    expect(
      transport.sent.some((f) => f.op === "unwatch" && f.path === FEED_PATH),
    ).toBe(true);
  });

  it("renders Telemetry rows and rescales token bars reactively", async () => {
    const transport = new FakeTransport();
    setup(transport);
    const rollup = {
      ts: "2026-12-01T00:00:03Z",
      kind: "task.completed",
      agent: "team-rollup",
      tokens_total: 100,
      cost_usd: 0.01,
      duration_ms: 1200,
      agents: 2,
      agents_detail: [{ agent: "worker-a" }],
    };
    const fixture = {
      ts: "2026-12-01T00:00:01Z",
      kind: "fixture.run.end",
      reason: "fixture 'demo' run r1",
      tokens_used: 50,
      cost_usd: 0.005,
      duration_ms: 400,
      summary: "fixture summary",
    };
    const container = mount(Telemetry, { type: "telemetry" });
    emitSnapshotsFor(transport, { [FEED_PATH]: [fixture, rollup] });
    await Promise.resolve();

    expect(container.textContent).toContain("1 run");
    expect(container.textContent).toContain("team rollup");
    expect(container.textContent).toContain("2 agents");
    expect(container.textContent).toContain("fixture runs");
    expect(container.textContent).toContain("fixture summary");
    const barWidths = (): string[] =>
      [...container.querySelectorAll<HTMLElement>(".sui-progress-fill")].map(
        (el) => el.style.width,
      );
    expect(barWidths()).toEqual(["100%", "0%", "50%"]);

    const biggerRollup = {
      ...rollup,
      ts: "2026-12-01T00:00:04Z",
      tokens_total: 200,
    };
    transport.emit({
      type: "data",
      op: "update",
      path: FEED_PATH,
      body: [fixture, rollup, biggerRollup],
    });
    expect(container.textContent).toContain("2 runs");
    expect(barWidths()).toEqual(["100%", "0%", "50%", "0%", "25%"]);
  });
});
