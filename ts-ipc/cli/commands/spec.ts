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

export const specCommand: CliCommand = {
  name: "/spec",
  section: "Templates & Automation",
  description: "Spec workflow: /spec list|new|edit|show|status|run",
  execute: async (args: string, ctx: CliContext): Promise<void> => {
    const specArgs = args.trim();
    const parts = specArgs.split(/\s+/).filter(Boolean);
    const sub = parts[0] || "";
    const rest = parts.slice(1).join(" ");

    if (sub === "list" || sub === "") {
      try {
        const result = await ctx.client.request<{ specs: any[] }>(
          "specList",
          {},
        );
        const specs = result.specs ?? [];
        if (specs.length === 0) {
          console.log(
            `\n${DIM}No specs. Use /spec new <name> to create one.${RESET}\n`,
          );
        } else {
          console.log(
            `\n${FG_ORANGE}${BOLD}Specs${RESET} ${DIM}(${specs.length})${RESET}\n`,
          );
          for (const s of specs) {
            const p = s.task_progress;
            const prog = p
              ? `  ${DIM}(${p.completed}/${p.total} tasks)${RESET}`
              : "";
            console.log(
              `  ${FG_WHITE}${s.feature_name}${RESET}  ${DIM}[${s.phase}${s.spec_type ? "/" + s.spec_type : ""}]${RESET}${prog}`,
            );
          }
          console.log();
        }
      } catch (err) {
        console.error(`${FG_RED}${err}${RESET}`);
      }
      ctx.rl.prompt();
      return;
    }

    if (sub === "new") {
      const name = rest.split(/\s+/)[0];
      if (!name) {
        console.log(
          `\n${FG_YELLOW}Usage: /spec new <name> [design] [bugfix]${RESET}\n`,
        );
        ctx.rl.prompt();
        return;
      }
      const params: Record<string, unknown> = { feature_name: name };
      const flags = parts.slice(1);
      if (flags.includes("design")) params.workflow = "design";
      if (flags.includes("bugfix")) params.spec_type = "bugfix";
      try {
        const result = await ctx.client.request<{
          feature_name: string;
          config: { workflow: string; phase: string; spec_type: string };
        }>("specNew", params);
        console.log(
          `\n${FG_GREEN}✓ Spec created:${RESET} ${FG_WHITE}${result.feature_name}${RESET}  ${DIM}[${result.config?.workflow} · ${result.config?.phase}]${RESET}\n`,
        );
      } catch (err: any) {
        console.error(`${FG_RED}${err?.message || err}${RESET}\n`);
      }
      ctx.rl.prompt();
      return;
    }

    if (sub === "edit") {
      // Read-only parity with the gateway `/spec edit` (#628/#632): print
      // the phase document; editing happens via `/spec new` inputs or the
      // workspace file.
      const name = rest.split(/\s+/)[0];
      if (!name) {
        console.log(
          `\n${FG_YELLOW}Usage: /spec edit <name> [requirements|design|tasks]${RESET}\n`,
        );
        ctx.rl.prompt();
        return;
      }
      const phase = rest.split(/\s+/)[1] || "requirements";
      try {
        const result = await ctx.client.request<{ content?: string }>(
          "specEdit",
          { feature_name: name, phase },
        );
        const content = (result?.content ?? "").trim();
        if (content) {
          console.log(
            `\n${FG_ORANGE}${BOLD}Spec${RESET} ${FG_WHITE}${name}${RESET} ${DIM}[${phase}]${RESET}\n`,
          );
          console.log(content);
          console.log();
        } else {
          console.log(
            `\n${DIM}No content for ${name} (phase: ${phase}).${RESET}\n`,
          );
        }
      } catch (err: any) {
        console.error(`${FG_RED}${err?.message || err}${RESET}\n`);
      }
      ctx.rl.prompt();
      return;
    }

    if (sub === "show" || sub === "status" || sub === "run") {
      const name = rest.split(/\s+/)[0];
      if (!name) {
        console.log(`\n${FG_YELLOW}Usage: /spec ${sub} <name>${RESET}\n`);
        ctx.rl.prompt();
        return;
      }
      try {
        if (sub === "show") {
          const s = await ctx.client.request<any>("specShow", {
            feature_name: name,
          });
          console.log(
            `\n${FG_ORANGE}${BOLD}Spec${RESET} ${FG_WHITE}${s.feature_name}${RESET}`,
          );
          console.log(
            `  ${FG_WHITE}Workflow:${RESET} ${s.workflow}   ${FG_WHITE}Phase:${RESET} ${s.phase}   ${FG_WHITE}Type:${RESET} ${s.spec_type}`,
          );
          if (s.task_progress) {
            console.log(
              `  ${FG_WHITE}Progress:${RESET} ${s.task_progress.completed}/${s.task_progress.total} tasks (${s.task_progress.in_progress} in progress)`,
            );
          }
          console.log();
        } else if (sub === "status") {
          const p = await ctx.client.request<any>("specStatus", {
            feature_name: name,
          });
          console.log(
            `\n${FG_ORANGE}${BOLD}Spec Status${RESET} ${FG_WHITE}${name}${RESET}`,
          );
          console.log(
            `  ${FG_WHITE}Total:${RESET} ${p.total}  ${FG_GREEN}Completed:${RESET} ${p.completed}  ${FG_YELLOW}In progress:${RESET} ${p.in_progress}\n`,
          );
        } else {
          const runParams: Record<string, unknown> = { feature_name: name };
          const taskId = rest.split(/\s+/)[1];
          if (taskId) runParams.task_id = taskId;
          const r = await ctx.client.request<any>("specRun", runParams);
          if (r.status === "all_complete") {
            console.log(
              `\n${FG_GREEN}✓ ${r.message ?? "All tasks are completed"}${RESET}\n`,
            );
          } else {
            console.log(
              `\n${FG_ORANGE}${BOLD}Next task${RESET} ${DIM}[${r.task_id}]${RESET}`,
            );
            console.log(`  ${r.task_description}\n`);
          }
        }
      } catch (err: any) {
        console.error(`${FG_RED}${err?.message || err}${RESET}\n`);
      }
      ctx.rl.prompt();
      return;
    }

    // Unknown /spec subcommand — show usage
    console.log(`\n${FG_ORANGE}${BOLD}Spec Commands${RESET}\n`);
    console.log(
      `  ${FG_WHITE}/spec list${RESET}                    ${DIM}List specs${RESET}`,
    );
    console.log(
      `  ${FG_WHITE}/spec new <name> [design] [bugfix]${RESET}  ${DIM}Create a spec${RESET}`,
    );
    console.log(
      `  ${FG_WHITE}/spec edit <name> [requirements|design|tasks]${RESET}  ${DIM}Print a phase document${RESET}`,
    );
    console.log(
      `  ${FG_WHITE}/spec show <name>${RESET}             ${DIM}Show spec summary${RESET}`,
    );
    console.log(
      `  ${FG_WHITE}/spec status <name>${RESET}           ${DIM}Task progress counts${RESET}`,
    );
    console.log(
      `  ${FG_WHITE}/spec run <name>${RESET}              ${DIM}Show next pending task${RESET}\n`,
    );
    ctx.rl.prompt();
    return;
  },
};

export const specCommands: CliCommand[] = [specCommand];
