/**
 * Daemon launcher for the CLI: spawns the Rust core detached (`--daemon
 * --cwd`), re-verifying the binary right before spawn to narrow the TOCTOU
 * window (#462), and resolves the advertised socket path from startup
 * stdout ("SOCKET:").
 */

import { spawn } from "child_process";
import { startSpinner, stopSpinner } from "./spinner.js";
import { verifyCoreBinary } from "../coreBinary.js";

export interface StartNewDaemonOptions {
  /** Startup wait ceiling; defaults to 60s. Test seam for the timeout path. */
  startupTimeoutMs?: number;
}

export async function startNewDaemon(
  binaryPath: string,
  sandboxMode?: string,
  options: StartNewDaemonOptions = {},
): Promise<string> {
  const startupTimeoutMs = options.startupTimeoutMs ?? 60000;
  startSpinner("Starting Kervan engine...");
  try {
    // Re-check immediately before spawn to narrow the TOCTOU window (#462).
    verifyCoreBinary(binaryPath);

    // Build daemon args: always include --daemon and --cwd; forward --sandbox if set
    const daemonArgs: string[] = ["--daemon", "--cwd", process.cwd()];
    if (sandboxMode) {
      daemonArgs.push("--sandbox", sandboxMode);
    }

    const child = spawn(binaryPath, daemonArgs, {
      cwd: process.cwd(),
      stdio: ["ignore", "pipe", "pipe"],
      env: process.env,
      detached: true, // Survives parent exit
    });

    // Don't let the child keep the parent alive
    child.unref();

    let stderr = "";
    child.stderr?.on("data", (d: Buffer) => {
      stderr += d.toString();
    });

    // True once stdout reported the socket; after that the exit listener only
    // reaps the unref'd child, it must not reject.
    let socketSeen = false;

    const socketPath = await new Promise<string>((resolve, reject) => {
      let buf = "";
      const timer = setTimeout(() => {
        child.kill();
        reject(new Error(`Timeout waiting for engine startup.\n${stderr}`));
      }, startupTimeoutMs);

      child.on("exit", (code) => {
        // Attached to the unref'd child, so the exit is observed (reaped)
        // even after the parent moved on. Before the socket line an exit is
        // a launch failure worth reporting NOW — e.g. a pipe bind the running
        // service daemon already owns dies with "Access is denied" within
        // milliseconds, and waiting out the 60s timer left the operator
        // staring at a hung spinner (#915).
        if (socketSeen) return;
        clearTimeout(timer);
        reject(
          new Error(
            `Engine exited before reporting its socket (exit code ${code}).\n${stderr}`,
          ),
        );
      });

      child.stdout?.on("data", (data: Buffer) => {
        buf += data.toString();
        for (const line of buf.split("\n")) {
          if (line.startsWith("SOCKET:")) {
            socketSeen = true;
            clearTimeout(timer);
            // Detach stdout after getting socket path
            child.stdout?.removeAllListeners();
            child.stderr?.removeAllListeners();
            resolve(line.slice("SOCKET:".length).trim());
            return;
          }
        }
      });
      child.on("error", (e) => {
        clearTimeout(timer);
        reject(e);
      });
    });

    return socketPath;
  } finally {
    // Every failure path above (verify, spawn error/exit, timeout) rejects
    // before the success return; without this the ref'd spinner interval
    // keeps the CLI process alive, flooding stderr every 80ms (#1515).
    stopSpinner();
  }
}
