import { createRoot } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import { FakeTransport } from "./fakeTransport";
import { createGraphController } from "./graphController";
import type { MermaidLike, SvgSanitizer } from "./svgSanitize";

const fakeMermaid: MermaidLike = {
  render: async (id, code) => ({ svg: `<svg data-id="${id}">${code}</svg>` }),
};
const loadMermaid = async (): Promise<MermaidLike> => fakeMermaid;
const sanitizer: SvgSanitizer = { sanitize: (svg) => svg };

function flush(): Promise<void> {
  return new Promise((resolve) => setTimeout(resolve, 0));
}

afterEach(() => {
  vi.useRealTimers();
});

describe("createGraphController", () => {
  it("renders a causal graph from a catalogWhy reply", async () => {
    await createRoot(async (dispose) => {
      const t = new FakeTransport();
      const graph = createGraphController(t, loadMermaid, sanitizer);
      graph.fetchCausal("urn:artifact:9");
      expect(t.sent).toContainEqual({
        action: "rpc",
        method: "catalogWhy",
        params: { urn_or_path: "urn:artifact:9" },
      });
      expect(t.sent).toContainEqual({
        action: "rpc",
        method: "catalogHistory",
        params: { urn_or_path: "urn:artifact:9", limit: 100 },
      });
      t.emit({
        type: "rpcResult",
        method: "catalogWhy",
        data: {
          target_urn: "urn:artifact:9",
          is_stale: true,
          chain: [{ node: "act-1", relation: "WasInvalidatedBy", seq: 4 }],
        },
      });
      await flush();
      expect(graph.svgHtml()).toContain("graph TD");
      expect(graph.mermaidCode()).toContain("invalidated by (seq 4)");
      expect(graph.errorText()).toBeNull();
      graph.dispose();
      dispose();
    });
  });

  it("shows the source instead of svg when sanitization is unavailable", async () => {
    await createRoot(async (dispose) => {
      const t = new FakeTransport();
      const graph = createGraphController(t, loadMermaid, null);
      t.emit({
        type: "rpcResult",
        method: "catalogWhy",
        data: { target_urn: "urn:x:1", chain: [] },
      });
      await flush();
      expect(graph.svgHtml()).toBeNull();
      expect(graph.errorText()).toMatch(/sanitizer unavailable/);
      expect(graph.mermaidCode()).toContain("graph TD");
      graph.dispose();
      dispose();
    });
  });

  it("tracks history bounds and debounces scrub dispatches", async () => {
    vi.useFakeTimers();
    await createRoot(async (dispose) => {
      const t = new FakeTransport();
      const graph = createGraphController(t, loadMermaid, sanitizer);
      t.emit({
        type: "rpcResult",
        method: "catalogHistory",
        data: { events: [{ seq: 2 }, { seq: 9 }] },
      });
      expect(graph.minSeq()).toBe(2);
      expect(graph.maxSeq()).toBe(9);
      graph.fetchCausal("urn:x:1");
      t.sent.length = 0;
      graph.dispatchScrub(5);
      graph.dispatchScrub(6);
      expect(t.sent).toEqual([]);
      vi.advanceTimersByTime(150);
      expect(t.sent).toEqual([
        {
          action: "rpc",
          method: "catalogWhy",
          params: { urn_or_path: "urn:x:1", at: "6" },
        },
      ]);
      expect(graph.currentSeq()).toBe(6);
      graph.dispose();
      dispose();
    });
  });

  it("picks the running team and folds teamEvent statuses", async () => {
    await createRoot(async (dispose) => {
      const t = new FakeTransport();
      const graph = createGraphController(t, loadMermaid, sanitizer);
      graph.switchMode("team");
      expect(t.sent).toContainEqual({ action: "rpc", method: "teamList" });
      t.emit({
        type: "rpcResult",
        method: "teamList",
        data: {
          teams: [
            { status: "completed", agents: [{ id: "old" }] },
            {
              status: "running",
              agents: [{ id: "a1", name: "One", dependencies: [] }],
            },
          ],
        },
      });
      await flush();
      expect(graph.teamBadge()).toEqual({ text: "running", active: true });
      expect(graph.svgHtml()).toContain("a1");
      t.emit({
        type: "teamEvent",
        method: "team/agent_completed",
        data: { agent_id: "a1", success: true },
      });
      await flush();
      expect(graph.mermaidCode()).toContain("status_completed");
      graph.dispose();
      dispose();
    });
  });

  it("refetches on catalogEvent only at live head", async () => {
    await createRoot(async (dispose) => {
      const t = new FakeTransport();
      const graph = createGraphController(t, loadMermaid, sanitizer);
      graph.fetchCausal("urn:x:1");
      t.sent.length = 0;
      t.emit({ type: "catalogEvent", data: {} });
      expect(t.sent.map((f) => f.method)).toEqual([
        "catalogWhy",
        "catalogHistory",
      ]);
      t.sent.length = 0;
      graph.dispatchScrub(3);
      t.emit({ type: "catalogEvent", data: {} });
      expect(t.sent).toEqual([]);
      graph.dispose();
      dispose();
    });
  });

  it("stops reacting after dispose", async () => {
    await createRoot(async (dispose) => {
      const t = new FakeTransport();
      const graph = createGraphController(t, loadMermaid, sanitizer);
      const listenersBefore = t.listenerCount();
      graph.dispose();
      expect(t.listenerCount()).toBeLessThan(listenersBefore);
      t.emit({
        type: "rpcResult",
        method: "catalogWhy",
        data: { target_urn: "urn:x:1", chain: [] },
      });
      await flush();
      expect(graph.svgHtml()).toBeNull();
      dispose();
    });
  });
});
