import {
  BOLD,
  DIM,
  FG_BLUE,
  FG_GREEN,
  FG_ORANGE,
  FG_RED,
  FG_WHITE,
  FG_YELLOW,
  RESET,
} from "../../colors.js";
import type { CliCommand, CliContext } from "../types.js";

export const templateCommand: CliCommand = {
  name: "/template",
  section: "Templates & Automation",
  description: "Workflow templates: /template list|create|delete|export|import",
  execute: async (args: string, ctx: CliContext): Promise<void> => {
    const tplArgs = args.trim();
    const parts = tplArgs.split(/\s+/);
    const subCmd = parts[0] || "";

    if (subCmd === "list" || subCmd === "") {
      try {
        const result = await ctx.client.request<{
          templates: any[];
          count: number;
        }>("templateList");
        if (result.count === 0) {
          console.log(
            `\n${DIM}No templates found. Use /template create to create one.${RESET}\n`,
          );
        } else {
          console.log(
            `\n${FG_ORANGE}${BOLD}Templates${RESET} ${DIM}(${result.count})${RESET}\n`,
          );
          for (const t of result.templates) {
            const builtin = t.builtin ? ` ${FG_BLUE}[builtin]${RESET}` : "";
            const trigger = t.trigger
              ? ` ${DIM}trigger:${RESET} ${FG_WHITE}${t.trigger}${RESET}`
              : "";
            console.log(`  ${FG_WHITE}${BOLD}${t.name}${RESET}${builtin}`);
            console.log(
              `    ${DIM}${t.description || "No description"}${RESET}  v${t.version}${trigger}  ${DIM}steps:${t.steps_count} vars:${t.variables_count}${RESET}`,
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

    if (subCmd === "create") {
      const rest = tplArgs.slice("create".length).trim();
      const match = rest.match(/^(\S+)\s+(\S+)\s+(.+)/);
      if (!match) {
        console.log(
          `\n${FG_YELLOW}Usage: /template create <name> <trigger> <description>${RESET}\n`,
        );
        ctx.rl.prompt();
        return;
      }
      const name = match[1];
      const trigger = match[2];
      const description = match[3];
      const templateJson = JSON.stringify({
        name,
        trigger,
        description,
        version: "1.0.0",
        workflow: [],
        variables: {},
      });
      try {
        await ctx.client.request("templateCreate", { json: templateJson });
        console.log(
          `\n${FG_GREEN}✓ Template created:${RESET} ${FG_WHITE}${name}${RESET} ${DIM}${trigger}${RESET}`,
        );
        console.log(
          `${DIM}  (no workflow steps yet — full workflows come from /template import)${RESET}`,
        );
      } catch (err) {
        console.error(`${FG_RED}${err}${RESET}`);
      }
      ctx.rl.prompt();
      return;
    }

    if (subCmd === "delete" || subCmd === "rm") {
      const name = parts.slice(1).join(" ");
      if (!name) {
        console.log(`\n${FG_YELLOW}Usage: /template delete <name>${RESET}\n`);
        ctx.rl.prompt();
        return;
      }
      try {
        await ctx.client.request("templateDelete", { name });
        console.log(
          `\n${FG_GREEN}✓ Template deleted:${RESET} ${FG_WHITE}${name}${RESET}\n`,
        );
      } catch (err) {
        console.error(`${FG_RED}${err}${RESET}`);
      }
      ctx.rl.prompt();
      return;
    }

    if (subCmd === "export") {
      const name = parts.slice(1).join(" ");
      if (!name) {
        console.log(`\n${FG_YELLOW}Usage: /template export <name>${RESET}\n`);
        ctx.rl.prompt();
        return;
      }
      try {
        const result = await ctx.client.request<{
          name: string;
          template: any;
        }>("templateExport", { name });
        console.log(`\n${FG_ORANGE}${BOLD}Template: ${result.name}${RESET}\n`);
        console.log(JSON.stringify(result.template, null, 2));
        console.log();
      } catch (err) {
        console.error(`${FG_RED}${err}${RESET}`);
      }
      ctx.rl.prompt();
      return;
    }

    if (subCmd === "import") {
      const url = parts.slice(1).join(" ");
      if (!url) {
        console.log(`\n${FG_YELLOW}Usage: /template import <url>${RESET}\n`);
        ctx.rl.prompt();
        return;
      }
      ctx.startSpinner("Importing template...");
      try {
        const result = await ctx.client.request<{
          success: boolean;
          name: string;
          trigger: string;
        }>("templateImport", { url });
        ctx.stopSpinner();
        console.log(
          `\n${FG_GREEN}✓ Template imported:${RESET} ${FG_WHITE}${result.name}${RESET} ${DIM}${result.trigger}${RESET}\n`,
        );
      } catch (err) {
        ctx.stopSpinner();
        console.error(`${FG_RED}${err}${RESET}`);
      }
      ctx.rl.prompt();
      return;
    }

    console.log(`\n${FG_ORANGE}${BOLD}Template Commands${RESET}\n`);
    console.log(
      `  ${FG_WHITE}/template list${RESET}                    ${DIM}List all templates${RESET}`,
    );
    console.log(
      `  ${FG_WHITE}/template create <name> <t> <d>${RESET}    ${DIM}Create a template${RESET}`,
    );
    console.log(
      `  ${FG_WHITE}/template delete <name>${RESET}             ${DIM}Delete a template${RESET}`,
    );
    console.log(
      `  ${FG_WHITE}/template export <name>${RESET}             ${DIM}Export template as JSON${RESET}`,
    );
    console.log(
      `  ${FG_WHITE}/template import <url>${RESET}              ${DIM}Import template from URL${RESET}\n`,
    );
    ctx.rl.prompt();
    return;
  },
};

export const templateCommands: CliCommand[] = [templateCommand];
