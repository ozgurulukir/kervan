import { BOLD, DIM, FG_GREEN, FG_ORANGE, FG_RED, RESET } from "../../colors.js";
import type { CliCommand, CliContext } from "../types.js";

export const docCommands: CliCommand[] = [
  {
    name: "/doc",
    section: "Input & Integrations",
    description: "Attach PDF/DOCX document for next message",
    execute: async (args: string, ctx: CliContext): Promise<void> => {
      const filePath = args.trim();
      if (!filePath) {
        console.log(`\n${FG_ORANGE}${BOLD}Usage:${RESET} /doc <filepath>`);
        console.log(
          `  ${DIM}Attach a PDF or DOCX file to the next message.${RESET}`,
        );
        console.log(`  ${DIM}Supported formats: .pdf, .docx${RESET}`);
        console.log(`  ${DIM}Max file size: 10MB${RESET}\n`);
        ctx.printPrompt();
        return;
      }
      try {
        const result = await ctx.client.request<{
          attachment: Record<string, unknown>;
          file_path: string;
        }>("docUpload", { file_path: filePath });
        // Staging goes through the CliContext seam: the attachment list
        // itself is REPL-loop state (consumed+reassigned by the submit
        // paths) and must stay in cli.ts.
        ctx.stageAttachment(result.attachment);
        const basename = filePath.split("/").pop() || filePath;
        console.log(
          `\n${FG_GREEN}📎 Attached:${RESET} ${basename} ${DIM}(will be sent with next message)${RESET}\n`,
        );
      } catch (err: any) {
        const msg = err?.message || String(err);
        console.log(`\n${FG_RED}❌ ${msg}${RESET}\n`);
      }
      ctx.printPrompt();
    },
  },
];
