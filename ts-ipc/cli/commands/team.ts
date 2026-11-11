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
import type { TeamResultsResult } from "../../protocol/payloads.js";
import type { CliCommand, CliContext } from "../types.js";

interface TeamSummaryItem {
  id: string;
  name?: string;
  mode: string;
  status: string;
  task: string;
  total_agents: number;
  completed_agents: number;
  failed_agents: number;
  total_tokens?: number;
  total_cost_usd?: number;
  created_at?: string;
}

interface TeamAgentDetail {
  id: string;
  role?: string;
  status: string;
  dependencies?: string[];
  tokens?: number;
}

interface TeamStatusResponse {
  team: {
    id: string;
    mode: string;
    status: string;
    task: string;
    agents?: TeamAgentDetail[];
    total_tokens?: number;
    total_cost_usd?: number;
  };
  summary: TeamSummaryItem;
}

export const teamCommand: CliCommand = {
  name: "/team",
  aliases: ["/teams"],
  section: "Workflow & Automation",
  description: "Multi-agent team workflow orchestration",
  usage:
    "/team list | run <task> | status <id> | results <id> | abort <id> | pause <id> | resume <id>",
  execute: async (args: string, ctx: CliContext): Promise<void> => {
    const trimmed = args.trim();
    const parts = trimmed.split(/\s+/);
    const sub = parts[0]?.toLowerCase() || "";
    const rest = parts.slice(1).join(" ").trim();

    try {
      switch (sub) {
        case "list":
        case "ls":
        case "": {
          if (!sub && trimmed.length > 0) {
            // Unrecognized subcommand
            printUsage();
            break;
          }
          ctx.startSpinner("Fetching teams...");
          const res = (await ctx.client.call("teamList")) as {
            teams: TeamSummaryItem[];
            count: number;
          };
          ctx.stopSpinner();

          const teams = res.teams || [];
          console.log(
            `\n${FG_ORANGE}${BOLD}Multi-Agent Teams${RESET} ${DIM}(${teams.length})${RESET}\n`,
          );
          if (teams.length === 0) {
            console.log(`  ${DIM}No active or stored teams found.${RESET}\n`);
          } else {
            for (const t of teams) {
              const statusColor =
                t.status === "completed"
                  ? FG_GREEN
                  : t.status === "failed"
                    ? FG_RED
                    : t.status === "running"
                      ? FG_CYAN
                      : FG_YELLOW;

              console.log(
                `  ${FG_WHITE}${BOLD}${t.id}${RESET} ${DIM}[${t.mode}]${RESET} ${statusColor}${t.status}${RESET}`,
              );
              console.log(`    ${DIM}Task:${RESET}   ${t.task}`);
              const tokens = t.total_tokens
                ? ` | ${t.total_tokens.toLocaleString()} tokens`
                : "";
              const cost = t.total_cost_usd
                ? ` | $${t.total_cost_usd.toFixed(4)}`
                : "";
              console.log(
                `    ${DIM}Agents:${RESET} ${t.completed_agents}/${t.total_agents}${tokens}${cost}\n`,
              );
            }
          }
          break;
        }

        case "results": {
          if (!rest) {
            console.log(`\n${FG_RED}Usage: /team results <team-id>${RESET}\n`);
            break;
          }

          ctx.startSpinner(`Fetching results for ${rest}...`);
          const res = (await ctx.client.call("teamResults", {
            team_id: rest,
          })) as TeamResultsResult;
          ctx.stopSpinner();

          const teamStatusColor =
            res.status === "completed"
              ? FG_GREEN
              : res.status === "failed"
                ? FG_RED
                : res.status === "running"
                  ? FG_CYAN
                  : FG_YELLOW;

          console.log(
            `\n${FG_ORANGE}${BOLD}Team Results${RESET} ${DIM}(${res.team_id})${RESET} ${teamStatusColor}${res.status}${RESET}`,
          );

          if (Object.keys(res.results).length === 0) {
            console.log(
              `  ${DIM}No completed agent results yet — /team status ${rest} for progress${RESET}`,
            );
          }

          if (res.agents.length === 0) {
            console.log(`  ${DIM}No agent results recorded.${RESET}`);
          } else {
            for (const agent of res.agents) {
              const aColor =
                agent.status === "completed"
                  ? FG_GREEN
                  : agent.status === "failed"
                    ? FG_RED
                    : agent.status === "running"
                      ? FG_CYAN
                      : FG_GRAY;
              console.log(
                `\n  ${aColor}•${RESET} ${FG_WHITE}${agent.id}${RESET} ${aColor}${agent.status}${RESET}`,
              );
              const meta = `    ${DIM}${agent.tokens_used.toLocaleString()} tokens · $${agent.cost_usd.toFixed(4)}${RESET}`;
              if (agent.status === "completed") {
                const text = res.results[agent.id];
                if (text) {
                  for (const line of text.split("\n")) {
                    console.log(`    ${line}`);
                  }
                } else {
                  console.log(`    ${DIM}(no result text)${RESET}`);
                }
                console.log(meta);
              } else if (agent.status === "failed") {
                console.log(
                  `    ${FG_RED}${agent.error ?? "(no error text)"}${RESET}`,
                );
                console.log(meta);
              }
            }
          }

          console.log(
            `\n  ${DIM}${res.total_tokens.toLocaleString()} tokens · $${res.total_cost_usd.toFixed(4)}${RESET}\n`,
          );
          break;
        }

        case "spawn":
        case "exec": {
          // Legacy subcommand set from the pre-registry inline handler.
          // Fail loud with per-subcommand guidance instead of a generic
          // usage dump. `spawn` maps onto `run`; `exec` has no REPL
          // replacement — progress and per-agent outcomes are visible via
          // `/team status` and `/team results`.
          if (sub === "spawn") {
            console.log(
              `\n${FG_YELLOW}'/team spawn' was replaced by '/team run'.${RESET}`,
            );
            console.log(
              `  ${DIM}Syntax: /team run [parallel|sequence|dag] [count] <task>${RESET}`,
            );
          } else {
            console.log(
              `\n${FG_YELLOW}'/team ${sub}' is no longer available in the REPL.${RESET}`,
            );
            console.log(
              `  ${DIM}Progress: /team status <id>  ·  Results: /team results <id>  ·  Stop: /team abort <id>${RESET}\n`,
            );
          }
          break;
        }

        case "run": {
          if (!rest) {
            console.log(
              `\n${FG_RED}Usage: /team run <task-prompt | [mode] [count] [prompt]>${RESET}\n`,
            );
            break;
          }

          let mode = "parallel";
          let count = 2;
          let task = rest;

          const modeMatch = rest.match(/^(parallel|sequence|dag)\s+(.*)$/i);
          if (modeMatch) {
            mode = modeMatch[1].toLowerCase();
            const afterMode = modeMatch[2].trim();
            const countMatch = afterMode.match(/^(\d+)\s+(.*)$/);
            if (countMatch) {
              count = parseInt(countMatch[1], 10);
              task = countMatch[2].trim();
            } else {
              task = afterMode;
            }
          }

          ctx.startSpinner(`Spawning ${mode} team...`);
          const result = (await ctx.client.call("teamSpawnAndRun", {
            mode,
            task,
            count: mode === "parallel" ? count : undefined,
          })) as {
            team_id: string;
            status: string;
            success: boolean;
            total_tokens?: number;
            total_cost_usd?: number;
            duration_ms?: number;
          };
          ctx.stopSpinner();

          const badge = result.success
            ? `${FG_GREEN}Succeeded${RESET}`
            : `${FG_RED}Failed${RESET}`;
          console.log(`\n${FG_GREEN}${BOLD}Team Execution Finished${RESET}`);
          console.log(`  ${FG_WHITE}ID:${RESET}       ${result.team_id}`);
          console.log(`  ${FG_WHITE}Mode:${RESET}     ${mode}`);
          console.log(
            `  ${FG_WHITE}Status:${RESET}   ${badge} (${result.status})`,
          );
          if (result.duration_ms) {
            console.log(
              `  ${FG_WHITE}Duration:${RESET} ${(result.duration_ms / 1000).toFixed(1)}s`,
            );
          }
          if (result.total_tokens) {
            console.log(
              `  ${FG_WHITE}Tokens:${RESET}   ${result.total_tokens.toLocaleString()}`,
            );
          }
          if (result.total_cost_usd) {
            console.log(
              `  ${FG_WHITE}Cost:${RESET}     $${result.total_cost_usd.toFixed(4)}`,
            );
          }
          console.log();
          break;
        }

        case "status": {
          if (!rest) {
            console.log(`\n${FG_RED}Usage: /team status <team-id>${RESET}\n`);
            break;
          }

          ctx.startSpinner(`Fetching status for ${rest}...`);
          const res = (await ctx.client.call("teamStatus", {
            team_id: rest,
          })) as TeamStatusResponse;
          ctx.stopSpinner();

          const team = res.team;
          const summary = res.summary;
          const statusColor =
            team.status === "completed"
              ? FG_GREEN
              : team.status === "failed"
                ? FG_RED
                : team.status === "running"
                  ? FG_CYAN
                  : FG_YELLOW;

          console.log(
            `\n${FG_ORANGE}${BOLD}Team: ${team.id}${RESET} ${DIM}[${team.mode}]${RESET} ${statusColor}${team.status}${RESET}`,
          );
          console.log(`  ${FG_WHITE}Task:${RESET} ${team.task}`);
          if (summary) {
            console.log(
              `  ${FG_WHITE}Progress:${RESET} ${summary.completed_agents}/${summary.total_agents} completed${summary.failed_agents > 0 ? ` (${summary.failed_agents} failed)` : ""}`,
            );
          }

          if (team.agents && team.agents.length > 0) {
            console.log(`\n  ${BOLD}Agents:${RESET}`);
            for (const a of team.agents) {
              const aColor =
                a.status === "completed"
                  ? FG_GREEN
                  : a.status === "failed"
                    ? FG_RED
                    : a.status === "running"
                      ? FG_CYAN
                      : FG_GRAY;
              const role = a.role ? ` ${DIM}(${a.role})${RESET}` : "";
              const deps =
                a.dependencies && a.dependencies.length > 0
                  ? ` ${DIM}← [${a.dependencies.join(", ")}]${RESET}`
                  : "";
              console.log(
                `    ${aColor}•${RESET} ${FG_WHITE}${a.id}${RESET}${role}${deps} — ${aColor}${a.status}${RESET}`,
              );
            }
          }
          console.log();
          break;
        }

        case "abort":
        case "stop": {
          if (!rest) {
            console.log(`\n${FG_RED}Usage: /team abort <team-id>${RESET}\n`);
            break;
          }

          ctx.startSpinner(`Aborting team ${rest}...`);
          await ctx.client.call("teamAbort", { team_id: rest });
          ctx.stopSpinner();
          console.log(`\n${FG_GREEN}Team ${rest} aborted.${RESET}\n`);
          break;
        }

        case "pause": {
          if (!rest) {
            console.log(`\n${FG_RED}Usage: /team pause <team-id>${RESET}\n`);
            break;
          }

          ctx.startSpinner(`Pausing team ${rest}...`);
          await ctx.client.call("teamPause", { team_id: rest });
          ctx.stopSpinner();
          console.log(
            `\n${FG_YELLOW}Pause requested for team ${rest} at next checkpoint.${RESET}\n`,
          );
          break;
        }

        case "resume": {
          if (!rest) {
            console.log(`\n${FG_RED}Usage: /team resume <team-id>${RESET}\n`);
            break;
          }

          ctx.startSpinner(`Resuming team ${rest}...`);
          await ctx.client.call("teamResume", { team_id: rest });
          ctx.stopSpinner();
          console.log(`\n${FG_GREEN}Team ${rest} resumed.${RESET}\n`);
          break;
        }

        default:
          printUsage();
          break;
      }
    } catch (err) {
      ctx.stopSpinner();
      console.error(`\n${FG_RED}Team error: ${err}${RESET}\n`);
    }

    ctx.rl.prompt();
  },
};

function printUsage(): void {
  console.log(`\n${FG_ORANGE}${BOLD}Multi-Agent Team Commands${RESET}\n`);
  console.log(
    `  ${FG_WHITE}/team list${RESET}          ${DIM}List recent and active teams${RESET}`,
  );
  console.log(
    `  ${FG_WHITE}/team run <task>${RESET}    ${DIM}Spawn and execute a team${RESET}`,
  );
  console.log(
    `  ${FG_WHITE}/team status <id>${RESET}   ${DIM}Inspect execution progress${RESET}`,
  );
  console.log(
    `  ${FG_WHITE}/team results <id>${RESET}  ${DIM}Per-agent results, tokens and cost${RESET}`,
  );
  console.log(
    `  ${FG_WHITE}/team abort <id>${RESET}    ${DIM}Abort an active team${RESET}`,
  );
  console.log(
    `  ${FG_WHITE}/team pause <id>${RESET}    ${DIM}Pause at next checkpoint${RESET}`,
  );
  console.log(
    `  ${FG_WHITE}/team resume <id>${RESET}   ${DIM}Resume paused team${RESET}\n`,
  );
}

export const teamCommands: CliCommand[] = [teamCommand];
