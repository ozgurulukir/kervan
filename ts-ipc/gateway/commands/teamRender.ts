import type { ChannelFormatter } from "../formatters/index.js";
import type { TeamDetail, TeamListItem, TeamSummary } from "../types.js";
import { teamProgressCounts } from "../types.js";
import type { TeamResultsResult } from "../../protocol/payloads.js";
import type { TeamSpawnAndRunResult } from "../../protocol/payloads.js";

function statusIcon(status: string): string {
  return status === "completed"
    ? "✅"
    : status === "failed"
      ? "❌"
      : status === "running"
        ? "⏳"
        : "⏸️";
}

export function formatTeamListMarkdown(
  teams: TeamListItem[],
  fmt: ChannelFormatter,
): string {
  if (teams.length === 0) return "No teams found.";
  let out = `👥 ${fmt.bold("Teams")} (${teams.length})\n\n`;
  for (const t of teams) {
    out += `• ${fmt.bold(t.id)} [${t.mode}] ${statusIcon(t.status)} ${t.status}\n`;
    out += `  Task: ${fmt.truncate(t.task, 60)}\n`;
    const counts = teamProgressCounts(t.agents);
    out += `  Agents: ${counts.completed}/${counts.total}`;
    if (t.total_tokens) {
      out += ` | Tokens: ${t.total_tokens.toLocaleString()}`;
    }
    if (t.total_cost_usd) {
      out += ` | Cost: $${t.total_cost_usd.toFixed(4)}`;
    }
    out += "\n\n";
  }
  return fmt.truncate(out.trimEnd());
}

// Gateway-friendly mirror of the CLI's renderTeamResults (teamResults.ts is
// ANSI-rich and CLI-owned); same layout, formatter primitives instead.
export function formatTeamResultsMarkdown(
  res: TeamResultsResult,
  fmt: ChannelFormatter,
): string {
  let out = `👥 ${fmt.bold("Team Results")} (${res.team_id}) ${statusIcon(res.status)} ${res.status}\n`;

  const hasResults = Object.keys(res.results).length > 0;
  if (!hasResults && (res.status === "running" || res.status === "pending")) {
    out += `\nNo completed agent results yet — ${fmt.code(`/team status ${res.team_id}`)} for progress\n`;
  }

  if (res.agents.length === 0) {
    out += "\nNo agent results recorded.\n";
  } else {
    for (const agent of res.agents) {
      // Any status other than completed/failed/running renders as "•"
      // (byte-identical with the pre-extraction renderer).
      const icon =
        agent.status === "completed"
          ? "✅"
          : agent.status === "failed"
            ? "❌"
            : agent.status === "running"
              ? "⏳"
              : "•";
      out += `\n${icon} ${fmt.bold(agent.id)} ${agent.status}\n`;
      const meta = `${agent.tokens_used.toLocaleString()} tokens · $${agent.cost_usd.toFixed(4)}`;
      if (agent.status === "completed") {
        const text = res.results[agent.id];
        if (text) {
          for (const line of text.split("\n")) {
            out += `${line}\n`;
          }
        } else {
          out += "(no result text)\n";
        }
        out += `${meta}\n`;
      } else if (agent.status === "failed") {
        out += `${agent.error || "(no error text)"}\n`;
        out += `${meta}\n`;
      }
    }
  }

  out += `\n${res.total_tokens.toLocaleString()} tokens · $${res.total_cost_usd.toFixed(4)}`;
  return fmt.truncate(out.trimEnd());
}

export function formatTeamCardMarkdown(
  team: TeamDetail,
  summary: TeamSummary | undefined,
  fmt: ChannelFormatter,
): string {
  // The wire TeamSummary carries no status — the team's own status is
  // the source of truth.
  const status = team.status;
  let out = `👥 ${fmt.bold(`Team: ${team.id}`)} [${team.mode.toUpperCase()}] ${statusIcon(status)} ${status}\n\n`;
  out += `Task: ${team.task}\n`;

  if (summary) {
    out += `Agents: ${summary.completed_count}/${summary.total_agents} completed`;
    if (summary.failed_count > 0) {
      out += ` (${summary.failed_count} failed)`;
    }
    out += "\n";
  }

  if (team.agents && team.agents.length > 0) {
    out += `\n${fmt.bold("Agents:")}\n`;
    for (const a of team.agents) {
      const aIcon =
        a.status === "completed"
          ? "✅"
          : a.status === "failed"
            ? "❌"
            : a.status === "running"
              ? "⏳"
              : "⚪";
      const role = a.name ? ` (${a.name})` : "";
      const deps =
        a.dependencies && a.dependencies.length > 0
          ? ` ← [${a.dependencies.join(", ")}]`
          : "";
      out += `  ${aIcon} ${fmt.code(a.id)}${role}${deps}: ${a.status}\n`;
    }
  }

  if (team.total_tokens || summary?.total_tokens) {
    const tokens = team.total_tokens || summary?.total_tokens || 0;
    out += `\nTotal Tokens: ${tokens.toLocaleString()}`;
  }
  if (team.total_cost_usd || summary?.total_cost_usd) {
    const cost = team.total_cost_usd || summary?.total_cost_usd || 0;
    out += ` | Total Cost: $${cost.toFixed(4)}`;
  }

  return fmt.truncate(out.trimEnd());
}

export function formatTeamRunResultMarkdown(
  result: TeamSpawnAndRunResult,
  mode: string,
  task: string,
  project: string | undefined,
  fmt: ChannelFormatter,
): string {
  const badge = result.success ? "✅ Succeeded" : "❌ Failed";
  let out = `🚀 ${fmt.bold("Team Execution Started")}\n\n`;
  out += `• ${fmt.bold("ID")}: ${fmt.code(result.team_id)}\n`;
  if (project || result.project) {
    out += `• ${fmt.bold("Project")}: ${fmt.code(project || result.project || "")}\n`;
  }
  out += `• ${fmt.bold("Mode")}: ${mode}\n`;
  out += `• ${fmt.bold("Task")}: ${fmt.truncate(task, 80)}\n`;
  out += `• ${fmt.bold("Result")}: ${badge} (${result.status})\n`;
  if (result.duration_ms) {
    out += `• ${fmt.bold("Duration")}: ${(result.duration_ms / 1000).toFixed(1)}s\n`;
  }
  if (result.total_tokens) {
    out += `• ${fmt.bold("Tokens")}: ${result.total_tokens.toLocaleString()}\n`;
  }
  if (result.total_cost_usd) {
    out += `• ${fmt.bold("Cost")}: $${result.total_cost_usd.toFixed(4)}\n`;
  }
  return fmt.truncate(out.trimEnd());
}
