import { describe, expect, it } from "vitest";
import type { GraphNode } from "./causalGraph";
import {
  agentInspector,
  causalInspector,
  findInspectorHit,
  genericInspector,
  inspectorForHit,
} from "./graphInspector";

const NODE: GraphNode = {
  id: "urn:artifact:7",
  label: "7",
  kind: "Entity",
  is_stale: true,
  metadata: { seq: 3, relation: "WasDerivedFrom", causation_id: "c9" },
};

describe("causalInspector", () => {
  it("badges stale nodes and keeps only populated rows", () => {
    const model = causalInspector(NODE);
    expect(model.title).toBe("Node: 7");
    expect(model.badge).toBe("Stale");
    expect(model.badgeClass).toBe("stale");
    expect(model.rows.map((r) => r.label)).toEqual([
      "Identifier",
      "Sequence",
      "Relation",
      "Causation ID",
    ]);
  });

  it("badges root causes and fresh nodes", () => {
    expect(causalInspector({ ...NODE, is_root_cause: true }).badge).toBe(
      "Root Cause (Stale)",
    );
    expect(causalInspector({ id: "x", label: "x", kind: "Entity" }).badge).toBe(
      "Fresh",
    );
  });
});

describe("agentInspector / genericInspector", () => {
  it("shows live status, prompt, and dependencies", () => {
    const model = agentInspector(
      { id: "a1", name: "One", prompt: "do it", dependencies: ["a0"] },
      { a1: "running" },
    );
    expect(model.title).toBe("Agent: One");
    expect(model.badge).toBe("running");
    expect(model.badgeClass).toBe("running");
    expect(model.rows.map((r) => r.label)).toEqual([
      "Agent ID",
      "Name",
      "Task Prompt",
      "Dependencies",
    ]);
  });

  it("keeps raw id and text for unknown nodes", () => {
    expect(genericInspector("raw-1", "hello")).toEqual({
      title: "Node Details",
      badge: "",
      badgeClass: "",
      rows: [
        { label: "Node Text", value: "hello" },
        { label: "Element ID", value: "raw-1" },
      ],
    });
  });
});

describe("findInspectorHit", () => {
  it("resolves causal nodes by whole-token id, not prefix", () => {
    const hit = findInspectorHit({
      mode: "causal",
      nodes: [NODE],
      teamDef: null,
      rawNodeId: "mermaid-graph-urn_artifact_7-3",
      nodeText: "7",
    });
    expect(hit.kind).toBe("causal");
    const miss = findInspectorHit({
      mode: "causal",
      nodes: [NODE],
      teamDef: null,
      rawNodeId: "mermaid-graph-urn_artifact_70-3",
      nodeText: "70",
    });
    expect(miss.kind).toBe("generic");
  });

  it("resolves team agents in team mode and falls back generically", () => {
    const teamDef = { agents: [{ id: "a1", name: "One" }] };
    const hit = findInspectorHit({
      mode: "team",
      nodes: [],
      teamDef,
      rawNodeId: "x-a1-0",
      nodeText: "One",
    });
    expect(hit).toEqual({ kind: "agent", agent: { id: "a1", name: "One" } });
    const model = inspectorForHit(hit, { a1: "completed" });
    expect(model.badge).toBe("completed");
  });
});
