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
import { parsePositiveInt } from "../flagParser.js";
import { formatTelemetryEvents, formatTelemetryStats } from "./telemetryFmt.js";
import type {
  TelemetryEventsResult,
  TelemetryStatsResult,
} from "../../protocol/telemetry.js";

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
      const result =
        await ctx.client.request<TelemetryStatsResult>("telemetryStats");
      ctx.stopSpinner();
      // Shared formatter (#1134, arm 3): REPL stats render identically to
      // `kervan telemetry stats` — recording state, failed/aborted turns,
      // promise nudges, Turns by Origin, and shell usage all come from
      // formatTelemetryStats; the inline renderer here was a second impl.
      console.log(formatTelemetryStats(result));
    } catch (err) {
      ctx.stopSpinner();
      console.error(`${FG_RED}${err}${RESET}`);
    }
    ctx.rl.prompt();
    return;
  }

  if (subCmd === "trends") {
    const rawDays = parts[1];
    const days = rawDays === undefined ? 7 : parsePositiveInt(rawDays);
    if (days === null) {
      console.error(
        `${FG_YELLOW}Usage: /telemetry trends [days] (expected a positive integer, got '${rawDays}')${RESET}`,
      );
      ctx.rl.prompt();
      return;
    }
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
    const rawCount = parts[1];
    const count = rawCount === undefined ? 20 : parsePositiveInt(rawCount);
    if (count === null) {
      console.error(
        `${FG_YELLOW}Usage: /telemetry events [count] (expected a positive integer, got '${rawCount}')${RESET}`,
      );
      return;
    }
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
