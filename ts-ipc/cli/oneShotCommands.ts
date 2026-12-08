/**
 * The one-shot CLI subcommands — `kervan <command> …`, the surface that runs
 * outside the REPL.
 *
 * Two things used to drift here (#390):
 *
 * 1. `kervan --help` carried its own hard-coded `COMMANDS:` list, so adding a
 *    dispatch to `cli.ts` and forgetting the help line (or the reverse) was
 *    invisible. [`ONE_SHOT_COMMANDS`] is now the single source of that list:
 *    `printHelp()` only renders it, and `oneShotCommands.test.ts` pins it
 *    against the dispatch chain in `cli.ts` and against `docs/USAGE.md`.
 * 2. The generic `-h/--help` catch-all in `cli.ts` ran *before* the subcommand
 *    dispatches, so `kervan skills --help` answered with the TOP-LEVEL help.
 *    [`wantsHelp`] plus [`oneShotHelpText`] let a known subcommand answer its
 *    own `--help` first; the generic catch-all is only a fallback.
 *
 * Not every one-shot command's usage text lives here — and that is deliberate:
 *
 * * `init` renders its own flags in `onboard.ts` (`printInitHelp`),
 * * `mesh` renders its own subcommands in `runMeshCommand` (`cli.ts`),
 * * `trust` and `skills` FORWARD `--help` to the Rust binary, which owns the
 *   authoritative usage text (`kervan-core trust|skills --help`),
 * * `config`, `doctor`, `health`, `sessions`, `status`, `evolution` and
 *   `completion` have no other home, so their text is below.
 *
 * Nothing in this module opens a session, spawns a daemon or costs a model
 * call: every function here is pure text.
 */

import { evolutionHelp } from "./commands/evolution.js";
import { modelHelp } from "./modelCmd.js";
import { telemetryHelp } from "./telemetryRunner.js";

export interface OneShotCommand {
  /** `argv[0]` as the operator types it, without the leading `kervan`. */
  readonly name: string;
  /**
   * Other spellings that dispatch to the same runner (`kervan mesh` and the
   * typed `/mesh` both reach `runMeshCommand`).
   */
  readonly aliases?: readonly string[];
  /** Left column of `kervan --help` (`kervan <usage>`). */
  readonly usage: string;
  /** Right column of `kervan --help`. */
  readonly summary: string;
}

/**
 * Every subcommand `cli.ts` dispatches before it can reach the session path,
 * in the order `kervan --help` lists them.
 */
export const ONE_SHOT_COMMANDS: readonly OneShotCommand[] = [
  {
    name: "init",
    aliases: ["onboard"],
    usage: "init",
    summary: "Interactive LLM provider setup (wizard; alias: onboard)",
  },
  {
    name: "doctor",
    usage: "doctor [--probe]",
    summary: "Run system diagnostics (live provider check with --probe)",
  },
  {
    name: "diag",
    usage: "diag [--json] [--timeout <ms>]",
    summary: "Pre-handshake daemon health probe, process stats & stall check",
  },
  {
    name: "health",
    usage: "health [all]",
    summary: "Show daemon tool health (--json for raw output)",
  },
  {
    name: "sessions",
    usage: "sessions [--json]",
    summary: "List live daemon sessions (read-only snapshot)",
  },
  {
    name: "model",
    usage: "model <list|set <session> <model>>",
    summary: "List models or switch any live session's active model",
  },
  {
    name: "status",
    usage: "status [--json]",
    summary: "Daemon uptime, retention counters and the last crash (pre-handshake)",
  },
  {
    name: "mesh",
    aliases: ["/mesh"],
    usage: "mesh [command]",
    summary: "Inspect fleet mesh, discover peers, and pair nodes",
  },
  {
    name: "evolution",
    usage: "evolution [command]",
    summary:
      "Trajectory attribution: stats [--json] | export --out <path>",
  },
  {
    name: "telemetry",
    usage: "telemetry [subcmd]",
    summary:
      "Telemetry stats, trends, events, export, or on/off (no session)",
  },
  {
    name: "skills",
    usage: "skills [command]",
    summary:
      "Skills scan/install: status [--json] | install --bundled --source <dir>",
  },
  {
    name: "trust",
    usage: "trust add|list|revoke",
    summary: "Manage workspace trust (add --scope full|read-only)",
  },
  {
    name: "config",
    usage: "config reload",
    summary: "Re-read the global config in a running daemon (works untrusted)",
  },
  {
    name: "completion",
    usage: "completion <bash|zsh|fish>",
    summary: "Print a shell completion script (bash, zsh, fish)",
  },
];

/** Width of the usage column in `kervan --help` (longer usages get two spaces). */
const USAGE_COLUMN = 20;

/**
 * The `COMMANDS:` rows of `kervan --help`, one per [`ONE_SHOT_COMMANDS`] entry.
 * `printHelp()` prints these verbatim, so the help cannot list a command the
 * dispatch does not have (or miss one it does).
 */
export function renderOneShotCommands(): string[] {
  return ONE_SHOT_COMMANDS.map((command) => {
    // Long usages overflow the column; keep at least two spaces of gutter.
    const gutter =
      command.usage.length >= USAGE_COLUMN
        ? `${command.usage}  `
        : command.usage.padEnd(USAGE_COLUMN);
    return `  ${gutter}${command.summary}`;
  });
}

/**
 * True when `argv` asks for help. Only `-h`/`--help` count — `help` as a bare
 * word stays the per-command convention (`kervan mesh help`), handled by the
 * runner that owns it.
 */
export function wantsHelp(argv: readonly string[]): boolean {
  return argv.includes("-h") || argv.includes("--help");
}

/**
 * Help text for the one-shot subcommands whose usage lives in this half of the
 * codebase. `null` means "no text here" — the subcommand either renders its own
 * (`init`, `mesh`) or forwards `--help` to the Rust binary (`trust`, `skills`).
 */
export function oneShotHelpText(command: string | undefined): string | null {
  switch (command) {
    case "config":
      return configHelp;
    case "doctor":
      return doctorHelp;
    case "diag":
      return diagHelp;
    case "health":
      return healthHelp;
    case "sessions":
      return sessionsHelp;
    case "model":
      return modelHelp;
    case "status":
      return statusHelp;
    case "evolution":
      return evolutionHelp;
    case "telemetry":
      return telemetryHelp;
    case "completion":
      return completionHelp;
    default:
      return null;
  }
}

/**
 * `kervan config --help`. `reload` is the recovery command of the workspace
 * trust gate (#370): it talks to the daemon without `initialize`, so it works
 * in an untrusted or moved workspace.
 */
export const configHelp =
  `\nkervan config — re-read the global config in a running daemon\n\n` +
  `USAGE: kervan config reload\n\n` +
  `reload asks the running daemon to re-read ~/.kervan/config.json — new-session\n` +
  `model defaults, concurrency limits and operational knobs — without disconnecting\n` +
  `clients (live sessions keep their own active model until switched with\n` +
  `/model or kervan model set) and without opening a session, so it also works in\n` +
  `an untrusted or moved workspace. A stopped daemon needs no reload: its next\n` +
  `start reads the config from disk.\n`;

/** `kervan doctor --help`. */
export const doctorHelp =
  `\nkervan doctor — system diagnostics\n\n` +
  `USAGE: kervan doctor [--probe]\n\n` +
  `Checks the Rust core binary, the config file and primary profile, the API\n` +
  `credentials (masked), the daemon socket and the sandbox backend. Purely\n` +
  `local: no session and no model call.\n\n` +
  `FLAGS:\n` +
  `  --probe       Verify the configured provider with a free authenticated\n` +
  `                metadata call (GET /v1/models) — never a billable completion\n` +
  `  -h, --help    Show this help\n`;

/** `kervan diag --help`. */
export const diagHelp =
  `\nkervan diag — pre-handshake daemon diagnostic probe\n\n` +
  `USAGE: kervan diag [--json] [--timeout <ms>]\n\n` +
  `Probes the daemon via the pre-handshake health RPC without opening a\n` +
  `session, reporting process stats and stalled-turn counts within a bounded\n` +
  `deadline (default 2500ms).\n\n` +
  `FLAGS:\n` +
  `  --json            Print raw diagnostic JSON\n` +
  `  --timeout <ms>    Fail explicitly if daemon does not answer in time\n` +
  `  -h, --help        Show this help\n`;

/** `kervan health --help`. */
export const healthHelp =
  `\nkervan health — daemon tool health\n\n` +
  `USAGE: kervan health [all] [--json]\n\n` +
  `Reads the running daemon's tool-health snapshot over IPC. Read-only: it\n` +
  `never spawns a daemon. Exit 1 when the query fails or any tool is Disabled,\n` +
  `so a script can gate on it.\n\n` +
  `ARGS:\n` +
  `  all           Include every tracked tool, not just the summary\n` +
  `  --json        Print the raw toolHealth payload\n` +
  `  -h, --help    Show this help\n`;

/** `kervan status --help`. */
export const statusHelp =
  `\nkervan status — daemon health, without a session handshake\n\n` +
  `USAGE: kervan status [--json]\n\n` +
  `Sends the pre-handshake 'health' RPC, so it answers even when a session\n` +
  `handshake is wedged. Reports uptime, version, live sessions and attached\n` +
  `clients, the session-retention counters, and the newest crash artifact the\n` +
  `panic hook left behind (time, pid, version, first line of the message).\n` +
  `Reading a crash artifact never deletes it.\n\n` +
  `ARGS:\n` +
  `  --json        Print the raw health payload\n` +
  `  -h, --help    Show this help\n`;

/** `kervan sessions --help`. */
export const sessionsHelp =
  `\nkervan sessions — live daemon sessions\n\n` +
  `USAGE: kervan sessions [--json]\n\n` +
  `Reads the daemon's session snapshot over IPC. Read-only: no chat turn, no\n` +
  `model call. Shows each live session's kind, cwd, model, attached clients,\n` +
  `turn-busy flag and last activity, plus a bounded set of persisted sessions.\n\n` +
  `ARGS:\n` +
  `  --json        Print the raw sessionsList payload\n` +
  `  -h, --help    Show this help\n`;

/**
 * `kervan completion --help`. The word list these scripts carry is NOT repeated
 * here: it is derived from [`ONE_SHOT_COMMANDS`] by `cli/completion.ts`, so a
 * new subcommand reaches the generated scripts (and this table) at once (#392).
 */
export const completionHelp =
  `\nkervan completion — print a shell completion script\n\n` +
  `USAGE: kervan completion <bash|zsh|fish>\n\n` +
  `Prints a completion script for the named shell on stdout and exits 0. It\n` +
  `completes the one-shot subcommands listed by 'kervan --help', derived from\n` +
  `the same table, so it cannot advertise a command the CLI does not dispatch.\n` +
  `Flags are not completed: the CLI parses them ad hoc. Pure text — no session,\n` +
  `no daemon, no model call — so it also works in an untrusted workspace.\n\n` +
  `An unknown shell prints this usage on stderr and exits 2, so a script that\n` +
  `forwards $SHELL cannot fail silently.\n\n` +
  `LOAD IT:\n` +
  `  bash:  eval "$(kervan completion bash)"\n` +
  `  zsh:   eval "$(kervan completion zsh)"\n` +
  `  fish:  kervan completion fish | source\n\n` +
  `INSTALL IT:\n` +
  `  bash:  kervan completion bash > /etc/bash_completion.d/kervan\n` +
  `  zsh:   kervan completion zsh > "\${fpath[1]}/_kervan"\n` +
  `  fish:  kervan completion fish > ~/.config/fish/completions/kervan.fish\n`;

/**
 * `/evolution`'s usage text, re-exported so the CLI has ONE import site for
 * one-shot help while the words stay with the module that renders the slash
 * command (same text on both surfaces, by construction).
 */
export { evolutionHelp };
