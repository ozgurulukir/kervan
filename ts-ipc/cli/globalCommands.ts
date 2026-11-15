/**
 * Global (workspace-independent) commands — the recovery surface that must
 * stay reachable when the workspace trust gate refuses the current directory
 * (#370).
 *
 * The gate itself fires daemon-side on `initialize` (client-supplied cwd), so
 * a CLI command "bypasses" it only by never opening a session. That property
 * is not free: it depends on the command's dispatch staying ahead of the
 * session path AND on every daemon-side RPC it needs being reachable without a
 * handshake (`kervan-core/src/recovery.rs`). This module is the single place
 * that states the list, so the fail-closed remediation text, the CLI dispatch
 * and the tests cannot drift apart.
 *
 * Membership rule — a command qualifies only if it is workspace-independent:
 * it opens no session, evaluates no workspace and only reads or writes
 * daemon-wide state (global config / trust registry). Anything that opens a
 * session or touches workspace state (`kervan skills status`, `kervan health`,
 * `kervan -p …`, a bare `kervan`) stays gated by design.
 */

export interface GlobalCommand {
  /** Wire form, as the operator types it (no leading `kervan`). */
  readonly command: string;
  /** One line: why this command never needs the workspace to be trusted. */
  readonly why: string;
}

export const GLOBAL_COMMANDS: readonly GlobalCommand[] = [
  {
    command: "trust add '<path>'",
    why: "writes the global trust registry directly (no daemon, no session)",
  },
  {
    command: "trust list",
    why: "reads the global trust registry only",
  },
  {
    command: "trust revoke <path|sha>",
    why: "writes the global trust registry only",
  },
  {
    command: "config reload",
    why: "re-reads the global config in the running daemon; no session, no workspace state",
  },
  {
    command: "doctor",
    why: "local diagnostics over the binary, config file and daemon socket",
  },
  {
    command: "version / --version",
    why: "prints the CLI version; purely local",
  },
  {
    command: "completion <bash|zsh|fish>",
    why: "prints a shell completion script; purely local",
  },
];

/**
 * Ordered recovery sequence for a refused workspace. Derived from the same
 * list the dispatch uses, so every command named here is genuinely exempt.
 */
export function recoverySteps(path: string): string[] {
  return [`kervan trust add '${path}'`, "kervan config reload"];
}

/**
 * True when `argv` (the arguments after the binary name) names a global
 * command — i.e. one that never opens a session and therefore never trips the
 * workspace gate.
 */
export function isGlobalCommand(argv: readonly string[]): boolean {
  const first = argv[0];
  const second = argv[1];
  if (first === undefined) return false;
  switch (first) {
    case "trust":
      return (
        second === "add" ||
        second === "list" ||
        second === "revoke" ||
        second === undefined ||
        second === "-h" ||
        second === "--help"
      );
    case "config":
      // Only the workspace-independent subcommand; `config set` is a global
      // write too, but it is not part of the recovery path and deliberately
      // not advertised as one.
      return second === "reload";
    case "doctor":
      return true;
    case "completion":
      return true;
    case "-v":
    case "--version":
    case "-h":
    case "--help":
      return true;
    default:
      return false;
  }
}

/**
 * Operator-facing fail-closed remediation, shared by every TS surface that
 * renders a `workspace_untrusted` refusal. Names only commands that work.
 */
export function workspaceUntrustedRemediation(path: string): string[] {
  const [grant, reload] = recoverySteps(path);
  return [
    `    ${grant}    # persistent grant (add --scope read-only for least privilege)`,
    `    ${reload}    # a running daemon now sees the entry; no restart needed`,
    "  both commands are workspace-independent and are not gated;",
    "  `kervan trust list` shows the registry and `kervan doctor` checks the daemon.",
    "  KERVAN_TRUST_WORKSPACE=1 is a daemon-startup one-shot only; it does not affect CLI invocations.",
  ];
}
