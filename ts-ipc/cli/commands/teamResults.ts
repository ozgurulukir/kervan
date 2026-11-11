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

/**
 * Pure renderer for `/team results`: maps a teamResults RPC payload to the
 * output lines the CLI prints. Keeping formatting side-effect free makes the
 * layout directly assertable without a REPL or a live daemon.
 */
export function renderTeamResults(res: TeamResultsResult): string[] {
  const lines: string[] = [];

  const teamStatusColor =
    res.status === "completed"
      ? FG_GREEN
      : res.status === "failed"
        ? FG_RED
        : res.status === "running"
          ? FG_CYAN
          : FG_YELLOW;

  lines.push(
    `\n${FG_ORANGE}${BOLD}Team Results${RESET} ${DIM}(${res.team_id})${RESET} ${teamStatusColor}${res.status}${RESET}`,
  );

  if (Object.keys(res.results).length === 0) {
    if (res.status === "running" || res.status === "pending") {
      lines.push(
        `  ${DIM}No completed agent results yet — /team status ${res.team_id} for progress${RESET}`,
      );
    } else {
      lines.push(`  ${DIM}No completed agent results.${RESET}`);
    }
  }

  if (res.agents.length === 0) {
    lines.push(`  ${DIM}No agent results recorded.${RESET}`);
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
      lines.push(
        `\n  ${aColor}•${RESET} ${FG_WHITE}${agent.id}${RESET} ${aColor}${agent.status}${RESET}`,
      );
      const meta = `    ${DIM}${agent.tokens_used.toLocaleString()} tokens · $${agent.cost_usd.toFixed(4)}${RESET}`;
      if (agent.status === "completed") {
        const text = res.results[agent.id];
        if (text) {
          for (const line of text.split("\n")) {
            lines.push(`    ${line}`);
          }
        } else {
          lines.push(`    ${DIM}(no result text)${RESET}`);
        }
        lines.push(meta);
      } else if (agent.status === "failed") {
        lines.push(
          `    ${agent.error ? FG_RED + agent.error + RESET : DIM + "(no error text)" + RESET}`,
        );
        lines.push(meta);
      }
    }
  }

  lines.push(
    `\n  ${DIM}${res.total_tokens.toLocaleString()} tokens · $${res.total_cost_usd.toFixed(4)}${RESET}\n`,
  );

  return lines;
}
