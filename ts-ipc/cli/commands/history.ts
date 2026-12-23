import type { CliCommand, CliContext } from "../types.js";
import { parsePositiveInt } from "../flagParser.js";
import { showHistory } from "../showHistory.js";

export const historyCommands: CliCommand[] = [
  {
    name: "/history",
    section: "Conversation",
    description: "Recent conversation: /history [n]",
    execute: async (args: string, ctx: CliContext): Promise<void> => {
      const raw = args.trim();
      const count = raw === "" ? 10 : parsePositiveInt(raw);
      if (count === null) {
        console.error(
          `Usage: /history [n] (expected a positive integer, got '${raw}')`,
        );
        ctx.printPrompt();
        return;
      }
      await showHistory(ctx.client, count);
      ctx.printPrompt();
    },
  },
];
