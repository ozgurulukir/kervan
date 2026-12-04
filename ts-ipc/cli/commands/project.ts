import {
  BOLD,
  DIM,
  FG_CYAN,
  FG_GRAY,
  FG_GREEN,
  FG_ORANGE,
  FG_RED,
  FG_WHITE,
  FG_YELLOW,
  RESET,
} from "../../colors.js";
import { timeSince } from "../timeSince.js";
import { printProjectRow, printUnopenableWorkspaces } from "./projectList.js";
import type { CliCommand, CliContext } from "../types.js";

interface ActiveTeamInfo {
  id: string;
  task: string;
  mode: string;
  agent_count: number;
  total_tokens?: number;
  total_cost_usd?: number;
}

export interface ProjectListItem {
  id: string;
  name?: string;
  cwd: string;
  description?: string;
  /** `null` when the registry has never seen the project opened, as the wire says. */
  last_accessed?: string | null;
  session_id?: string;
  active_teams?: ActiveTeamInfo[];
  /** Same rule as `ProjectSummary.exists` in `protocol/projects.ts` (absent ⇒ openable). */
  exists?: boolean;
}

let lastProjectTarget: string | null = null;

/** `/project remove`: state-only unregistration, with the usage guard shared
 * by every other target-taking subcommand (#788 B). Kept out of `execute` so
 * that function stays under the 300-line ratchet. */
async function removeProject(ctx: CliContext, target: string): Promise<void> {
  if (!target) {
    console.log(`\n${FG_YELLOW}Usage: /project remove <id | index>${RESET}\n`);
    ctx.rl.prompt();
    return;
  }
  ctx.startSpinner(`Removing project '${target}'...`);
  try {
    const result = (await ctx.client.call("projectsRemove", {
      id_prefix: target,
    })) as { removed: boolean; project?: { id: string; cwd: string } };
    ctx.stopSpinner();
    if (result.project) {
      console.log(
        `\n${FG_GREEN}✓ Removed [${result.project.id}] ${result.project.cwd}${RESET}`,
      );
      console.log(
        `${DIM}  Registry entry only — the directory was not touched.${RESET}\n`,
      );
      if (lastProjectTarget === result.project.id) lastProjectTarget = null;
    } else {
      console.log(`\n${FG_GREEN}✓ Project removed${RESET}\n`);
    }
  } catch (err) {
    ctx.stopSpinner();
    console.error(`${FG_RED}Failed to remove project: ${err}${RESET}`);
  }
  ctx.rl.prompt();
}

export const projectCommand: CliCommand = {
  name: "/projects",
  aliases: ["/project"],
  section: "Projects & Git",
  description: "List, switch, inspect projects and background fleet",
  usage:
    "/project [list | focus <id|index> | status <id|index> | new <path> [desc] | desc <id> <desc> | remove <id|index> | prune]",
  execute: async (args: string, ctx: CliContext): Promise<void> => {
    const projArgs = args.trim();
    const parts = projArgs.split(/\s+/).filter(Boolean);
    const sub = parts[0]?.toLowerCase() || "list";

    // ── 1. List / Fleet Overview ──
    if (sub === "list" || parts.length === 0) {
      ctx.startSpinner("Fetching fleet projects...");
      try {
        const result = (await ctx.client.call("projectsList")) as {
          projects: ProjectListItem[];
          count: number;
        };
        ctx.stopSpinner();

        if (result.count === 0) {
          console.log(
            `\n${DIM}No projects registered. Use /project new <path> [description]${RESET}\n`,
          );
        } else {
          console.log(
            `\n${FG_ORANGE}${BOLD}Registered Projects & Fleet${RESET} ${DIM}(${result.count})${RESET}\n`,
          );

          result.projects.forEach(printProjectRow);
          printUnopenableWorkspaces(result.projects);

          console.log(
            `  ${DIM}Focus: /project focus <id|idx>  ·  Status: /project status <id|idx>  ·  New: /project new <path> [desc]${RESET}\n`,
          );
        }
      } catch (err) {
        ctx.stopSpinner();
        console.error(`${FG_RED}Failed to list projects: ${err}${RESET}`);
      }
      ctx.rl.prompt();
      return;
    }

    // ── 1b. Bulk prune (derived from the daemon's `exists` answer) ──
    if (sub === "prune") {
      ctx.startSpinner("Pruning unopenable projects...");
      try {
        const result = (await ctx.client.call("projectsList")) as {
          projects: ProjectListItem[];
        };
        const dead = result.projects.filter((p) => p.exists === false);
        let removed = 0;
        for (const project of dead) {
          try {
            await ctx.client.call("projectsRemove", {
              id_prefix: project.id,
            });
            removed += 1;
          } catch {
            // Report the count that did succeed; one refusal (an active team)
            // must not abort the rest of the prune.
          }
        }
        ctx.stopSpinner();
        console.log(
          `\n${FG_GREEN}✓ Pruned ${removed} of ${dead.length} unopenable project(s)${RESET}`,
        );
        console.log(
          `${DIM}  Registry entries only — no directory was touched.${RESET}\n`,
        );
      } catch (err) {
        ctx.stopSpinner();
        console.error(`${FG_RED}Failed to prune projects: ${err}${RESET}`);
      }
      ctx.rl.prompt();
      return;
    }

    // ── 2. Detailed Inspection Card ──
    if (sub === "status") {
      let target = parts.slice(1).join(" ").trim();
      if (!target) {
        if (lastProjectTarget) {
          target = lastProjectTarget;
        } else {
          console.log(
            `\n${FG_YELLOW}Usage: /project status <id | index | name>${RESET}\n`,
          );
          ctx.rl.prompt();
          return;
        }
      }

      ctx.startSpinner(`Inspecting project '${target}'...`);
      try {
        const result = (await ctx.client.call("projectsStatus", {
          id_prefix: target,
        })) as {
          project: {
            id: string;
            name: string;
            cwd: string;
            description?: string;
            created_at?: string;
            last_accessed?: string;
            session_id?: string;
          };
          active_teams: Array<{
            id: string;
            task: string;
            mode: string;
            agent_count: number;
            total_tokens?: number;
            total_cost_usd?: number;
          }>;
          recent_teams: Array<{
            id: string;
            status: string;
            task: string;
            mode?: string;
            agent_count?: number;
          }>;
        };
        ctx.stopSpinner();

        const p = result.project;
        console.log(
          `\n${FG_ORANGE}${BOLD}Project Inspection:${RESET} ${FG_WHITE}${BOLD}${p.name}${RESET}\n`,
        );
        console.log(`  ${DIM}ID:${RESET}           ${FG_CYAN}${p.id}${RESET}`);
        console.log(`  ${DIM}Path:${RESET}         ${p.cwd}`);
        if (p.description) {
          console.log(`  ${DIM}Description:${RESET}  ${p.description}`);
        }
        if (p.session_id) {
          console.log(`  ${DIM}Session ID:${RESET}   ${p.session_id}`);
        }
        if (p.last_accessed) {
          console.log(
            `  ${DIM}Last Active:${RESET}  ${timeSince(p.last_accessed)} (${p.last_accessed})`,
          );
        }

        console.log(
          `\n  ${FG_WHITE}${BOLD}Active Teams (${result.active_teams.length}):${RESET}`,
        );
        if (result.active_teams.length === 0) {
          console.log(
            `    ${FG_GREEN}🟢 Idle — no active teams running${RESET}`,
          );
        } else {
          for (const t of result.active_teams) {
            console.log(
              `    ${FG_CYAN}${BOLD}[${t.id}]${RESET} ${DIM}(${t.mode})${RESET} — ${t.task} (${t.agent_count} agents)`,
            );
            if (t.total_tokens) {
              const cost = t.total_cost_usd
                ? ` | $${t.total_cost_usd.toFixed(4)}`
                : "";
              console.log(
                `      ${DIM}${t.total_tokens.toLocaleString()} tokens${cost}${RESET}`,
              );
            }
          }
        }

        if (result.recent_teams.length > 0) {
          console.log(`\n  ${FG_WHITE}${BOLD}Recent Teams:${RESET}`);
          for (const t of result.recent_teams) {
            const statusColor =
              t.status === "Completed"
                ? FG_GREEN
                : t.status === "Failed"
                  ? FG_RED
                  : FG_YELLOW;
            console.log(
              `    ${FG_GRAY}[${t.id}]${RESET} ${statusColor}${t.status}${RESET} — ${t.task}`,
            );
          }
        }
        console.log();
      } catch (err) {
        ctx.stopSpinner();
        console.error(`${FG_RED}Project not found or error: ${err}${RESET}`);
      }
      ctx.rl.prompt();
      return;
    }

    // ── 3. Create New Project ──
    if (sub === "new") {
      const rest = projArgs.slice(4).trim();
      const spaceIdx = rest.indexOf(" ");
      let targetPath: string;
      let desc: string | undefined;
      if (spaceIdx > 0) {
        targetPath = rest.slice(0, spaceIdx);
        desc = rest.slice(spaceIdx + 1).trim() || undefined;
      } else {
        targetPath = rest;
      }
      if (!targetPath) {
        console.log(
          `\n${FG_YELLOW}Usage: /project new <path> [description]${RESET}\n`,
        );
        ctx.rl.prompt();
        return;
      }
      ctx.startSpinner("Creating and switching to project...");
      try {
        const params: { cwd: string; description?: string } = {
          cwd: targetPath,
        };
        if (desc) params.description = desc;
        const result = (await ctx.client.call("projectsNew", params)) as {
          project: {
            id: string;
            cwd: string;
            description?: string;
            name?: string;
          };
          switched: boolean;
        };
        ctx.stopSpinner();
        lastProjectTarget = result.project.id;
        try {
          process.chdir(result.project.cwd);
        } catch {}
        console.log(
          `\n${FG_GREEN}${BOLD}Created & switched to${RESET} ${result.project.description || result.project.id}`,
        );
        console.log(
          `${DIM}  [${result.project.id}] ${result.project.cwd}${RESET}\n`,
        );
        ctx.currentText = "";
        ctx.isStreaming = false;
        ctx.toolCount = 0;
      } catch (err) {
        ctx.stopSpinner();
        console.error(`${FG_RED}Failed to create project: ${err}${RESET}`);
      }
      ctx.rl.prompt();
      return;
    }

    // ── 4. Update Description ──
    if (sub === "desc") {
      const idPrefix = parts[1];
      const newDesc = parts.slice(2).join(" ");
      if (!idPrefix || !newDesc) {
        console.log(
          `\n${FG_YELLOW}Usage: /project desc <id> <description>${RESET}\n`,
        );
        ctx.rl.prompt();
        return;
      }
      ctx.startSpinner("Updating description...");
      try {
        await ctx.client.call("projectsUpdateDesc", {
          id_prefix: idPrefix,
          description: newDesc,
        });
        ctx.stopSpinner();
        console.log(`\n${FG_GREEN}✓ Description updated${RESET}\n`);
      } catch (err) {
        ctx.stopSpinner();
        console.error(`${FG_RED}Failed to update description: ${err}${RESET}`);
      }
      ctx.rl.prompt();
      return;
    }

    // ── 5. Remove (state only, never the directory) ──
    if (sub === "remove" || sub === "rm") {
      await removeProject(ctx, parts.slice(1).join(" ").trim());
      return;
    }

    // ── 6. Focus / Switch ──
    const target = sub === "focus" ? parts.slice(1).join(" ").trim() : projArgs;
    if (!target) {
      console.log(
        `\n${FG_YELLOW}Usage: /project focus <id | index | name>${RESET}\n`,
      );
      ctx.rl.prompt();
      return;
    }

    ctx.startSpinner(`Switching to project '${target}'...`);
    try {
      const result = (await ctx.client.call("projectsSwitch", {
        id_prefix: target,
      })) as {
        project: {
          id: string;
          cwd: string;
          description?: string;
          name?: string;
        };
        message_count: number;
      };
      ctx.stopSpinner();
      lastProjectTarget = result.project.id;
      try {
        process.chdir(result.project.cwd);
      } catch {}
      console.log(
        `\n${FG_GREEN}${BOLD}Switched to${RESET} ${result.project.description || result.project.name || result.project.id}`,
      );
      console.log(
        `${DIM}  [${result.project.id}] ${result.project.cwd}${RESET}`,
      );
      if (result.message_count > 0) {
        console.log(
          `${DIM}  Resumed session (${result.message_count} messages)${RESET}\n`,
        );
      } else {
        console.log(`${DIM}  Fresh session${RESET}\n`);
      }
      ctx.currentText = "";
      ctx.isStreaming = false;
      ctx.toolCount = 0;
    } catch (err) {
      ctx.stopSpinner();
      console.error(`${FG_RED}Failed to switch project: ${err}${RESET}`);
    }
    ctx.rl.prompt();
  },
};

export const homeCommand: CliCommand = {
  name: "/home",
  section: "Projects & Git",
  description: "Switch to the Home HQ session (Central Orchestrator)",
  execute: async (_args: string, ctx: CliContext): Promise<void> => {
    try {
      const result = (await ctx.client.call("projectsSwitch", {
        id_prefix: "home",
      })) as { message_count: number };
      console.log(`\n${FG_GREEN}${BOLD}Switched to Home HQ${RESET}`);
      console.log(`${DIM}  Session: home (Central Orchestrator)${RESET}`);
      if (result.message_count > 0) {
        console.log(
          `${DIM}  Resumed session (${result.message_count} messages)${RESET}`,
        );
      } else {
        console.log(`${DIM}  Fresh session${RESET}`);
      }
      console.log();
      ctx.currentText = "";
      ctx.isStreaming = false;
      ctx.toolCount = 0;
    } catch (err) {
      console.error(`${FG_RED}Failed to switch to home: ${err}${RESET}`);
    }
    ctx.rl.prompt();
  },
};

export const backCommand: CliCommand = {
  name: "/back",
  section: "Projects & Git",
  description: "Switch back to the previous project session",
  execute: async (_args: string, ctx: CliContext): Promise<void> => {
    // Shares lastProjectTarget with projectCommand above: every successful
    // /projects new|focus records the target, so /back can return to it.
    if (!lastProjectTarget) {
      console.log(
        `\n${FG_YELLOW}No previous project to switch back to. Use /projects list${RESET}\n`,
      );
      ctx.rl.prompt();
      return;
    }
    try {
      const result = (await ctx.client.call("projectsSwitch", {
        id_prefix: lastProjectTarget,
      })) as {
        project: {
          id: string;
          cwd: string;
          description?: string;
          name?: string;
        };
        message_count: number;
      };
      try {
        process.chdir(result.project.cwd);
      } catch {}
      console.log(
        `\n${FG_GREEN}${BOLD}Switched back to${RESET} ${result.project.description || result.project.name || result.project.id}`,
      );
      console.log(
        `${DIM}  [${result.project.id}] ${result.project.cwd}${RESET}`,
      );
      if (result.message_count > 0) {
        console.log(
          `${DIM}  Resumed session (${result.message_count} messages)${RESET}`,
        );
      } else {
        console.log(`${DIM}  Fresh session${RESET}`);
      }
      console.log();
      ctx.currentText = "";
      ctx.isStreaming = false;
      ctx.toolCount = 0;
    } catch (err) {
      console.error(`${FG_RED}Failed to switch back: ${err}${RESET}`);
    }
    ctx.rl.prompt();
  },
};

export const projectCommands: CliCommand[] = [
  projectCommand,
  homeCommand,
  backCommand,
];
