/**
 * Visualizer module for BaoClaw Web Gateway.
 * Generates Mermaid syntax for W3C PROV Causality Graphs and Multi-Agent Task DAGs.
 */

export type ProvKind = "Entity" | "Activity" | "Agent";

export interface CausalNode {
  id: string;
  label: string;
  kind: ProvKind;
  is_stale?: boolean;
  is_root_cause?: boolean;
  metadata?: Record<string, unknown>;
}

export interface CausalEdge {
  from: string;
  to: string;
  kind?:
    | "WasInvalidatedBy"
    | "WasDerivedFrom"
    | "WasGeneratedBy"
    | "CausedBy"
    | string;
  label?: string;
}

export interface CausalGraphData {
  nodes: CausalNode[];
  edges: CausalEdge[];
}

export interface CausalStepInput {
  seq?: number | null;
  node: string;
  relation: string;
  description?: string;
  causation_id?: string | null;
}

export interface WhyExplanationInput {
  target_urn: string;
  is_stale: boolean;
  root_cause?: string | null;
  root_seq?: number | null;
  root_causation_id?: string | null;
  chain?: CausalStepInput[];
  notes?: string[];
  nodes?: CausalNode[];
  edges?: CausalEdge[];
}

export interface TeamAgentDef {
  id: string;
  name?: string;
  role?: string;
  status?: string;
  prompt?: string;
  dependencies?: string[];
}

export interface TeamDefinition {
  id?: string;
  name?: string;
  task?: string;
  mode?: string;
  agents: TeamAgentDef[];
}

/**
 * Sanitize an identifier for use in Mermaid diagrams.
 * Replaces any character that is not alphanumeric or underscore with an underscore.
 * Prefixes leading digits with "n_".
 */
export function escapeMermaidId(id: string): string {
  if (!id) return "node";
  if (/[^\x00-\x7F]/.test(id)) {
    let hash = 0;
    for (let i = 0; i < id.length; i++) {
      hash = ((hash << 5) - hash + id.charCodeAt(i)) | 0;
    }
    return `n_${Math.abs(hash).toString(36)}`;
  }
  let sanitized = id.replace(/[^a-zA-Z0-9_]/g, "_");
  if (sanitized.replace(/_/g, "").length === 0) {
    let hash = 0;
    for (let i = 0; i < id.length; i++) {
      hash = ((hash << 5) - hash + id.charCodeAt(i)) | 0;
    }
    sanitized = `n_${Math.abs(hash).toString(36)}`;
  } else if (/^[0-9]/.test(sanitized)) {
    sanitized = `n_${sanitized}`;
  }
  return sanitized;
}

/**
 * Escape text for safe embedding in Mermaid labels.
 */
export function escapeMermaidLabel(text: string): string {
  if (!text) return "";
  return text
    .replace(/"/g, "#quot;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/\r?\n/g, "<br/>")
    .trim();
}

/**
 * Extract a concise human-readable name from a URN or identifier.
 */
function shortLabel(urnOrId: string): string {
  if (urnOrId.startsWith("urn:")) {
    const parts = urnOrId.split(":");
    return parts[parts.length - 1] || urnOrId;
  }
  return urnOrId;
}

/**
 * Normalize either explicit { nodes, edges } or a WhyExplanation payload
 * into a structured CausalGraphData representation.
 */
export function normalizeWhyToGraph(
  input: WhyExplanationInput | CausalGraphData,
): CausalGraphData {
  if (!input || typeof input !== "object") {
    return { nodes: [], edges: [] };
  }

  if (
    Array.isArray((input as CausalGraphData).nodes) &&
    Array.isArray((input as CausalGraphData).edges)
  ) {
    return {
      nodes: [...(input as CausalGraphData).nodes],
      edges: [...(input as CausalGraphData).edges],
    };
  }

  const why = input as WhyExplanationInput;
  if (!why.target_urn) {
    return { nodes: [], edges: [] };
  }
  const nodesMap = new Map<string, CausalNode>();
  const edges: CausalEdge[] = [];

  const targetUrn = why.target_urn;
  nodesMap.set(targetUrn, {
    id: targetUrn,
    label: shortLabel(targetUrn),
    kind: "Entity",
    is_stale: Boolean(why.is_stale),
    is_root_cause: Boolean(
      why.is_stale && (!why.chain || why.chain.length === 0) && why.root_cause,
    ),
    metadata: {
      urn: targetUrn,
      is_stale: why.is_stale,
      notes: why.notes,
    },
  });

  const chain = why.chain || [];
  let currentTarget = targetUrn;

  for (let i = 0; i < chain.length; i++) {
    const step = chain[i];
    const nodeId = step.node;
    const kind: ProvKind = nodeId.startsWith("urn:")
      ? "Entity"
      : nodeId.startsWith("act") || nodeId.startsWith("run")
        ? "Activity"
        : nodeId.startsWith("agent")
          ? "Agent"
          : "Activity";

    if (!nodesMap.has(nodeId)) {
      nodesMap.set(nodeId, {
        id: nodeId,
        label: shortLabel(nodeId),
        kind,
        is_stale: true,
        metadata: {
          seq: step.seq,
          relation: step.relation,
          description: step.description,
          causation_id: step.causation_id,
        },
      });
    }

    const rel = step.relation || "WasInvalidatedBy";
    let edgeKind = "WasInvalidatedBy";
    let edgeLabel = "invalidated by";

    if (/derived/i.test(rel)) {
      edgeKind = "WasDerivedFrom";
      edgeLabel = "derived from";
    } else if (/generated/i.test(rel)) {
      edgeKind = "WasGeneratedBy";
      edgeLabel = "generated by";
    } else if (/invalidated/i.test(rel)) {
      edgeKind = "WasInvalidatedBy";
      edgeLabel = step.seq
        ? `invalidated by (seq ${step.seq})`
        : "invalidated by";
    } else if (step.description) {
      edgeLabel = step.description;
    }

    edges.push({
      from: currentTarget,
      to: nodeId,
      kind: edgeKind,
      label: edgeLabel,
    });

    currentTarget = nodeId;
  }

  if (why.root_cause && !nodesMap.has(why.root_cause)) {
    const rootId = why.root_cause;
    const kind: ProvKind = rootId.startsWith("urn:") ? "Entity" : "Activity";
    nodesMap.set(rootId, {
      id: rootId,
      label: shortLabel(rootId),
      kind,
      is_stale: true,
      is_root_cause: true,
      metadata: {
        root_cause: true,
        seq: why.root_seq,
        causation_id: why.root_causation_id,
      },
    });

    edges.push({
      from: currentTarget,
      to: rootId,
      kind: "WasInvalidatedBy",
      label: why.root_seq ? `root cause (seq ${why.root_seq})` : "root cause",
    });
  }

  return {
    nodes: Array.from(nodesMap.values()),
    edges,
  };
}

/**
 * Generate Mermaid flowchart syntax (graph TD) from W3C PROV causal explanation data.
 */
export function generateCausalMermaid(
  input: WhyExplanationInput | CausalGraphData,
): string {
  const graph = normalizeWhyToGraph(input);
  if (graph.nodes.length === 0) {
    return 'graph TD\n  emptyNode["No graph data"]:::freshNode\n  classDef freshNode fill:#e6f4ea,stroke:#137333,stroke-width:2px,color:#0d652d;';
  }
  const lines: string[] = ["graph TD", "  %% Node definitions"];

  for (const node of graph.nodes) {
    const id = escapeMermaidId(node.id);
    const label = escapeMermaidLabel(node.label || node.id);

    if (node.kind === "Entity") {
      const cls =
        node.is_stale || node.is_root_cause ? "staleNode" : "freshNode";
      lines.push(`  ${id}["📄 ${label}"]:::${cls}`);
    } else if (node.kind === "Activity") {
      lines.push(`  ${id}{{"⚡ ${label}"}}:::activityNode`);
    } else if (node.kind === "Agent") {
      lines.push(`  ${id}(["🤖 ${label}"]):::agentNode`);
    } else {
      lines.push(`  ${id}["${label}"]:::freshNode`);
    }
  }

  lines.push("  %% Edges");
  for (const edge of graph.edges) {
    const fromId = escapeMermaidId(edge.from);
    const toId = escapeMermaidId(edge.to);
    const rawKind = edge.kind || "";
    const rawLabel = edge.label ? escapeMermaidLabel(edge.label) : "";

    if (rawKind === "WasInvalidatedBy" || /invalidated/i.test(rawKind)) {
      const lbl = rawLabel || "invalidated by";
      lines.push(`  ${fromId} -.->|${lbl}| ${toId}`);
    } else if (rawKind === "WasDerivedFrom" || /derived/i.test(rawKind)) {
      const lbl = rawLabel || "derived from";
      lines.push(`  ${fromId} -->|${lbl}| ${toId}`);
    } else if (rawKind === "WasGeneratedBy" || /generated/i.test(rawKind)) {
      const lbl = rawLabel || "generated by";
      lines.push(`  ${fromId} ==>|${lbl}| ${toId}`);
    } else if (rawLabel) {
      lines.push(`  ${fromId} -->|${rawLabel}| ${toId}`);
    } else {
      lines.push(`  ${fromId} --> ${toId}`);
    }
  }

  lines.push(
    "  classDef freshNode fill:#e6f4ea,stroke:#137333,stroke-width:2px,color:#0d652d;",
  );
  lines.push(
    "  classDef staleNode fill:#fce8e6,stroke:#c5221f,stroke-width:2px,color:#a50e0e;",
  );
  lines.push(
    "  classDef activityNode fill:#e8f0fe,stroke:#1a73e8,stroke-width:2px,color:#174ea6;",
  );
  lines.push(
    "  classDef agentNode fill:#fef7e0,stroke:#f9ab00,stroke-width:2px,color:#b06000;",
  );

  return lines.join("\n");
}

/**
 * Generate Mermaid flowchart syntax (graph LR) from an AgentTeam definition and active statuses.
 */
export function generateTeamMermaid(
  teamDef?: TeamDefinition | null,
  activeStatuses?: Record<string, string>,
): string {
  if (
    !teamDef ||
    !Array.isArray(teamDef.agents) ||
    teamDef.agents.length === 0
  ) {
    return 'graph LR\n  emptyTeam["No active team"]:::status_pending\n  classDef status_pending fill:#f1f3f4,stroke:#5f6368,stroke-width:1px,color:#3c4043;';
  }
  const lines: string[] = ["graph LR", "  %% Agent Nodes"];
  const agents = teamDef.agents;

  for (const agent of agents) {
    const status =
      (activeStatuses && activeStatuses[agent.id]) || agent.status || "pending";
    const agentId = escapeMermaidId(agent.id);
    const agentName = escapeMermaidLabel(agent.name || agent.id);
    lines.push(
      `  ${agentId}["${agentName}<br/><i>${status}</i>"]:::status_${status}`,
    );
  }

  lines.push("  %% Dependencies");
  for (const agent of agents) {
    const agentId = escapeMermaidId(agent.id);
    for (const dep of agent.dependencies || []) {
      const depId = escapeMermaidId(dep);
      lines.push(`  ${depId} --> ${agentId}`);
    }
  }

  lines.push(
    "  classDef status_pending fill:#f1f3f4,stroke:#5f6368,stroke-width:1px,color:#3c4043;",
  );
  lines.push(
    "  classDef status_running fill:#e8f0fe,stroke:#1a73e8,stroke-width:2px,color:#174ea6;",
  );
  lines.push(
    "  classDef status_completed fill:#e6f4ea,stroke:#137333,stroke-width:2px,color:#0d652d;",
  );
  lines.push(
    "  classDef status_failed fill:#fce8e6,stroke:#c5221f,stroke-width:2px,color:#a50e0e;",
  );
  lines.push(
    "  classDef status_skipped fill:#fef7e0,stroke:#f9ab00,stroke-width:1px,color:#b06000;",
  );

  return lines.join("\n");
}
