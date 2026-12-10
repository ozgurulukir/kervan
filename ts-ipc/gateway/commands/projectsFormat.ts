import type {
  ProjectSummary,
  RecentTeamSummary,
} from "../../protocol/payloads.js";
import type { ChannelFormatter } from "../formatters/index.js";
import type { ProjectInfo } from "../types.js";

/**
 * Map a wire `ProjectSummary` row to the gateway `ProjectInfo` shape
 * (#1005): active-team rows widen their optional fields to the required
 * `ActiveTeamSummary` ones with empty defaults.
 */
export function toProjectInfo(p: ProjectSummary): ProjectInfo {
  return {
    ...p,
    active_teams: p.active_teams?.map((t) => ({
      id: t.id,
      task: t.task ?? "",
      mode: t.mode ?? "",
      agent_count: t.agent_count ?? 0,
    })),
  };
}

export function formatProjectsMarkdown(
  projects: ProjectInfo[],
  current: string | undefined,
  fmt: ChannelFormatter,
): string {
  if (projects.length === 0)
    return "No projects registered. Use /projects new <path> [desc] to register one.";
  let out = `📁 ${fmt.bold("Registered Projects")} (${projects.length})\n\n`;
  for (let i = 0; i < projects.length; i++) {
    const p = projects[i];
    const isCurrent =
      current &&
      (p.id === current ||
        p.cwd === current ||
        p.name === current ||
        p.session_id === current);
    const marker = isCurrent ? " ⭐ (active)" : "";
    const name = p.name ?? p.id;
    const targetPath = p.cwd ?? p.path ?? "";

    // Two independent facts, both worth saying: a running team, and a workspace the
    // daemon cannot open (#788). The second is the one the operator cannot see from
    // the chat surface — a registered project that can never be opened.
    const facts: string[] = [];
    if (p.active_teams && p.active_teams.length > 0) {
      const teamIds = p.active_teams.map((t) => t.id).join(", ");
      facts.push(`⏳ Active Team (${teamIds})`);
    }
    if (p.exists === false) facts.push("⚠ Not openable");
    const statusBadge = facts.length > 0 ? facts.join(" · ") : "🟢 Idle";

    out += `${i + 1}. ${fmt.bold(name)} (${fmt.code(targetPath)}) — ${statusBadge}${marker}\n`;
    if (p.description) out += `   ${p.description}\n`;
  }
  const missing = projects.filter((p) => p.exists === false).length;
  if (missing > 0) {
    // Named per row above; counted once here, because "24 of 36" is the part
    // that makes the list readable as a problem rather than noise (#788).
    out += `\n⚠ ${missing} of ${projects.length} registered workspace${projects.length === 1 ? "" : "s"} cannot be opened from this host.\n`;
  }
  out += `\nUse ${fmt.code("/project focus <id|index>")} to switch, or ${fmt.code("/project status <id|index>")} for details.`;
  return fmt.truncate(out.trimEnd());
}

export function formatProjectStatusMarkdown(
  statusData: {
    project: {
      id: string;
      name?: string;
      cwd?: string;
      path?: string;
      description?: string;
      session_id?: string;
      /** Epoch number on the projectsStatus home branch, ISO string otherwise. */
      last_accessed?: string | number | null;
    };
    active_teams?: Array<{
      id: string;
      task?: string;
      mode?: string;
      agent_count?: number;
    }>;
    recent_teams?: RecentTeamSummary[];
  },
  fmt: ChannelFormatter,
): string {
  const { project } = statusData;
  const active_teams = statusData.active_teams ?? [];
  const recent_teams = statusData.recent_teams ?? [];
  const name = project.name ?? project.id;
  let out = `📁 ${fmt.bold("Project Details")}: ${fmt.bold(name)}\n\n`;
  out += `ID: ${fmt.code(project.id)}\n`;
  if (project.cwd || project.path) {
    out += `Path: ${fmt.code(project.cwd ?? project.path ?? "")}\n`;
  }
  if (project.description) {
    out += `Description: ${project.description}\n`;
  }
  if (project.session_id) {
    out += `Session: ${fmt.code(project.session_id)}\n`;
  }
  if (project.last_accessed) {
    out += `Last Active: ${project.last_accessed}\n`;
  }

  out += `\n${fmt.bold("Active Teams")} (${active_teams.length}):\n`;
  if (active_teams.length === 0) {
    out += `• 🟢 Idle (no active background teams)\n`;
  } else {
    for (const t of active_teams) {
      out += `• [${fmt.code(t.id)}] (${t.mode}) — ${t.task} (${t.agent_count} agents)\n`;
    }
  }

  if (recent_teams.length > 0) {
    out += `\n${fmt.bold("Recent Teams")}:\n`;
    for (const t of recent_teams) {
      out += `• [${fmt.code(t.id)}] (${t.status}) — ${t.task}\n`;
    }
  }

  return fmt.truncate(out.trimEnd());
}
