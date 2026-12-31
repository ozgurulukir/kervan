/**
 * Static CLI text surfaces: the interactive welcome banner, `--help` and
 * `--version`. Output here is contract (tests pin the layouts), so the text
 * stays byte-identical with the pre-extraction entry.
 */

import { BOLD, DIM, FG_GRAY, FG_GREEN, FG_ORANGE, RESET } from "../colors.js";
// Single-sourced package version (scripts/release-sync-version.sh keeps this
// in lockstep with kervan-core/Cargo.toml); replaces the stale hardcoded
// "kervan 2.1.0" constant.
import packageJson from "../package.json";
import { terminalColumns } from "../terminalWidth.js";
import { renderOneShotCommands } from "./oneShotCommands.js";

export function printWelcome(sessionId: string, model: string, cwd: string) {
  const line = "─".repeat(Math.max(0, Math.min(terminalColumns(80) - 2, 70)));

  console.log(
    `${FG_ORANGE}${BOLD}  Welcome to Kervan ${RESET}${DIM}v${packageJson.version}${RESET}`,
  );
  console.log(`${FG_GRAY}${line}${RESET}`);
  console.log(`  ${DIM}Session${RESET}  ${sessionId}`);
  console.log(`  ${DIM}Model${RESET}    ${FG_GREEN}${model}${RESET}`);
  console.log(`  ${DIM}CWD${RESET}      ${cwd}`);
  console.log(`${FG_GRAY}${line}${RESET}`);
  console.log();
  console.log(
    `  ${DIM}Type your message and press Enter. /help for all commands.${RESET}`,
  );
  console.log();
}

export function printHelp(): void {
  console.log(
    `${FG_ORANGE}${BOLD}Kervan v${packageJson.version}${RESET} — AI coding assistant powered by Rust\n`,
  );
  console.log(`${BOLD}USAGE:${RESET}`);
  console.log(`  kervan [OPTIONS] [PROMPT]`);
  console.log(`  <command> | kervan [OPTIONS] [PROMPT]\n`);
  console.log(`${BOLD}COMMANDS:${RESET}`);
  // The command list lives in one place (`cli/oneShotCommands.ts`) and is
  // pinned against the dispatch chain by `oneShotCommands.test.ts`, so a new
  // one-shot subcommand cannot be added to one surface and forgotten on the
  // other (#390).
  for (const line of renderOneShotCommands()) {
    console.log(line);
  }
  console.log("");
  console.log(`${BOLD}OPTIONS:${RESET}`);
  console.log(
    `  -p, --prompt <text> Run one-shot prompt and exit (non-interactive)`,
  );
  console.log(
    `  -y, --yes           One-shot mode: auto-approve permission requests`,
  );
  console.log(
    `                      (without it, every permission ask is denied)`,
  );
  console.log(`      --json          Output result in structured JSON format`);
  console.log(
    `      --resume <id>   Resume session <id> instead of a fresh one`,
  );
  console.log(`      --session <id>  Run in session <id> (alias of --resume)`);
  console.log(`      --new-session   Start a fresh session (one-shot default)`);
  console.log(
    `                      --resume wins over --session and --new-session.`,
  );
  console.log(
    `                      Interactive: --resume/--session are honoured too; without a flag the REPL uses "default".`,
  );
  console.log(
    `      --sandbox <mod> Sandbox isolation mode: bwrap | docker | none`,
  );
  console.log(
    `      --think [token] Enable extended thinking with token budget`,
  );
  console.log(`      --vim           Enable Vim modal keybindings`);
  console.log(`      --debug         Enable debug latency instrumentation`);
  console.log(`  -v, --version       Show version`);
  console.log(`  -h, --help          Show this help message\n`);
  console.log(`${BOLD}EXAMPLES:${RESET}`);
  console.log(`  kervan                              # Interactive chat REPL`);
  console.log(
    `  kervan init                         # Set up an LLM provider (first run)`,
  );
  console.log(
    `  kervan "Explain this project"       # One-shot command execution`,
  );
  console.log(`  git diff | kervan "Write a commit"  # Piped stdin execution`);
  console.log(`  kervan "List functions" --json      # JSON output`);
  console.log(
    `  kervan doctor --probe               # Diagnose system + provider health\n`,
  );
}

export function printVersion(): void {
  console.log(`kervan ${packageJson.version}`);
}
