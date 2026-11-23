/**
 * One-shot global subcommand runners (`kervan health|mesh|evolution|trust|
 * config`): each connects to the running daemon (or, for `trust`, forwards
 * to the Rust binary) without opening a chat session, prints, and returns a
 * process exit code. Dispatched from cli.ts before the session path (#370).
 */

import { spawnSync } from "child_process";
import * as fs from "fs";
import { IpcClient } from "../client.js";
import {
  connectUntilClosed,
  fsProbeSupported,
  resolveDaemonConnectPath,
} from "../platform.js";
import { formatToolHealth, type ToolHealthData } from "../toolHealth.js";
import {
  BOLD,
  DIM,
  FG_GREEN,
  FG_ORANGE,
  FG_RED,
  FG_YELLOW,
  RESET,
} from "../colors.js";
import {
  evolutionExport,
  evolutionHelp,
  evolutionStats,
  meshCommand,
  parseEvolutionArgs,
} from "./commands/index.js";
import type { CliContext } from "./types.js";
import { startSpinner, stopSpinner } from "./spinner.js";
import { reloadDaemonConfig } from "./configRecovery.js";
import { verifyCoreBinary } from "../coreBinary.js";

/**
 * One-shot `kervan health`: query the running daemon's tool health and
 * print it. Read-only — unlike the prompt path this never spawns a daemon.
 * Exit code 1 when the query fails or any tool is Disabled.
 */
export async function runHealthCommand(args: string[]): Promise<number> {
  const verbose = args.includes("all");
  const asJson = args.includes("--json");
  const socketPath = resolveDaemonConnectPath(process.cwd());
  // POSIX: stat the socket file. win32: skip — the path is a named pipe,
  // which cannot be stat'ed; absence surfaces from the connect itself.
  if (fsProbeSupported() && !fs.existsSync(socketPath)) {
    console.error("❌ No running daemon found. Start one with: kervan");
    return 1;
  }
  const client = new IpcClient({ requestTimeoutMs: 10_000 });
  let data: ToolHealthData;
  try {
    // win32: pipes cannot be stat'ed, so the existsSync pre-check above is
    // skipped there and absence surfaces from the connect itself.
    if (!(await connectUntilClosed(client, socketPath))) {
      console.error("❌ No running daemon found. Start one with: kervan");
      return 1;
    }
    await client.request("initialize", {
      cwd: process.cwd(),
      settings: {},
      protocol_version: "1", // #457: the daemon now refuses initialize without a declared version
      shared_session_id: "default",
    });
    data = await client.request<ToolHealthData>("toolHealth", {});
  } catch (err) {
    const message = err instanceof Error ? err.message : String(err);
    console.error(`❌ Failed to query daemon tool health: ${message}`);
    return 1;
  } finally {
    client.disconnect();
  }
  if (asJson) console.log(JSON.stringify(data, null, 2));
  else console.log(`\n${formatToolHealth(data, { verbose })}\n`);
  return data.summary.disabled > 0 ? 1 : 0;
}

/**
 * One-shot `kervan mesh [<sub>]`: query or manage fleet mesh operations
 * through the control channel without submitting a chat message or participating
 * in message-session busy arbitration.
 */
export async function runMeshCommand(args: string[]): Promise<number> {
  if (args.includes("-h") || args.includes("--help") || args[0] === "help") {
    console.log(
      `\n${FG_ORANGE}${BOLD}Kervan Fleet Mesh CLI${RESET}\n\n` +
        `${BOLD}USAGE:${RESET}\n` +
        `  kervan mesh [status|peers|scan|pending|pair <endpoint|alias>|approve <id> [tier]|reject <id>|block <id>|unblock <id>]\n\n` +
        `${BOLD}SUBCOMMANDS:${RESET}\n` +
        `  status                 Show fleet mesh topology and local node status\n` +
        `  peers                  List connected and pinned mesh peers\n` +
        `  scan                   Scan local network for active mesh peers\n` +
        `  pending                List candidate nodes quarantined at Consent Gate\n` +
        `  pair <endpoint|alias>  Initiate outbound handshake with peer\n` +
        `  approve <id> [tier]    Approve quarantined node (worker, director, admin)\n` +
        `  reject <id>            Reject quarantined node\n` +
        `  block <id>             Block peer from mesh communication\n` +
        `  unblock <id> [tier]    Unblock and restore peer to specified tier\n`,
    );
    return 0;
  }

  const socketPath = resolveDaemonConnectPath(process.cwd());
  // POSIX: stat the socket file. win32: skip — the path is a named pipe,
  // which cannot be stat'ed; absence surfaces from the connect itself.
  if (fsProbeSupported() && !fs.existsSync(socketPath)) {
    console.error("❌ No running daemon found. Start one with: kervan");
    return 1;
  }
  const client = new IpcClient({ requestTimeoutMs: 15_000 });
  try {
    // win32: the existsSync pre-check is skipped for pipes (cannot be
    // stat'ed); absence surfaces here from the connect itself.
    if (!(await connectUntilClosed(client, socketPath))) {
      console.error("❌ No running daemon found. Start one with: kervan");
      return 1;
    }
    await client.request("initialize", {
      cwd: process.cwd(),
      settings: {},
      protocol_version: "1", // #457: the daemon now refuses initialize without a declared version
      shared_session_id: "mesh-control",
    });

    const ctx: Partial<CliContext> = {
      client,
      socketPath,
      startSpinner,
      stopSpinner,
      rl: { prompt: () => {} } as any,
      printPrompt: () => {},
      isStreaming: false,
      currentText: "",
      toolCount: 0,
      queryStartTime: 0,
    };

    await meshCommand.execute(args.join(" "), ctx as CliContext);
    return 0;
  } catch (err) {
    stopSpinner();
    const message = err instanceof Error ? err.message : String(err);
    console.error(`❌ Mesh command failed: ${message}`);
    return 1;
  } finally {
    client.disconnect();
  }
}

/**
 * One-shot `kervan evolution [stats|export]`: read the daemon's trajectory
 * attribution (#382) without a chat session. Read-mostly — `stats` is
 * read-only, `export` writes the (already redacted) training JSONL to the
 * operator-supplied path. Renderers are shared with the `/evolution` REPL
 * command so both surfaces print the same layout.
 */
export async function runEvolutionCommand(args: string[]): Promise<number> {
  const invocation = parseEvolutionArgs(args.join(" "));
  if (invocation.sub === "help" || invocation.sub === "error") {
    console.log(evolutionHelp);
    if (invocation.sub === "error") {
      console.error(`${FG_YELLOW}${invocation.message}${RESET}`);
      return 1;
    }
    return 0;
  }

  const socketPath = resolveDaemonConnectPath(process.cwd());
  // POSIX: stat the socket file. win32: skip — the path is a named pipe,
  // which cannot be stat'ed; absence surfaces from the connect itself.
  if (fsProbeSupported() && !fs.existsSync(socketPath)) {
    console.error("❌ No running daemon found. Start one with: kervan");
    return 1;
  }
  const client = new IpcClient({ requestTimeoutMs: 30_000 });
  try {
    if (!(await connectUntilClosed(client, socketPath))) {
      console.error("❌ No running daemon found. Start one with: kervan");
      return 1;
    }
    await client.request("initialize", {
      cwd: process.cwd(),
      settings: {},
      protocol_version: "1", // #457: the daemon now refuses initialize without a declared version
      shared_session_id: "evolution-control",
    });

    if (invocation.sub === "stats") {
      console.log(await evolutionStats(client, { json: invocation.json }));
    } else {
      console.log(await evolutionExport(client, invocation.path));
    }
    return 0;
  } catch (err) {
    const message = err instanceof Error ? err.message : String(err);
    console.error(`❌ Evolution command failed: ${message}`);
    return 1;
  } finally {
    client.disconnect();
  }
}

/**
 * One-shot `kervan trust <sub>`: manage the workspace trust registry.
 * Forwards to the Rust core binary so canonicalization and the registry
 * digest stay byte-identical with the daemon-side trust gate (engine/trust/).
 * Works without a running daemon — it edits the global config directly.
 */
export function runTrustCommand(args: string[], binaryPath: string): number {
  try {
    verifyCoreBinary(binaryPath);
  } catch (err) {
    console.error(
      `${FG_RED}❌ ${err instanceof Error ? err.message : String(err)}${RESET}`,
    );
    return 1;
  }
  const res = spawnSync(binaryPath, ["trust", ...args], { stdio: "inherit" });
  if (res.error) {
    console.error(
      `❌ Could not run the kervan-core binary at '${binaryPath}': ${res.error.message}\n` +
        `Build it with: cargo build --release (inside kervan-core/)`,
    );
    return 1;
  }
  return res.status ?? 1;
}

/**
 * One-shot `kervan config <sub>` — `reload` is the recovery command of the
 * workspace trust gate (#370).
 *
 * It talks to the daemon **without** `initialize`, so the per-connection gate
 * (which fires on the handshake with the client cwd) never sees this
 * invocation: an operator in an untrusted or moved workspace can still make a
 * fresh `kervan trust add` visible to a running daemon, no restart needed.
 * See `cli/globalCommands.ts` for the exemption list this belongs to.
 */
export async function runConfigCommand(args: string[]): Promise<number> {
  if (args[0] !== "reload") {
    console.error(
      `${FG_YELLOW}Unknown 'kervan config' subcommand${args[0] ? ` '${args[0]}'` : ""}.${RESET}\n` +
        `Use 'kervan config reload' to re-read the global config in a running daemon.`,
    );
    return 2;
  }
  const socketPath = resolveDaemonConnectPath(process.cwd());
  const outcome = await reloadDaemonConfig(socketPath);
  switch (outcome.status) {
    case "reloaded": {
      console.log(`${FG_GREEN}✓ Configuration reloaded${RESET}`);
      for (const item of outcome.nonReloadableIgnored) {
        console.log(
          `  ${FG_ORANGE}⚠ Ignored (requires daemon restart):${RESET} ${item}`,
        );
      }
      return 0;
    }
    case "no-daemon":
      // Nothing to reload: the next daemon start reads the config from disk,
      // so the operator's `kervan trust add` is already effective.
      console.log(
        `${DIM}No running daemon found — nothing to reload. ` +
          `The next daemon start reads the config from disk.${RESET}`,
      );
      return 0;
    case "stale-daemon":
      console.error(
        `${FG_RED}Daemon at ${socketPath} predates the pre-handshake recovery path (#370).${RESET}\n` +
          `Restart it once; after that 'kervan config reload' works in an untrusted workspace.`,
      );
      return 1;
    case "error":
      console.error(
        `${FG_RED}Failed to reload config: ${outcome.message}${RESET}`,
      );
      return 1;
  }
}
