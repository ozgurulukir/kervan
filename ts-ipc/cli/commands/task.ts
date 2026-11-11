import {
  BOLD,
  DIM,
  FG_GRAY,
  FG_GREEN,
  FG_ORANGE,
  FG_RED,
  FG_WHITE,
  FG_YELLOW,
  RESET,
} from "../../colors.js";
import type { CliCommand, CliContext } from "../types.js";

export const taskCommand: CliCommand = {
  name: "/task",
  aliases: ["/tasks"],
  section: "Templates & Automation",
  description:
    "Background tasks: /task run|list|status|stop (/tasks = full alias)",
  execute: async (args: string, ctx: CliContext): Promise<void> => {
    const taskArgs = args.trim();
    const parts = taskArgs.split(/\s+/);
    const subCmd = parts[0] || "";

    if (subCmd === "run") {
      const desc = taskArgs
        .slice("run".length)
        .trim()
        .replace(/^["']|["']$/g, "");
      if (!desc) {
        console.log(`\n${FG_YELLOW}Usage: /task run "description"${RESET}\n`);
        ctx.rl.prompt();
        return;
      }
      ctx.startSpinner("Creating background task...");
      try {
        const result = await ctx.client.request<{ task_id: string }>(
          "taskCreate",
          {
            description: desc,
            prompt: desc,
          },
        );
        ctx.stopSpinner();
        console.log(
          `\n${FG_GREEN}${BOLD}Task created${RESET} ${DIM}id=${result.task_id}${RESET}\n`,
        );
      } catch (err) {
        ctx.stopSpinner();
        console.error(`${FG_RED}Failed to create task: ${err}${RESET}`);
      }
      ctx.rl.prompt();
      return;
    }

    if (subCmd === "list" || subCmd === "") {
      try {
        const result = await ctx.client.request<{
          tasks: Array<{
            id: string;
            description: string;
            status: string | { Failed: string };
            created_at: string;
            completed_at: string | null;
            result: string | null;
          }>;
          count: number;
        }>("taskList");
        if (result.count === 0) {
          console.log(`\n${DIM}No background tasks.${RESET}\n`);
        } else {
          console.log(
            `\n${FG_ORANGE}${BOLD}Background Tasks${RESET} ${DIM}(${result.count})${RESET}\n`,
          );
          for (const t of result.tasks) {
            const statusStr =
              typeof t.status === "string"
                ? t.status
                : t.status &&
                    typeof t.status === "object" &&
                    "Failed" in t.status
                  ? `Failed: ${t.status.Failed}`
                  : JSON.stringify(t.status);
            const statusIcon =
              statusStr === "Running"
                ? `${FG_YELLOW}●${RESET}`
                : statusStr === "Completed"
                  ? `${FG_GREEN}●${RESET}`
                  : statusStr === "Aborted"
                    ? `${FG_GRAY}●${RESET}`
                    : `${FG_RED}●${RESET}`;
            const desc =
              t.description.length > 50
                ? t.description.slice(0, 50) + "…"
                : t.description;
            console.log(
              `  ${statusIcon} ${FG_WHITE}${t.id}${RESET}  ${desc}  ${DIM}${statusStr}${RESET}`,
            );
          }
          console.log();
        }
      } catch (err) {
        console.error(`${FG_RED}Failed to list tasks: ${err}${RESET}`);
      }
      ctx.rl.prompt();
      return;
    }

    if (subCmd === "status") {
      const taskId = parts[1] || "";
      if (!taskId) {
        console.log(`\n${FG_YELLOW}Usage: /task status <id>${RESET}\n`);
        ctx.rl.prompt();
        return;
      }
      try {
        const t = await ctx.client.request<{
          id: string;
          description: string;
          status: string | { Failed: string };
          created_at: string;
          completed_at: string | null;
          result: string | null;
        }>("taskStatus", { task_id: taskId });
        const statusStr =
          typeof t.status === "string"
            ? t.status
            : t.status && typeof t.status === "object" && "Failed" in t.status
              ? `Failed: ${t.status.Failed}`
              : JSON.stringify(t.status);
        const statusColor =
          statusStr === "Running"
            ? FG_YELLOW
            : statusStr === "Completed"
              ? FG_GREEN
              : statusStr.startsWith("Failed")
                ? FG_RED
                : FG_GRAY;
        console.log(
          `\n${FG_ORANGE}${BOLD}Task${RESET} ${FG_WHITE}${t.id}${RESET}`,
        );
        console.log(
          `  ${FG_WHITE}Status:${RESET}  ${statusColor}${statusStr}${RESET}`,
        );
        console.log(`  ${FG_WHITE}Desc:${RESET}    ${t.description}`);
        console.log(
          `  ${FG_WHITE}Created:${RESET} ${DIM}${t.created_at}${RESET}`,
        );
        if (t.completed_at)
          console.log(
            `  ${FG_WHITE}Done:${RESET}    ${DIM}${t.completed_at}${RESET}`,
          );
        if (t.result) {
          const preview =
            t.result.length > 150 ? t.result.slice(0, 150) + "…" : t.result;
          console.log(`  ${FG_WHITE}Result:${RESET}  ${DIM}${preview}${RESET}`);
        }
        console.log();
      } catch (err) {
        console.error(`${FG_RED}${err}${RESET}`);
      }
      ctx.rl.prompt();
      return;
    }

    if (subCmd === "stop") {
      const taskId = parts[1] || "";
      if (!taskId) {
        console.log(`\n${FG_YELLOW}Usage: /task stop <id>${RESET}\n`);
        ctx.rl.prompt();
        return;
      }
      try {
        const result = await ctx.client.request<{ stopped: boolean }>(
          "taskStop",
          { task_id: taskId },
        );
        if (result.stopped) {
          console.log(`\n${FG_GREEN}Task ${taskId} stopped.${RESET}\n`);
        } else {
          console.log(
            `\n${FG_YELLOW}Task ${taskId} was not running or not found.${RESET}\n`,
          );
        }
      } catch (err) {
        console.error(`${FG_RED}${err}${RESET}`);
      }
      ctx.rl.prompt();
      return;
    }

    // Unknown /task subcommand
    console.log(
      `\n${FG_YELLOW}Usage: /task run "desc" | /task list | /task status <id> | /task stop <id>${RESET}\n`,
    );
    ctx.rl.prompt();
    return;
  },
};

export const taskCommands: CliCommand[] = [taskCommand];
