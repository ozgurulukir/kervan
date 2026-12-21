import { describe, expect, it } from "vitest";
import { normalizeWhyToGraph, whyDataOf } from "./causalGraph";
import { generateCausalMermaid } from "./causalMermaid";
import { historyBounds, timestampForSeq } from "./graphHistory";

describe("normalizeWhyToGraph", () => {
  it("passes a ready graph through untouched", () => {
    const graph = {
      nodes: [{ id: "a", label: "A", kind: "Entity" }],
      edges: [{ from: "a", to: "b" }],
    };
    expect(normalizeWhyToGraph(graph)).toEqual(graph);
  });

  it("returns an empty graph for malformed input", () => {
    expect(normalizeWhyToGraph(null)).toEqual({ nodes: [], edges: [] });
    expect(normalizeWhyToGraph({})).toEqual({ nodes: [], edges: [] });
  });

  it("normalizes a catalogWhy chain with derived/generated relations", () => {
    const graph = normalizeWhyToGraph({
      target_urn: "urn:artifact:9",
      is_stale: true,
      chain: [
        { node: "urn:artifact:7", relation: "WasDerivedFrom", seq: 3 },
        { node: "act-run-1", relation: "WasGeneratedBy", seq: 2 },
        {
          node: "agent-worker",
          relation: "SomethingElse",
          description: "did it",
        },
      ],
    });
    expect(graph.nodes.map((n) => n.id)).toEqual([
      "urn:artifact:9",
      "urn:artifact:7",
      "act-run-1",
      "agent-worker",
    ]);
    expect(graph.nodes[0]).toMatchObject({ kind: "Entity", is_stale: true });
    expect(graph.nodes[1]?.kind).toBe("Entity");
    expect(graph.nodes[2]?.kind).toBe("Activity");
    expect(graph.nodes[3]?.kind).toBe("Agent");
    expect(graph.edges.map((e) => e.kind)).toEqual([
      "WasDerivedFrom",
      "WasGeneratedBy",
      "WasInvalidatedBy",
    ]);
    expect(graph.edges[2]?.label).toBe("did it");
  });

  it("appends the root cause with its seq label", () => {
    const graph = normalizeWhyToGraph({
      target_urn: "urn:artifact:9",
      is_stale: true,
      chain: [{ node: "act-1", relation: "WasInvalidatedBy", seq: 5 }],
      root_cause: "urn:artifact:1",
      root_seq: 1,
    });
    const root = graph.nodes.find((n) => n.id === "urn:artifact:1");
    expect(root).toMatchObject({ is_root_cause: true, kind: "Entity" });
    expect(graph.edges.at(-1)).toMatchObject({
      to: "urn:artifact:1",
      label: "root cause (seq 1)",
    });
  });

  it("marks a stale target with an empty chain as its own root cause", () => {
    const graph = normalizeWhyToGraph({
      target_urn: "urn:artifact:9",
      is_stale: true,
      chain: [],
      root_cause: "urn:artifact:9",
    });
    expect(graph.nodes[0]?.is_root_cause).toBe(true);
  });
});

describe("whyDataOf", () => {
  it("rejects non-objects and drops chain steps without a node", () => {
    expect(whyDataOf(null)).toBeNull();
    expect(whyDataOf("x")).toBeNull();
    const why = whyDataOf({
      target_urn: "urn:x:1",
      chain: [{ node: "act-1" }, { nope: true }, "junk"],
    });
    expect(why?.chain).toEqual([{ node: "act-1" }]);
  });
});

describe("generateCausalMermaid", () => {
  it("renders the empty placeholder for no graph data", () => {
    const code = generateCausalMermaid(null);
    expect(code).toContain("graph TD");
    expect(code).toContain("No graph data");
  });

  it("emits kind classes and relation arrows", () => {
    const code = generateCausalMermaid({
      target_urn: "urn:artifact:9",
      is_stale: true,
      chain: [{ node: "act-1", relation: "WasInvalidatedBy", seq: 4 }],
    });
    expect(code).toContain("staleNode");
    expect(code).toContain("-.->|invalidated by (seq 4)|");
    expect(code).toContain("activityNode");
    expect(code).toContain("classDef freshNode");
  });

  it("escapes labels so a pipe cannot break the parse", () => {
    const code = generateCausalMermaid({
      nodes: [{ id: "a", label: "x|y", kind: "Entity" }],
      edges: [],
    });
    expect(code).toContain("x#124;y");
    expect(code).not.toContain('["x|y"]');
  });
});

describe("historyBounds / timestampForSeq", () => {
  it("derives min/max seq from numeric events only", () => {
    const bounds = historyBounds({
      events: [{ seq: 5 }, { seq: 2 }, { seq: "x" }, null],
    });
    expect(bounds).toMatchObject({ minSeq: 2, maxSeq: 5 });
    expect(bounds?.events).toHaveLength(3);
    expect(historyBounds({ events: [] })).toBeNull();
    expect(historyBounds(null)).toBeNull();
  });

  it("falls back to 1 when no numeric seqs exist", () => {
    expect(historyBounds({ events: [{ recorded_at: "t" }] })).toMatchObject({
      minSeq: 1,
      maxSeq: 1,
    });
  });

  it("returns the recorded_at string for a seq, empty when absent", () => {
    const events = [{ seq: 1, recorded_at: "not-a-date" }];
    expect(timestampForSeq(events, 1)).toBe("not-a-date");
    expect(timestampForSeq(events, 9)).toBe("");
  });
});
