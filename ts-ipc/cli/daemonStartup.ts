/**
 * Daemon launcher for the CLI: spawns the Rust core detached (`--daemon
 * --cwd`), re-verifying the binary right before spawn to narrow the TOCTOU
 * window (#462), and resolves the advertised socket path from startup
 * stdout ("SOCKET:").
 */

import { spawn } from "child_process";
import { startSpinner, stopSpinner } from "./spinner.js";
import { verifyCoreBinary } from "../coreBinary.js";

export async function startNewDaemon(
  binaryPath: string,
  sandboxMode?: string,
): Promise<string> {
  startSpinner("Starting Kervan engine...");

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

  // Prevent zombie: ensure daemon child is reaped even after we unref'd.
  // Without this, if the daemon crashes, its zombie persists because
  // we removed all listeners and the parent never waitpid()'s it.
  child.on("exit", () => {});

  let stderr = "";
  child.stderr?.on("data", (d: Buffer) => {
    stderr += d.toString();
  });

  const socketPath = await new Promise<string>((resolve, reject) => {
    let buf = "";
    const timer = setTimeout(() => {
      child.kill();
      reject(new Error(`Timeout waiting for engine startup.\n${stderr}`));
    }, 60000);

    child.stdout?.on("data", (data: Buffer) => {
      buf += data.toString();
      for (const line of buf.split("\n")) {
        if (line.startsWith("SOCKET:")) {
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

  stopSpinner();
  return socketPath;
}
