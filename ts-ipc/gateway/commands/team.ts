import type { IpcClient } from "../../client.js";
import type {
  TeamActionAck,
  TeamResultsResult,
  TeamSpawnAndRunResult,
} from "../../protocol/payloads.js";
import type { ChannelFormatter } from "../formatters/index.js";
import type { TeamDetail, TeamListItem, TeamSummary } from "../types.js";
import {
  formatTeamCardMarkdown,
  formatTeamListMarkdown,
  formatTeamResultsMarkdown,
  formatTeamRunResultMarkdown,
} from "./teamRender.js";

export type TeamRpcClient = Pick<IpcClient, "request">;

export async function handleGatewayTeam(
  args: string,
  client: TeamRpcClient,
  fmt: ChannelFormatter,
  formatError: (prefix: string, detail: string) => string,
): Promise<string> {
  const trimmed = args.trim();
  const parts = trimmed.split(/\s+/);
  const sub = parts[0]?.toLowerCase() || "";
  const rest = parts.slice(1).join(" ").trim();

  try {
    switch (sub) {
      case "list":
      case "ls": {
        const result = await client.request<{
          teams: TeamListItem[];
          count: number;
        }>("teamList");
        return formatTeamListMarkdown(result.teams || [], fmt);
      }
      case "run": {
        if (!rest) {
          return `Usage: ${fmt.code("/team run <template | task prompt>")}`;
        }
        let mode = "parallel";
        let count = 2;
        let project: string | undefined = undefined;
        let workingStr = rest;

        // Check for project targeting: --project <project> or -p <project>
        const projectMatch = workingStr.match(
          /(?:^|\s)(?:--project|-p)\s+([^\s]+)(?:\s+|$)/i,
        );
        if (projectMatch) {
          project = projectMatch[1];
          workingStr = (
            workingStr.slice(0, projectMatch.index) +
            " " +
            workingStr.slice(projectMatch.index! + projectMatch[0].length)
          ).trim();
        }

        let task = workingStr;

        if (workingStr.endsWith(".json") || workingStr.endsWith(".dag")) {
          mode = "dag";
        }

        // The mode/count prefixes are split by anchored prefix matches, never by
        // `\s+(.*)$`: with two groups competing for the same whitespace run the
        // engine has O(n) ways to split it, so a long pasted prompt full of tabs
        // is quadratic work (CodeQL js/polynomial-redos). A prefix match with
        // nothing after the greedy `\s+` cannot backtrack.
        const modeMatch = workingStr.match(/^(parallel|sequence|dag)\s+/i);
        if (modeMatch) {
          mode = modeMatch[1].toLowerCase();
          const afterMode = workingStr.slice(modeMatch[0].length).trim();
          const countMatch = afterMode.match(/^(\d+)\s+/);
          if (countMatch) {
            count = parseInt(countMatch[1], 10);
            task = afterMode.slice(countMatch[0].length).trim();
          } else {
            task = afterMode;
          }
        }
        const result = await client.request<TeamSpawnAndRunResult>(
          "teamSpawnAndRun",
          {
            mode,
            task,
            count: mode === "parallel" ? count : undefined,
            project,
          },
        );
        return formatTeamRunResultMarkdown(result, mode, task, project, fmt);
      }
      case "status": {
        if (!rest) {
          return `Usage: ${fmt.code("/team status <team-id>")}`;
        }
        const result = await client.request<{
          team: TeamDetail;
          summary: TeamSummary;
        }>("teamStatus", { team_id: rest });
        return formatTeamCardMarkdown(result.team, result.summary, fmt);
      }
      case "results": {
        if (!rest) {
          return `Usage: ${fmt.code("/team results <team-id>")}`;
        }
        const result = await client.request<TeamResultsResult>("teamResults", {
          team_id: rest,
        });
        return formatTeamResultsMarkdown(result, fmt);
      }
      case "abort":
      case "stop": {
        if (!rest) {
          return `Usage: ${fmt.code("/team abort <team-id>")}`;
        }
        const result = await client.request<{
          team_id: string;
          aborted: boolean;
        }>("teamAbort", { team_id: rest });
        return `🛑 ${fmt.bold("Team Aborted")}: ${fmt.code(result.team_id)}`;
      }
      case "pause": {
        if (!rest) {
          return `Usage: ${fmt.code("/team pause <team-id>")}`;
        }
        const result = await client.request<TeamActionAck>("teamPause", {
          team_id: rest,
        });
        return `⏸️ ${fmt.bold("Pause requested")}: ${fmt.code(result.team_id)} — ${result.message}`;
      }
      case "resume": {
        if (!rest) {
          return `Usage: ${fmt.code("/team resume <team-id>")}`;
        }
        const result = await client.request<TeamActionAck>("teamResume", {
          team_id: rest,
        });
        return `▶️ ${fmt.bold("Team Resumed")}: ${fmt.code(result.team_id)}`;
      }
      default:
        return (
          `👥 ${fmt.bold("Kervan Multi-Agent Teams")}\n\n` +
          `Usage:\n` +
          `• ${fmt.code("/team list")} — List recent and active teams\n` +
          `• ${fmt.code("/team run <task>")} — Spawn and execute a team\n` +
          `• ${fmt.code("/team status <id>")} — View status and progress card\n` +
          `• ${fmt.code("/team results <id>")} — Per-agent results, tokens and cost\n` +
          `• ${fmt.code("/team pause <id>")} — Pause at next checkpoint\n` +
          `• ${fmt.code("/team resume <id>")} — Resume a paused team\n` +
          `• ${fmt.code("/team abort <id>")} — Stop an active team`
        );
    }
  } catch (err: any) {
    return formatError("Team command failed", err?.message || String(err));
  }
}
