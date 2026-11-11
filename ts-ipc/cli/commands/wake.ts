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
import { timeSince } from "../timeSince.js";

export const wakeCommand: CliCommand = {
  name: "/wake",
  section: "Templates & Automation",
  description: "Event wake-ups: /wake add|list|history|remove|toggle",
  execute: async (args: string, ctx: CliContext): Promise<void> => {
    const wakeArgs = args.trim();
    const parts = wakeArgs.split(/\s+/);
    const subCmd = parts[0] || "";

    if (subCmd === "add") {
      // /wake add "name" "team.completed" prompt text here
      const addMatch = wakeArgs.match(/add\s+"([^"]+)"\s+"([^"]+)"\s+(.+)/);
      if (!addMatch) {
        console.log(
          `\n${FG_YELLOW}Usage: /wake add "name" "team.completed" <prompt>${RESET}`,
        );
        console.log(
          `${DIM}  Patterns: team.completed, task.completed, artifact.created, cron.job_finished, task.*, *${RESET}\n`,
        );
        ctx.rl.prompt();
        return;
      }
      try {
        const result = await ctx.client.request<{ subscription: any }>(
          "wakeAdd",
          {
            name: addMatch[1],
            event_pattern: addMatch[2],
            prompt: addMatch[3],
          },
        );
        console.log(
          `\n${FG_GREEN}\u2713 Wake subscription created${RESET} ${DIM}[${result.subscription.id}] ${result.subscription.name} on ${result.subscription.event_pattern}${RESET}\n`,
        );
      } catch (err) {
        console.error(`${FG_RED}${err}${RESET}`);
      }
    } else if (subCmd === "list" || subCmd === "") {
      try {
        const result = await ctx.client.request<{
          subscriptions: any[];
          count: number;
        }>("wakeList");
        if (result.count === 0) {
          console.log(
            `\n${DIM}No wake subscriptions. Use /wake add to create one.${RESET}\n`,
          );
        } else {
          console.log(
            `\n${FG_ORANGE}${BOLD}Wake Subscriptions${RESET} ${DIM}(${result.count})${RESET}\n`,
          );
          for (const s of result.subscriptions) {
            const statusIcon = s.enabled
              ? `${FG_GREEN}●${RESET}`
              : `${FG_RED}●${RESET}`;
            const last = s.last_fired ? timeSince(s.last_fired) : "never";
            const prompt =
              s.prompt.length > 60 ? s.prompt.slice(0, 60) + "…" : s.prompt;
            console.log(
              `  ${statusIcon} ${FG_WHITE}${s.id}${RESET}  ${s.name}  ${DIM}${s.event_pattern}${RESET}  ${DIM}last: ${last}${RESET}`,
            );
            console.log(`    ${DIM}${prompt}${RESET}`);
          }
          console.log();
        }
      } catch (err) {
        console.error(`${FG_RED}${err}${RESET}`);
      }
    } else if (subCmd === "history" || subCmd === "status") {
      try {
        const result = await ctx.client.request<{
          history: any[];
          fired_total: number;
          skipped_total: number;
        }>("wakeStatus");
        console.log(
          `\n${FG_ORANGE}${BOLD}Wake History${RESET} ${DIM}(fired ${result.fired_total}, skipped ${result.skipped_total})${RESET}\n`,
        );
        if (result.history.length === 0) {
          console.log(`  ${DIM}No wake activity yet.${RESET}`);
        }
        for (const h of result.history.slice(-15).reverse()) {
          const icon =
            h.action === "fired"
              ? `${FG_GREEN}✓${RESET}`
              : `${FG_YELLOW}–${RESET}`;
          const detail = h.result ?? h.detail ?? "";
          console.log(
            `  ${icon} ${DIM}${timeSince(h.timestamp)}${RESET} ${h.subscription} ${DIM}[${h.event_kind}]${RESET}`,
          );
          if (detail) {
            console.log(`    ${DIM}${detail.slice(0, 100)}${RESET}`);
          }
        }
        console.log();
      } catch (err) {
        console.error(`${FG_RED}${err}${RESET}`);
      }
    } else if (subCmd === "remove" || subCmd === "rm") {
      const subId = parts[1];
      if (!subId) {
        console.log(`${FG_YELLOW}Usage: /wake remove <id>${RESET}`);
        ctx.rl.prompt();
        return;
      }
      try {
        const result = await ctx.client.request<{ removed: boolean }>(
          "wakeRemove",
          { id: subId },
        );
        console.log(
          result.removed
            ? `\n${FG_GREEN}\u2713 Removed${RESET}\n`
            : `\n${FG_YELLOW}Not found${RESET}\n`,
        );
      } catch (err) {
        console.error(`${FG_RED}${err}${RESET}`);
      }
    } else if (subCmd === "toggle") {
      const subId = parts[1];
      if (!subId) {
        console.log(`${FG_YELLOW}Usage: /wake toggle <id>${RESET}`);
        ctx.rl.prompt();
        return;
      }
      try {
        const result = await ctx.client.request<{ enabled: boolean }>(
          "wakeToggle",
          { id: subId },
        );
        console.log(
          `\n${result.enabled ? FG_GREEN + "Enabled" : FG_YELLOW + "Disabled"}${RESET}\n`,
        );
      } catch (err) {
        console.error(`${FG_RED}${err}${RESET}`);
      }
    } else {
      console.log(`\n${FG_ORANGE}${BOLD}Wake Commands${RESET}\n`);
      console.log(
        `  ${FG_WHITE}/wake list${RESET}                                        ${DIM}List subscriptions${RESET}`,
      );
      console.log(
        `  ${FG_WHITE}/wake add "name" "pattern" prompt${RESET}                ${DIM}Subscribe to events${RESET}`,
      );
      console.log(
        `  ${FG_WHITE}/wake history${RESET}                                     ${DIM}Recent fired/skipped wakes${RESET}`,
      );
      console.log(
        `  ${FG_WHITE}/wake remove <id>${RESET}                                 ${DIM}Delete a subscription${RESET}`,
      );
      console.log(
        `  ${FG_WHITE}/wake toggle <id>${RESET}                                 ${DIM}Enable/disable${RESET}`,
      );
      console.log(
        `\n${DIM}  Patterns: team.completed, task.completed, artifact.created, cron.job_finished, task.*, *${RESET}\n`,
      );
    }
    ctx.rl.prompt();
    return;
  },
};

export const wakeCommands: CliCommand[] = [wakeCommand];
