import { FG_YELLOW, RESET } from "../colors.js";
import { ONE_SHOT_COMMANDS } from "./oneShotCommands.js";

const BARE_COMMAND_RE = /^[a-z][a-z0-9._-]*$/;

export interface UnknownCommandRejection {
  message: string;
  exitCode: number;
}

function knownCommandNames(): string[] {
  const names: string[] = [];
  for (const cmd of ONE_SHOT_COMMANDS) {
    names.push(cmd.name);
    if (cmd.aliases) {
      for (const alias of cmd.aliases) {
        if (!alias.startsWith("/")) names.push(alias);
      }
    }
  }
  return names;
}

function editDistance(a: string, b: string): number {
  const dp: number[][] = Array.from({ length: a.length + 1 }, (_, i) =>
    Array.from({ length: b.length + 1 }, (_, j) =>
      i === 0 ? j : j === 0 ? i : 0,
    ),
  );
  for (let i = 1; i <= a.length; i++) {
    for (let j = 1; j <= b.length; j++) {
      const cost = a[i - 1] === b[j - 1] ? 0 : 1;
      dp[i][j] = Math.min(
        dp[i - 1][j] + 1,
        dp[i][j - 1] + 1,
        dp[i - 1][j - 1] + cost,
      );
    }
  }
  return dp[a.length][b.length];
}

function nearestCommands(word: string): string[] {
  const scored = knownCommandNames()
    .map((name) => ({
      name,
      dist: editDistance(word, name),
      prefix: name.startsWith(word) || word.startsWith(name),
    }))
    .filter((entry) => entry.prefix || entry.dist <= 3)
    .sort((a, b) => a.dist - b.dist || a.name.localeCompare(b.name));
  return scored.slice(0, 2).map((entry) => entry.name);
}

function extractFirstPositional(args: readonly string[]): string | undefined {
  for (let i = 0; i < args.length; i++) {
    const arg = args[i];
    if (arg === "-p" || arg === "--prompt") {
      if (i + 1 < args.length && args[i + 1].length > 0) return undefined;
      if (i + 1 < args.length) i++;
      continue;
    }
    if (arg.startsWith("--prompt=")) {
      if (arg.length > "--prompt=".length) return undefined;
      continue;
    }
    if (arg === "--think") {
      if (i + 1 < args.length && /^\d+$/.test(args[i + 1])) i++;
    } else if (arg === "--sandbox") {
      if (i + 1 < args.length && !args[i + 1].startsWith("-")) i++;
    } else if (!arg.startsWith("-")) {
      return arg;
    }
  }
  return undefined;
}

/**
 * Reject unknown slash or bare-word commands before the daemon is contacted so
 * typos and unimplemented monitoring verbs never turn into billable prompts or
 * misleading `session busy` errors (#815).
 */
export function checkUnknownCommand(
  args: readonly string[],
): UnknownCommandRejection | null {
  const firstPositional = extractFirstPositional(args);
  const slashTarget = args[0]?.startsWith("/")
    ? args[0]
    : firstPositional?.startsWith("/")
      ? firstPositional
      : undefined;
  if (slashTarget) {
    return {
      exitCode: 1,
      message:
        `${FG_YELLOW}Unknown command '${slashTarget}'. Slash commands are interactive commands meant to be run inside the Kervan chat client.${RESET}\n` +
        `Use 'kervan' without arguments to enter the chat client, or 'kervan --help' for CLI options.`,
    };
  }
  if (!firstPositional || !BARE_COMMAND_RE.test(firstPositional)) {
    return null;
  }
  if (knownCommandNames().includes(firstPositional)) {
    return {
      exitCode: 2,
      message:
        `unknown command placement for '${firstPositional}': place the subcommand first (e.g. 'kervan ${firstPositional} --json').\n` +
        `Use -p/--prompt to send '${firstPositional}' as a prompt.`,
    };
  }
  const hints = nearestCommands(firstPositional);
  const hintLine =
    hints.length > 0
      ? ` (did you mean ${hints.map((h) => `'${h}'`).join(" or ")}?)`
      : "";
  return {
    exitCode: 2,
    message:
      `unknown command: '${firstPositional}'${hintLine}\n` +
      `Run 'kervan --help' for available commands, or use -p/--prompt to send it as a prompt.`,
  };
}
