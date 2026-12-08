import type { ChannelFormatter } from "../formatters/index.js";
import type { ProjectInfo } from "../types.js";
import type { GatewaySessionState } from "../commandBridge.js";
import type { ProjectsRpcClient } from "./projects.js";

export async function createProjectFromArgs(
  parts: string[],
  client: ProjectsRpcClient,
  fmt: ChannelFormatter,
  formatError: (prefix: string, detail: string) => string,
  sessionState: GatewaySessionState,
): Promise<string> {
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
  // `projectsNew` resolves relative paths against the session cwd, while
  // `trust.add` resolves them against the daemon process cwd. Requiring an
  // absolute target for the combined grant keeps both RPCs on one workspace.
  const isAbsolute =
    cwd.startsWith("/") ||
    cwd.startsWith("\\\\") ||
    /^[A-Za-z]:[\\/]/.test(cwd);
  if (trust && !isAbsolute) {
    return formatError(
      "Absolute path required",
      "Use an absolute path with --trust so trust and create resolve the same workspace.",
    );
  }
  let target = cwd;
  // The sha of the grant this scaffold wrote, kept so a later failure can roll
  // it back (see the projectsNew catch below).
  let grantedSha: string | undefined;
  if (trust) {
    try {
      const res = await client.request<{
        warning?: string;
        entry?: { canonical_path?: string; path_sha256?: string };
      }>("trust.add", {
        path: cwd,
        scope: scope ?? "read-only",
        via: "gateway",
      });
      grantedSha = res?.entry?.path_sha256;
      if (res?.warning) {
        // #884: `/projects new --trust` is a scaffold, not an explicit grant. A
        // warning means the canonical path does not exist, so the entry can never
        // match — roll it back rather than leave a dangling grant. (This is the
        // deliberate difference from `/trust add`, which keeps the entry and
        // shows the warning: there the operator asked for that exact grant.)
        const sha = res.entry?.path_sha256;
        if (sha) {
          try {
            await client.request("trust.revoke", { target: sha });
            return formatError(
              "Workspace not trusted",
              `${res.warning} — the trust entry was rolled back.`,
            );
          } catch (err: any) {
            // A broad catch also covers transport drops, where the revoke may
            // have committed server-side — hedge instead of asserting failure.
            return formatError(
              "Workspace not trusted",
              `${res.warning} — automatic cleanup may not have completed (${err?.message || String(err)}); ` +
                `check ${fmt.code("/trust list")} and remove the entry with ${fmt.code(`/trust revoke ${sha}`)} if it survived.`,
            );
          }
        }
        return formatError("Trust recorded with a warning", res.warning);
      }
      if (res?.entry?.canonical_path) target = res.entry.canonical_path;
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
  let res: {
    project?: { id?: string };
    project_id?: string;
    session_id: string;
  };
  try {
    res = await client.request<{
      project?: { id?: string };
      project_id?: string;
      session_id: string;
    }>("projectsNew", { cwd: target, description: desc });
  } catch (err: any) {
    // The grant outliving its project is the same partial state #884 rolls
    // back, so a failed create must not keep it silently: best-effort revoke,
    // and if that fails too, tell the operator how to finish the cleanup.
    if (!grantedSha) {
      return formatError(
        "Could not create project",
        err?.message || String(err),
      );
    }
    try {
      await client.request("trust.revoke", { target: grantedSha });
      return formatError(
        "Could not create project",
        `${err?.message || String(err)} — the --trust grant was rolled back.`,
      );
    } catch (cleanup: any) {
      return formatError(
        "Could not create project",
        `${err?.message || String(err)} — cleanup of the --trust grant also failed ` +
          `(${cleanup?.message || String(cleanup)}); check ${fmt.code("/trust list")} and remove it with ${fmt.code(`/trust revoke ${grantedSha}`)} if it survived.`,
      );
    }
  }
  const projectId = res.project?.id ?? res.project_id;
  sessionState.lastProjectId = projectId ?? null;
  sessionState.lastProjectSession = prevSession;
  sessionState.currentSessionId = res.session_id;
  return `📁 ${fmt.bold("Project Created & Switched")}\n\nProject ID: ${fmt.code(projectId ?? "(unknown)")}\nSession: ${fmt.code(res.session_id)}`;
}

export async function pruneProjects(
  client: ProjectsRpcClient,
  fmt: ChannelFormatter,
): Promise<string> {
  const res = await client.request<{ projects: ProjectInfo[] } | ProjectInfo[]>(
    "projectsList",
  );
  const projects = Array.isArray(res) ? res : (res?.projects ?? []);
  // `exists === false` is the daemon's tested answer, not a client guess;
  // `undefined` is deliberately kept (never invent a dead row).
  const dead = projects.filter((p) => p.exists === false);
  // Concurrent on purpose: one refusal (an active team) rejects only its own
  // promise, so the rest of the prune still lands. allSettled keeps the
  // dead-list order, so the per-item failure lines below are stable.
  const results = await Promise.allSettled(
    dead.map((project) =>
      client.request("projectsRemove", { id_prefix: project.id }),
    ),
  );
  let removed = 0;
  const failed: string[] = [];
  results.forEach((r, i) => {
    if (r.status === "fulfilled") {
      removed += 1;
    } else {
      const err = r.reason;
      failed.push(`${dead[i].id}: ${err?.message || String(err)}`);
    }
  });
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
