/**
 * Hermetic regression tests for `/telegram start` log-open failures (#1525).
 *
 * `fs.openSync(tgLogFile, "a")` used to run outside any try/catch, so an
 * ENOENT/EACCES (nonexistent or read-only state root) escaped `execute` and,
 * through registry → cli.ts → pasteInput, terminated the REPL as an unhandled
 * rejection instead of printing an error and re-prompting.
 *
 * Each case plants a valid gateway script under the temp home so
 * `verifyCoreBinary` passes and execution actually reaches the log open,
 * then makes that open fail deterministically (log path is a directory, a
 * read-only file, or a state root that does not exist at all): `execute`
 * must resolve, print the failure, and prompt exactly once.
 */
import assert from "node:assert/strict";
import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import { describe, it } from "node:test";
import { telegramCommands } from "./telegram.js";
import type { CliContext } from "../types.js";

const ANSI = /\u001b\[[0-9;]*m/g;

interface CapturedRun {
  output: string;
  prompted: number;
}

async function runStart(homeDir: string): Promise<CapturedRun> {
  const savedHome = process.env.KERVAN_HOME;
  const lines: string[] = [];
  let prompted = 0;
  const originalLog = console.log;
  const originalError = console.error;
  const ctx = {
    printPrompt: () => {
      prompted += 1;
    },
  } as unknown as CliContext;
  process.env.KERVAN_HOME = homeDir;
  console.log = (...a: unknown[]) => lines.push(a.join(" "));
  console.error = (...a: unknown[]) => lines.push(a.join(" "));
  try {
    await telegramCommands[0].execute("start", ctx);
  } finally {
    console.log = originalLog;
    console.error = originalError;
    if (savedHome === undefined) delete process.env.KERVAN_HOME;
    else process.env.KERVAN_HOME = savedHome;
  }
  return { output: lines.join("\n").replace(ANSI, ""), prompted };
}

/** Temp home with a valid gateway script so the pre-spawn verify passes. */
function makeHome(): string {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "kervan-tg-startlog-"));
  const scriptDir = path.join(dir, "gateways", "telegram", "src");
  fs.mkdirSync(scriptDir, { recursive: true });
  const script = path.join(scriptDir, "gateway.ts");
  fs.writeFileSync(script, "export {};\n");
  fs.chmodSync(script, 0o644);
  return dir;
}

function removeHome(dir: string): void {
  // A case may leave the log path read-only; restore writability for rm.
  try {
    fs.chmodSync(path.join(dir, "telegram-gateway.log"), 0o644);
  } catch {}
  fs.rmSync(dir, { recursive: true, force: true });
}

/**
 * Never-created state root under a temp parent, so the log open fails with
 * ENOENT — the issue's named repro. The gateway script is reachable via the
 * scriptDir candidate in this checkout (and, in a packaged install, not at
 * all: then `verifyCoreBinary` refuses first and the ENOENT assertion fails
 * loudly rather than silently passing on the wrong error).
 */
function makeMissingHome(): { parent: string; homeDir: string } {
  const parent = fs.mkdtempSync(path.join(os.tmpdir(), "kervan-tg-enoent-"));
  // homeDir is the never-created sibling under the temp parent.
  const homeDir = path.join(parent, "missing-home");
  return { parent, homeDir };
}

describe("/telegram start log-open failure (#1525)", () => {
  it("prints the error and re-prompts when the state root does not exist (ENOENT)", async () => {
    const { parent, homeDir } = makeMissingHome();
    try {
      const run = await runStart(homeDir);
      assert.match(run.output, /Failed to start Telegram gateway/);
      assert.match(run.output, /ENOENT/);
      assert.equal(run.prompted, 1, "REPL must re-prompt exactly once");
      assert.equal(
        fs.existsSync(homeDir),
        false,
        "start must not create the missing state root as a side effect",
      );
    } finally {
      fs.rmSync(parent, { recursive: true, force: true });
    }
  });

  it("prints the error and re-prompts when the log path is a directory", async () => {
    const homeDir = makeHome();
    try {
      fs.mkdirSync(path.join(homeDir, "telegram-gateway.log"));
      const run = await runStart(homeDir);
      assert.match(run.output, /Failed to start Telegram gateway/);
      assert.equal(run.prompted, 1, "REPL must re-prompt exactly once");
    } finally {
      removeHome(homeDir);
    }
  });

  it("prints the error and re-prompts when the log file is read-only", async (t) => {
    if (process.platform === "win32") {
      t.skip("POSIX mode bits do not gate writes on this host");
      return;
    }
    if (process.getuid?.() === 0) {
      t.skip("root bypasses file writability");
      return;
    }
    const homeDir = makeHome();
    try {
      const logFile = path.join(homeDir, "telegram-gateway.log");
      fs.writeFileSync(logFile, "");
      fs.chmodSync(logFile, 0o444);
      const run = await runStart(homeDir);
      assert.match(run.output, /Failed to start Telegram gateway/);
      assert.equal(run.prompted, 1, "REPL must re-prompt exactly once");
    } finally {
      removeHome(homeDir);
    }
  });
});
