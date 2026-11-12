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
import type { CronAddResult, CronListResult } from "../../protocol/payloads.js";
import { timeSince } from "../timeSince.js";

export const cronCommand: CliCommand = {
  name: "/cron",
  section: "Templates & Automation",
  description: "Scheduled tasks: /cron add|list|remove|toggle",
  execute: async (args: string, ctx: CliContext): Promise<void> => {
    const cronArgs = args.trim();
    const parts = cronArgs.split(/\s+/);
    const subCmd = parts[0] || "";

    if (subCmd === "add") {
      // /cron add "name" "every 1h" prompt text here
      const nameMatch = cronArgs.match(/add\s+"([^"]+)"\s+"([^"]+)"\s+(.+)/);
      if (!nameMatch) {
        console.log(
          `\n${FG_YELLOW}Usage: /cron add "job name" "every 1h" <prompt>${RESET}`,
        );
        console.log(
          `${DIM}  Schedules: every 30m, every 2h, daily 09:00, weekly mon 09:00${RESET}\n`,
        );
        ctx.rl.prompt();
        return;
      }
      try {
        const result = await ctx.client.request<CronAddResult>("cronAdd", {
          name: nameMatch[1],
          schedule: nameMatch[2],
          prompt: nameMatch[3],
        });
        console.log(
          `\n${FG_GREEN}\u2713 Cron job created${RESET} ${DIM}[${result.job.id}] ${result.job.name} (${result.job.schedule})${RESET}\n`,
        );
      } catch (err) {
        console.error(`${FG_RED}${err}${RESET}`);
      }
    } else if (subCmd === "list" || subCmd === "") {
      try {
        const result = await ctx.client.request<CronListResult>("cronList");
        if (result.count === 0) {
          console.log(
            `\n${DIM}No cron jobs. Use /cron add to create one.${RESET}\n`,
          );
        } else {
          console.log(
            `\n${FG_ORANGE}${BOLD}Cron Jobs${RESET} ${DIM}(${result.count})${RESET}\n`,
          );
          for (const j of result.jobs) {
            const statusIcon = j.enabled
              ? `${FG_GREEN}●${RESET}`
              : `${FG_RED}●${RESET}`;
            const last = j.last_run ? timeSince(j.last_run) : "never";
            const prompt =
              j.prompt.length > 60 ? j.prompt.slice(0, 60) + "…" : j.prompt;
            console.log(
              `  ${statusIcon} ${FG_WHITE}${j.id}${RESET}  ${j.name}  ${DIM}${j.schedule}${RESET}  ${DIM}last: ${last}${RESET}`,
            );
            console.log(`    ${DIM}${prompt}${RESET}`);
          }
          console.log();
        }
      } catch (err) {
        console.error(`${FG_RED}${err}${RESET}`);
      }
    } else if (subCmd === "remove" || subCmd === "rm") {
      const jobId = parts[1];
      if (!jobId) {
        console.log(`${FG_YELLOW}Usage: /cron remove <id>${RESET}`);
        ctx.rl.prompt();
        return;
      }
      try {
        const result = await ctx.client.request<{ removed: boolean }>(
          "cronRemove",
          { id: jobId },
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
      const jobId = parts[1];
      if (!jobId) {
        console.log(`${FG_YELLOW}Usage: /cron toggle <id>${RESET}`);
        ctx.rl.prompt();
        return;
      }
      try {
        const result = await ctx.client.request<{ enabled: boolean }>(
          "cronToggle",
          { id: jobId },
        );
        console.log(
          `\n${result.enabled ? FG_GREEN + "Enabled" : FG_YELLOW + "Disabled"}${RESET}\n`,
        );
      } catch (err) {
        console.error(`${FG_RED}${err}${RESET}`);
      }
    } else {
      console.log(`\n${FG_ORANGE}${BOLD}Cron Commands${RESET}\n`);
      console.log(
        `  ${FG_WHITE}/cron list${RESET}                              ${DIM}List all jobs${RESET}`,
      );
      console.log(
        `  ${FG_WHITE}/cron add "name" "schedule" prompt${RESET}     ${DIM}Create a job${RESET}`,
      );
      console.log(
        `  ${FG_WHITE}/cron remove <id>${RESET}                      ${DIM}Delete a job${RESET}`,
      );
      console.log(
        `  ${FG_WHITE}/cron toggle <id>${RESET}                      ${DIM}Enable/disable${RESET}`,
      );
      console.log(
        `\n${DIM}  Schedules: every 30m, every 2h, daily 09:00, weekly mon 09:00${RESET}\n`,
      );
    }
    ctx.rl.prompt();
    return;
  },
};

export const cronCommands: CliCommand[] = [cronCommand];
