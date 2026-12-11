import {
  BOLD,
  DIM,
  FG_GREEN,
  FG_ORANGE,
  FG_RED,
  FG_WHITE,
  FG_YELLOW,
  RESET,
} from "../../colors.js";
import type { CliCommand, CliContext } from "../types.js";
import { formatTelemetryEvents } from "./telemetryFmt.js";
import { sanitizeTerminalText } from "../../sanitize.js";
import type { TelemetryEventsResult } from "../../protocol/telemetry.js";

/**
 * The extended subcommands (stats|trends|export) live in this private
 * handler — delegation instead of an unreachable duplicate registry
 * entry. The base command and this helper are an inseparable pair: the
 * base delegates its first token here and falls through for on|off and
 * the bare status view.
 */
async function telemetryExtended(args: string, ctx: CliContext): Promise<void> {
  const telArgs = args.trim();
  const parts = telArgs.split(/\s+/);
  const subCmd = parts[0] || "";

  if (subCmd === "stats") {
    ctx.startSpinner("Loading telemetry...");
    try {
      const result = await ctx.client.request<{
        total_turns: number;
        total_tokens: number;
        total_cost_usd: number;
        total_tools_called: number;
        sessions_count: number;
        files_modified: number;
        avg_response_time_ms: number;
        most_used_tool: string | null;
        shell_usage?: {
          programs: { program: string; invocations: number }[];
          shapes: { shape: string; invocations: number }[];
        };
        promise_nudges_by_trigger?: Record<string, number>;
        promise_nudge_retry_tool_calls?: number;
      }>("telemetryStats");
      ctx.stopSpinner();
      console.log(`\n${FG_ORANGE}${BOLD}Telemetry Stats${RESET}\n`);
      console.log(`  ${FG_WHITE}Turns:${RESET}       ${result.total_turns}`);
      console.log(
        `  ${FG_WHITE}Tokens:${RESET}      ${(result.total_tokens / 1000).toFixed(1)}K`,
      );
      console.log(
        `  ${FG_WHITE}Cost:${RESET}        $${result.total_cost_usd.toFixed(4)}`,
      );
      console.log(
        `  ${FG_WHITE}Tools Called:${RESET} ${result.total_tools_called}`,
      );
      console.log(
        `  ${FG_WHITE}Sessions:${RESET}     ${result.sessions_count}`,
      );
      console.log(
        `  ${FG_WHITE}Files Modified:${RESET} ${result.files_modified}`,
      );
      console.log(
        `  ${FG_WHITE}Avg Response:${RESET}  ${result.avg_response_time_ms.toFixed(0)}ms`,
      );
      if (result.most_used_tool)
        console.log(
          `  ${FG_WHITE}Top Tool:${RESET}     ${result.most_used_tool}`,
        );
      // Promise-guard measurement (#1058): always shown, 0 when none fired.
      {
        const byTrigger = result.promise_nudges_by_trigger ?? {};
        const total = Object.values(byTrigger).reduce((a, b) => a + b, 0);
        const retryTools = result.promise_nudge_retry_tool_calls ?? 0;
        console.log(`  ${FG_WHITE}Promise Nudges:${RESET} ${total}`);
        for (const [trigger, count] of Object.entries(byTrigger)) {
          console.log(
            `    ${DIM}${sanitizeTerminalText(trigger)}${RESET} ${count}`,
          );
        }
        console.log(`  ${FG_WHITE}Nudge Retry Tool:${RESET} ${retryTools}`);
      }
      if (result.shell_usage?.programs.length) {
        console.log(`  ${DIM}Shell Usage (lifetime):${RESET}`);
        for (const p of result.shell_usage.programs.slice(0, 8)) {
          const name = sanitizeTerminalText(p.program);
          console.log(
            `    ${FG_WHITE}${name}${RESET} ${DIM}×${p.invocations}${RESET}`,
          );
        }
      }
      console.log();
    } catch (err) {
      ctx.stopSpinner();
      console.error(`${FG_RED}${err}${RESET}`);
    }
    ctx.rl.prompt();
    return;
  }

  if (subCmd === "trends") {
    const days = parseInt(parts[1], 10) || 7;
    ctx.startSpinner(`Loading ${days}-day trends...`);
    try {
      const result = await ctx.client.request("telemetryTrends", { days });
      ctx.stopSpinner();
      if (result.count === 0) {
        console.log(
          `\n${DIM}No telemetry data for the last ${days} days.${RESET}\n`,
        );
      } else {
        console.log(
          `\n${FG_ORANGE}${BOLD}Daily Trends${RESET} ${DIM}(last ${days} days)${RESET}\n`,
        );
        console.log(
          `  ${DIM}Date         Turns  Tokens    Cost     Tools  Sessions${RESET}`,
        );
        for (const d of result.daily) {
          const tokensK = (d.tokens / 1000).toFixed(1) + "K";
          console.log(
            `  ${FG_WHITE}${d.date}${RESET}  ${String(d.turns).padStart(5)}  ${tokensK.padStart(7)}  $${d.cost.toFixed(3).padStart(7)}  ${String(d.tools).padStart(5)}  ${String(d.sessions).padStart(8)}`,
          );
        }
        console.log();
      }
    } catch (err) {
      ctx.stopSpinner();
      console.error(`${FG_RED}${err}${RESET}`);
    }
    ctx.rl.prompt();
    return;
  }

  if (subCmd === "export") {
    const format = parts[1] || "summary";
    if (!["json", "csv", "summary", "md", "markdown"].includes(format)) {
      console.log(
        `\n${FG_YELLOW}Usage: /telemetry export <json|csv|summary>${RESET}\n`,
      );
      ctx.rl.prompt();
      return;
    }
    ctx.startSpinner(`Exporting as ${format}...`);
    try {
      const result = await ctx.client.request<{ format: string; data: string }>(
        "telemetryExport",
        { format },
      );
      ctx.stopSpinner();
      console.log(`\n${FG_GREEN}✓ Exported (${format})${RESET}\n`);
      console.log(result.data);
      console.log();
    } catch (err) {
      ctx.stopSpinner();
      console.error(`${FG_RED}${err}${RESET}`);
    }
    ctx.rl.prompt();
    return;
  }

  if (subCmd === "events") {
    const parsedCount = parts[1] ? Number(parts[1]) : 20;
    const count =
      Number.isInteger(parsedCount) && parsedCount > 0 ? parsedCount : 20;
    ctx.startSpinner(`Loading last ${count} telemetry events...`);
    try {
      const result = await ctx.client.request<TelemetryEventsResult>(
        "telemetryEvents",
        { count },
      );
      ctx.stopSpinner();
      console.log(formatTelemetryEvents(result));
    } catch (err) {
      ctx.stopSpinner();
      console.error(`${FG_RED}${err}${RESET}`);
    }
    return;
  }

  // Falls through to /telemetry on|off handler
}

export const telemetryCommand: CliCommand = {
  name: "/telemetry",
  section: "Telemetry & Permissions",
  description:
    "Telemetry: /telemetry [status|on|off|stats|trends|events|export]",
  execute: async (args: string, ctx: CliContext): Promise<void> => {
    const arg = args.trim().toLowerCase();
    // Subcommands (stats|trends|events|export) live in the extended handler —
    // delegation instead of an unreachable duplicate registry entry.
    // Match on the first token so "export json" / "trends 30" pass
    // their arguments through.
    if (["stats", "trends", "events", "export"].includes(arg.split(/\s+/)[0])) {
      await telemetryExtended(arg, ctx);
      ctx.rl.prompt();
      return;
    }
    if (arg === "on" || arg === "off") {
      const enabled = arg === "on";
      try {
        const result = await ctx.client.request<{
          success: boolean;
          enabled: boolean;
        }>("telemetry.setEnabled", { enabled });
        console.log(
          `\n${result.enabled ? FG_GREEN + BOLD : FG_YELLOW + BOLD}Telemetry ${result.enabled ? "enabled" : "disabled"}${RESET} ${DIM}(events ${result.enabled ? "recorded to" : "not recorded to"} ~/.kervan/telemetry.db)${RESET}\n`,
        );
      } catch (err) {
        console.error(`${FG_RED}Failed to set telemetry: ${err}${RESET}`);
      }
      ctx.rl.prompt();
      return;
    }
    // Bare /telemetry (or "status") — show the live recording state.
    try {
      const result = await ctx.client.request<any>("telemetryStats", {});
      console.log(
        `\n${FG_ORANGE}${BOLD}Telemetry${RESET} ${DIM}recording: ${result.enabled ? "on" : "off"}${RESET}`,
      );
      console.log(`${DIM}  Storage: ~/.kervan/telemetry.db${RESET}`);
      console.log(
        `${DIM}  Usage: /telemetry <on|off|stats|trends|events|export>${RESET}\n`,
      );
    } catch (err) {
      console.error(`${FG_RED}Failed to get telemetry status: ${err}${RESET}`);
    }
    ctx.rl.prompt();
    return;
  },
};

export const telemetryCommands: CliCommand[] = [telemetryCommand];
