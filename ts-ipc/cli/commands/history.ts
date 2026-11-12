import type { CliCommand, CliContext } from "../types.js";
import { showHistory } from "../showHistory.js";

export const historyCommands: CliCommand[] = [
  {
    name: "/history",
    section: "Conversation",
    description: "Recent conversation: /history [n]",
    execute: async (args: string, ctx: CliContext): Promise<void> => {
      const count = parseInt(args.trim(), 10) || 10;
      await showHistory(ctx.client, count);
      ctx.printPrompt();
    },
  },
];
