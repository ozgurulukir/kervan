import type { IpcClient } from "../../client.js";
import type { RecentTeamSummary } from "../../protocol/payloads.js";
import type { ChannelFormatter } from "../formatters/index.js";
import type { ActiveTeamSummary, ProjectInfo } from "../types.js";
import type { GatewaySessionState } from "../commandBridge.js";

export type ProjectsRpcClient = Pick<IpcClient, "request">;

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
    project: ProjectInfo;
    active_teams?: ActiveTeamSummary[];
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
  const parts = trimmed.split(/\s+/).filter(Boolean);
  const sub = parts[0]?.toLowerCase() || "list";

  if (sub === "list" || parts.length === 0) {
    const res = await client.request<
      { projects: ProjectInfo[] } | ProjectInfo[]
    >("projectsList");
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
      const res = await client.request<{
        project: ProjectInfo;
        active_teams?: ActiveTeamSummary[];
        recent_teams?: RecentTeamSummary[];
      }>("projectsStatus", { id_prefix: target });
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
    const res = await client.request<{
      project?: {
        id: string;
        name?: string;
        description?: string;
        cwd?: string;
      };
      project_id?: string;
      session_id: string;
    }>("projectsSwitch", { id_prefix: target });
    const resolvedProjId = res.project?.id ?? res.project_id ?? target;
    sessionState.lastProjectId = resolvedProjId;
    sessionState.lastProjectSession = prevSession;
    sessionState.currentSessionId = res.session_id;
    return `📁 ${fmt.bold("Switched Project")}\n\nProject ID: ${fmt.code(resolvedProjId)}\nSession: ${fmt.code(res.session_id)}`;
  }

  if (sub === "new") {
    // `--trust` lets the web "New workspace" affordance run the trust grant
    // and the create in one submit, since the daemon refuses an untrusted
    // target and a browser has no shell to run `kervan trust add` (#868).
    let trust = false;
    let scope: "full" | "read-only" | undefined;
    const positional: string[] = [];
    const tokens = parts.slice(1);
    for (let i = 0; i < tokens.length; i++) {
      const token = tokens[i];
      if (token === "--trust") {
        trust = true;
        continue;
      }
      if (token === "--scope") {
        const value = tokens[i + 1];
        if (value !== "full" && value !== "read-only") {
          return formatError(
            "Invalid scope",
            `Usage: ${fmt.code("/projects new <path> [description] [--trust] [--scope full|read-only]")}`,
          );
        }
        scope = value;
        i++;
        continue;
      }
      if (token.startsWith("--scope=")) {
        const value = token.slice("--scope=".length);
        if (value !== "full" && value !== "read-only") {
          return formatError(
            "Invalid scope",
            `Usage: ${fmt.code("/projects new <path> [description] [--trust] [--scope full|read-only]")}`,
          );
        }
        scope = value;
        continue;
      }
      positional.push(token);
    }
    const cwd = positional[0];
    if (!cwd) {
      return formatError(
        "Missing path",
        `Usage: ${fmt.code("/projects new <path> [description] [--trust] [--scope full|read-only]")}`,
      );
    }
    const desc = positional.slice(1).join(" ") || undefined;
    if (trust) {
      try {
        const res = await client.request<{ warning?: string }>("trust.add", {
          path: cwd,
          scope: scope ?? "read-only",
          via: "gateway",
        });
        if (res?.warning) {
          return formatError("Workspace was not trusted", res.warning);
        }
      } catch (err: any) {
        return formatError(
          "Could not trust workspace",
          err?.message || String(err),
        );
      }
    }
    const prevSession =
      sessionState.currentSessionId !== "home"
        ? sessionState.currentSessionId
        : sessionState.lastProjectSession;
    const res = await client.request<{
      project_id: string;
      session_id: string;
    }>("projectsNew", { cwd, description: desc });
    sessionState.lastProjectId = res.project_id;
    sessionState.lastProjectSession = prevSession;
    sessionState.currentSessionId = res.session_id;
    return `📁 ${fmt.bold("Project Created & Switched")}\n\nProject ID: ${fmt.code(res.project_id)}\nSession: ${fmt.code(res.session_id)}`;
  }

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

  if (sub === "prune") {
    const res = await client.request<
      { projects: ProjectInfo[] } | ProjectInfo[]
    >("projectsList");
    const projects = Array.isArray(res) ? res : (res?.projects ?? []);
    // `exists === false` is the daemon's tested answer, not a client guess;
    // `undefined` is deliberately kept (never invent a dead row).
    const dead = projects.filter((p) => p.exists === false);
    let removed = 0;
    const failed: string[] = [];
    for (const project of dead) {
      try {
        await client.request("projectsRemove", { id_prefix: project.id });
        removed += 1;
      } catch (err: any) {
        failed.push(`${project.id}: ${err?.message || String(err)}`);
      }
    }
    const lines = [
      `🗑 ${fmt.bold("Pruned workspaces")}`,
      "",
      `Removed: ${removed}`,
    ];
    if (failed.length > 0) {
      lines.push("", ...failed.map((line) => `⚠ ${line}`));
    }
    return lines.join("\n");
  }

  if (sub === "remove" || sub === "rm") {
    const target = parts.slice(1).join(" ").trim();
    if (!target) {
      return formatError(
        "Missing target project",
        `Usage: ${fmt.code("/project remove <id|index>")}`,
      );
    }
    const res = await client.request<{
      removed: boolean;
      project?: { id: string; cwd: string };
    }>("projectsRemove", { id_prefix: target });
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
  const res = await client.request<SwitchResult>("projectsSwitch", {
    id_prefix: parts[0],
  });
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
  const res = await client.request<SwitchResult>("projectsSwitch", {
    id_prefix: target,
  });
  const resolvedProjId = res.project?.id ?? res.project_id ?? target;
  sessionState.lastProjectSession = sessionState.currentSessionId;
  sessionState.lastProjectId = resolvedProjId;
  sessionState.currentSessionId = res.session_id ?? target;
  return `🔙 ${fmt.bold("Switched Back")}\n\nSession: ${fmt.code(sessionState.currentSessionId)}`;
}
