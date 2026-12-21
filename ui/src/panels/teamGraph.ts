/**
 * Team DAG graph model (#1239, successor of the `generateTeamMermaid`
 * half of `graphVisualizer.js`).
 *
 * Only the five declared classDefs are valid Mermaid class suffixes
 * (#768): an unknown daemon/agent status degrades to `pending`
 * instead of emitting `:::status_running|x` and breaking the parse.
 * Live `teamEvent` frames fold into a status map the generator
 * overlays on the team's declared agent statuses.
 */
import { asArray, asRecord, textOf } from "./model";
import { escapeMermaidId, escapeMermaidLabel } from "./mermaidEscape";

export interface TeamAgent {
  id: string;
  name?: string;
  status?: string;
  prompt?: string;
  dependencies?: string[];
}

export interface TeamDef {
  agents?: TeamAgent[];
  status?: string;
}

export type TeamStatuses = Record<string, string>;

export const KNOWN_TEAM_STATUSES = [
  "pending",
  "running",
  "completed",
  "failed",
  "skipped",
] as const;

export function teamStatusOf(agent: TeamAgent, live: TeamStatuses): string {
  const raw = live[agent.id] || agent.status || "pending";
  return (KNOWN_TEAM_STATUSES as readonly string[]).includes(raw)
    ? raw
    : "pending";
}

const CLASS_DEFS = [
  "  classDef status_pending fill:#f1f3f4,stroke:#5f6368,stroke-width:1px,color:#3c4043;",
  "  classDef status_running fill:#e8f0fe,stroke:#1a73e8,stroke-width:2px,color:#174ea6;",
  "  classDef status_completed fill:#e6f4ea,stroke:#137333,stroke-width:2px,color:#0d652d;",
  "  classDef status_failed fill:#fce8e6,stroke:#c5221f,stroke-width:2px,color:#a50e0e;",
  "  classDef status_skipped fill:#fef7e0,stroke:#f9ab00,stroke-width:1px,color:#b06000;",
];

export function generateTeamMermaid(
  teamDef: TeamDef | null | undefined,
  liveStatuses: TeamStatuses = {},
): string {
  if (
    !teamDef ||
    !Array.isArray(teamDef.agents) ||
    teamDef.agents.length === 0
  ) {
    return (
      'graph LR\n  emptyTeam["No active team"]:::status_pending\n' +
      CLASS_DEFS[0]
    );
  }
  const lines = ["graph LR", "  %% Agent Nodes"];
  for (const agent of teamDef.agents) {
    const status = teamStatusOf(agent, liveStatuses);
    const agentId = escapeMermaidId(agent.id);
    const agentName = escapeMermaidLabel(agent.name || agent.id);
    lines.push(
      "  " +
        agentId +
        '["' +
        agentName +
        "<br/><i>" +
        status +
        '</i>"]:::status_' +
        status,
    );
  }
  lines.push("  %% Dependencies");
  for (const agent of teamDef.agents) {
    const agentId = escapeMermaidId(agent.id);
    for (const dep of agent.dependencies ?? []) {
      lines.push("  " + escapeMermaidId(dep) + " --> " + agentId);
    }
  }
  lines.push(...CLASS_DEFS);
  return lines.join("\n");
}

/**
 * Pick the team to draw from a `teamList` reply: an explicit `team`
 * wins, else a live run, else the daemon-ordered (newest-first) head.
 */
export function pickTeam(data: unknown): TeamDef | null {
  const record = asRecord(data);
  if (!record) return null;
  const direct = asRecord(record.team) as TeamDef | null;
  if (direct && Array.isArray(direct.agents) && direct.agents.length > 0) {
    return normalizeTeam(direct);
  }
  const teams = asArray(record.teams).filter(
    (t): t is TeamDef => asRecord(t) !== null,
  );
  const team = teams.find((t) => t.status === "running") ?? teams[0] ?? null;
  if (!team || !Array.isArray(team.agents) || team.agents.length === 0) {
    return null;
  }
  return normalizeTeam(team);
}

function normalizeTeam(team: TeamDef): TeamDef {
  return {
    ...team,
    agents: (team.agents ?? []).filter(
      (a) => asRecord(a) !== null && typeof a.id === "string",
    ),
  };
}

export interface TeamEventEffect {
  statuses: TeamStatuses;
  /** Badge text when the event changes the run-level status, else null. */
  badge: string | null;
  badgeActive: boolean;
}

/**
 * Fold one `teamEvent` frame (`team/started`, `team/wave_started`,
 * `team/agent_progress`, `team/agent_completed`, `team/completed`)
 * into the live-status map. Unknown methods are a no-op copy.
 */
export function applyTeamEvent(
  current: TeamStatuses,
  method: string,
  data: unknown,
): TeamEventEffect {
  const record = asRecord(data) ?? {};
  const agentIds = asArray(record.agent_ids).filter(
    (id): id is string => typeof id === "string",
  );
  switch (method) {
    case "team/started":
      return { statuses: {}, badge: "Running", badgeActive: true };
    case "team/wave_started": {
      const statuses = { ...current };
      for (const id of agentIds) statuses[id] = "running";
      return { statuses, badge: null, badgeActive: false };
    }
    case "team/agent_progress": {
      const id = textOf(record.agent_id);
      return {
        statuses: id ? { ...current, [id]: "running" } : { ...current },
        badge: null,
        badgeActive: false,
      };
    }
    case "team/agent_completed": {
      const id = textOf(record.agent_id);
      return {
        statuses: id
          ? { ...current, [id]: record.success ? "completed" : "failed" }
          : { ...current },
        badge: null,
        badgeActive: false,
      };
    }
    case "team/completed":
      return {
        statuses: { ...current },
        badge: record.success ? "Completed" : "Failed",
        badgeActive: false,
      };
    default:
      return { statuses: { ...current }, badge: null, badgeActive: false };
  }
}
