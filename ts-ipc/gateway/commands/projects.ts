import type { RecentTeamSummary } from "../../protocol/payloads.js";
import type { ChannelFormatter } from "../formatters/index.js";
import type { ActiveTeamSummary, ProjectInfo } from "../types.js";
import type { GatewaySessionState, IpcTarget } from "../commandBridge.js";
import { createProjectFromArgs, pruneProjects } from "./projectsMutations.js";

/** Keyed-only receiver (#998): params drift fails typecheck. */
export type ProjectsRpcClient = IpcTarget;

import {
  formatProjectStatusMarkdown,
  formatProjectsMarkdown,
} from "./projectsFormat.js";
export {
  formatProjectStatusMarkdown,
  formatProjectsMarkdown,
} from "./projectsFormat.js";

/** Split a slash-command argument string, honoring single and double quotes. */
function tokenizeArgs(input: string): string[] {
  const out: string[] = [];
  let current = "";
  let quote: '"' | "'" | null = null;
  for (const char of input) {
    if (quote) {
      if (char === quote) quote = null;
      else current += char;
      continue;
    }
    if (char === '"' || char === "'") {
      quote = char;
      continue;
    }
    if (/\s/.test(char)) {
      if (current) out.push(current);
      current = "";
      continue;
    }
    current += char;
  }
  if (current) out.push(current);
  return out;
}

interface SwitchResult {
  project?: { id: string };
  project_id?: string;
  session_id: string;
}

export async function handleGatewayProjects(
  args: string,
  client: ProjectsRpcClient,
  fmt: ChannelFormatter,
  formatError: (prefix: string, detail: string) => string,
  sessionState: GatewaySessionState,
): Promise<string> {
  const trimmed = args.trim();
  const parts = tokenizeArgs(trimmed);
  const sub = parts[0]?.toLowerCase() || "list";

  if (sub === "list" || parts.length === 0) {
    // The daemon returns ProjectsListResult; keep the array-shape
    // defensiveness for older/test doubles behind one boundary cast.
    const res = (await client.request("projectsList")) as unknown as
      { projects: ProjectInfo[] } | ProjectInfo[];
    const projects = Array.isArray(res) ? res : (res?.projects ?? []);
    return formatProjectsMarkdown(projects, sessionState.currentSessionId, fmt);
  }

  if (sub === "status") {
    let target = parts.slice(1).join(" ").trim();
    if (!target) {
      target =
        sessionState.lastProjectId ||
        (sessionState.currentSessionId !== "home"
          ? sessionState.currentSessionId
          : "");
    }
    if (!target) {
      return formatError(
        "Missing target project",
        `Usage: ${fmt.code("/project status <id|index>")}`,
      );
    }
    try {
      const res = (await client.request("projectsStatus", {
        id_prefix: target,
      })) as {
        project: ProjectInfo;
        active_teams?: ActiveTeamSummary[];
        recent_teams?: RecentTeamSummary[];
      };
      return formatProjectStatusMarkdown(res, fmt);
    } catch (err: any) {
      return formatError("Failed to fetch project status", String(err));
    }
  }

  if (sub === "focus") {
    const target = parts.slice(1).join(" ").trim();
    if (!target) {
      return formatError(
        "Missing target project",
        `Usage: ${fmt.code("/project focus <id|index>")}`,
      );
    }
    const prevSession =
      sessionState.currentSessionId !== "home"
        ? sessionState.currentSessionId
        : sessionState.lastProjectSession;
    const res = (await client.request("projectsSwitch", {
      id_prefix: target,
    })) as {
      project?: {
        id: string;
        name?: string;
        description?: string;
        cwd?: string;
      };
      project_id?: string;
      session_id: string;
    };
    const resolvedProjId = res.project?.id ?? res.project_id ?? target;
    sessionState.lastProjectId = resolvedProjId;
    sessionState.lastProjectSession = prevSession;
    sessionState.currentSessionId = res.session_id;
    return `📁 ${fmt.bold("Switched Project")}\n\nProject ID: ${fmt.code(resolvedProjId)}\nSession: ${fmt.code(res.session_id)}`;
  }

  if (sub === "new")
    return createProjectFromArgs(parts, client, fmt, formatError, sessionState);

  if (sub === "desc") {
    const idPrefix = parts[1];
    const desc = parts.slice(2).join(" ");
    if (!idPrefix || !desc) {
      return formatError(
        "Missing arguments",
        `Usage: ${fmt.code("/projects desc <id> <description>")}`,
      );
    }
    await client.request("projectsUpdateDesc", {
      id_prefix: idPrefix,
      description: desc,
    });
    return `📁 ${fmt.bold("Description Updated")}\n\nProject ${fmt.code(idPrefix)} updated.`;
  }

  if (sub === "prune") return pruneProjects(client, fmt);

  if (sub === "remove" || sub === "rm") {
    const target = parts.slice(1).join(" ").trim();
    if (!target) {
      return formatError(
        "Missing target project",
        `Usage: ${fmt.code("/project remove <id|index>")}`,
      );
    }
    const res = (await client.request("projectsRemove", {
      id_prefix: target,
    })) as {
      removed: boolean;
      project?: { id: string; cwd: string };
    };
    if (res.project && sessionState.lastProjectId === res.project.id) {
      sessionState.lastProjectId = null;
    }
    return `🗑 ${fmt.bold("Project Removed")}\n\n${fmt.code(res.project?.id ?? target)} — registry entry only; the directory was not touched.`;
  }

  // Otherwise treat as direct switch prefix
  const prevSession =
    sessionState.currentSessionId !== "home"
      ? sessionState.currentSessionId
      : sessionState.lastProjectSession;
  const res = (await client.request("projectsSwitch", {
    id_prefix: parts[0],
  })) as SwitchResult;
  const resolvedProjId = res.project?.id ?? res.project_id ?? parts[0];
  sessionState.lastProjectId = resolvedProjId;
  sessionState.lastProjectSession = prevSession;
  sessionState.currentSessionId = res.session_id;
  return `📁 ${fmt.bold("Switched Project")}\n\nProject ID: ${fmt.code(resolvedProjId)}\nSession: ${fmt.code(res.session_id)}`;
}

export async function handleGatewayHome(
  client: ProjectsRpcClient,
  fmt: ChannelFormatter,
  sessionState: GatewaySessionState,
): Promise<string> {
  if (sessionState.currentSessionId === "home") {
    return `🏠 ${fmt.bold("Already at Home HQ")}\n\nYou are in the central orchestrator session.`;
  }
  const prevSession = sessionState.currentSessionId;
  await client.request("projectsSwitch", { id_prefix: "home" });
  sessionState.lastProjectSession = prevSession;
  sessionState.currentSessionId = "home";
  const returnTarget =
    sessionState.lastProjectId ??
    sessionState.lastProjectSession ??
    "previous project";
  return `🏠 ${fmt.bold("Switched to Home HQ")}\n\nSession: ${fmt.code("home")}\nUse ${fmt.code("/back")} to return to ${fmt.code(returnTarget)}.`;
}

export async function handleGatewayBack(
  client: ProjectsRpcClient,
  fmt: ChannelFormatter,
  formatError: (prefix: string, detail: string) => string,
  sessionState: GatewaySessionState,
): Promise<string> {
  const target = sessionState.lastProjectId ?? sessionState.lastProjectSession;
  if (!target || target === "home") {
    return formatError(
      "No previous project session",
      `Use ${fmt.code("/projects list")} to view and select a project.`,
    );
  }
  const res = (await client.request("projectsSwitch", {
    id_prefix: target,
  })) as SwitchResult;
  const resolvedProjId = res.project?.id ?? res.project_id ?? target;
  sessionState.lastProjectSession = sessionState.currentSessionId;
  sessionState.lastProjectId = resolvedProjId;
  sessionState.currentSessionId = res.session_id ?? target;
  return `🔙 ${fmt.bold("Switched Back")}\n\nSession: ${fmt.code(sessionState.currentSessionId)}`;
}
