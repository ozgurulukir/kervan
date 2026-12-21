/**
 * Graph inspector drawer models (#1239, successor of the inspector
 * half of `graphVisualizer.js`).
 *
 * Clicking a rendered SVG node resolves to a causal node, a team
 * agent, or a generic fallback; each becomes labelled rows the Solid
 * drawer renders as text. Node matching is whole-token (see
 * `nodeIdMatches`) so `agent_1` never opens `agent_10`'s drawer.
 */
import { displayOf } from "./model";
import type { GraphNode } from "./causalGraph";
import { exactTextMatch, nodeIdMatches } from "./mermaidEscape";
import type { TeamAgent, TeamDef, TeamStatuses } from "./teamGraph";
import { teamStatusOf } from "./teamGraph";

export interface InspectorRow {
  label: string;
  value: string;
}

export interface InspectorModel {
  title: string;
  badge: string;
  badgeClass: string;
  rows: InspectorRow[];
}

function row(label: string, value: unknown): InspectorRow | null {
  if (value === undefined || value === null || value === "") return null;
  return { label, value: displayOf(value) };
}

export function causalInspector(node: GraphNode): InspectorModel {
  const isStale = Boolean(node.is_stale || node.is_root_cause);
  const badge = node.is_root_cause
    ? "Root Cause (Stale)"
    : isStale
      ? "Stale"
      : "Fresh";
  const meta = node.metadata ?? {};
  const notes = Array.isArray(meta.notes)
    ? (meta.notes as unknown[]).map((n) => displayOf(n)).join("; ")
    : undefined;
  const rows: InspectorRow[] = [
    row("Identifier", node.id),
    row("Sequence", meta.seq),
    row("Relation", meta.relation),
    row("Description", meta.description),
    row("Causation ID", meta.causation_id),
    row("Notes", notes),
  ].filter((r): r is InspectorRow => r !== null);
  return {
    title: "Node: " + (node.label || node.id),
    badge,
    badgeClass: isStale ? "stale" : "fresh",
    rows,
  };
}

export function agentInspector(
  agent: TeamAgent,
  liveStatuses: TeamStatuses,
): InspectorModel {
  const status = teamStatusOf(agent, liveStatuses);
  const badgeClass =
    status === "running"
      ? "running"
      : status === "completed"
        ? "completed"
        : status === "failed"
          ? "failed"
          : "";
  const rows: InspectorRow[] = [
    row("Agent ID", agent.id),
    row("Name", agent.name),
    row("Task Prompt", agent.prompt),
    row(
      "Dependencies",
      agent.dependencies && agent.dependencies.length > 0
        ? agent.dependencies.join(", ")
        : undefined,
    ),
  ].filter((r): r is InspectorRow => r !== null);
  return {
    title: "Agent: " + (agent.name || agent.id),
    badge: status,
    badgeClass,
    rows,
  };
}

export function genericInspector(
  rawId: string,
  nodeText: string,
): InspectorModel {
  return {
    title: "Node Details",
    badge: "",
    badgeClass: "",
    rows: [
      { label: "Node Text", value: nodeText },
      { label: "Element ID", value: rawId },
    ],
  };
}

export type InspectorHit =
  | { kind: "causal"; node: GraphNode }
  | { kind: "agent"; agent: TeamAgent }
  | { kind: "generic"; rawId: string; text: string };

/** Resolve a clicked SVG node (`rawId`, visible text) to an inspector hit. */
export function findInspectorHit(args: {
  mode: "causal" | "team";
  nodes: readonly GraphNode[];
  teamDef: TeamDef | null;
  rawNodeId: string;
  nodeText: string;
}): InspectorHit {
  const { mode, nodes, teamDef, rawNodeId, nodeText } = args;
  if (mode === "causal") {
    for (const node of nodes) {
      if (
        nodeIdMatches(rawNodeId, node.id) ||
        exactTextMatch(nodeText, node.label, node.id)
      ) {
        return { kind: "causal", node };
      }
    }
  }
  if (mode === "team" && teamDef) {
    for (const agent of teamDef.agents ?? []) {
      if (
        nodeIdMatches(rawNodeId, agent.id) ||
        exactTextMatch(nodeText, agent.name, agent.id)
      ) {
        return { kind: "agent", agent };
      }
    }
  }
  return { kind: "generic", rawId: rawNodeId, text: nodeText };
}

export function inspectorForHit(
  hit: InspectorHit,
  liveStatuses: TeamStatuses,
): InspectorModel {
  if (hit.kind === "causal") return causalInspector(hit.node);
  if (hit.kind === "agent") return agentInspector(hit.agent, liveStatuses);
  return genericInspector(hit.rawId, hit.text);
}
