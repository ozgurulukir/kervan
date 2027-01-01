/**
 * Hermetic regression tests for `/telegram start` and `/telegram status`
 * identity checks (#1523).
 *
 * Both branches used to trust raw `process.kill(pid, 0)` liveness: a stale
 * pidfile whose pid was recycled to any live process made `start` refuse
 * forever ("already running") without cleaning the file, and `status`
 * report the unrelated process as the gateway. The fix applies the exact
 * argv identity check from `telegramStopTarget.ts` (already used by `stop`)
 * and removes the stale pid file on mismatch.
 *
 * The live pid planted here is this test process's own pid: it definitely
 * answers `kill(pid, 0)`, and on Linux its `/proc/<pid>/cmdline` is the
 * test runner's argv — a JS runtime running a test file, never an exact
 * `…/telegram/…/gateway.ts|gateway.js` script argument. That is the
 * recycled-pid shape: alive, but verifiably not the gateway. Off Linux the
 * helper defers (no `/proc` to check), so each identity case skips with the
 * reason instead of asserting host state.
 */
import assert from "node:assert/strict";
import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import { describe, it } from "node:test";
import { telegramCommands } from "./telegram.js";
import type { CliContext } from "../../cli/types.js";

const ANSI = /\u001b\[[0-9;]*m/g;

interface CapturedRun {
  output: string;
  prompted: number;
}

async function runTelegram(
  args: string,
  homeDir: string,
): Promise<CapturedRun> {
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
    await telegramCommands[0].execute(args, ctx);
  } finally {
    console.log = originalLog;
    console.error = originalError;
    if (savedHome === undefined) delete process.env.KERVAN_HOME;
    else process.env.KERVAN_HOME = savedHome;
  }
  return {
    output: lines.join("\n").replace(ANSI, ""),
    prompted,
  };
}

async function withHome(
  fn: (homeDir: string, pidFile: string) => Promise<void>,
): Promise<void> {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "kervan-tg-identity-"));
  try {
    await fn(dir, path.join(dir, "telegram-gateway.pid"));
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
}

function plantPidFile(pidFile: string, pid: number): void {
  fs.writeFileSync(
    pidFile,
    JSON.stringify({ pid, bot_username: "kervan_test_bot" }),
  );
}

// Spawn the real gateway check against process.pid: alive via
// kill(pid, 0), but its cmdline names this test file, not the exact
// telegram gateway script — the recycled-pid repro.
const LIVE_NON_GATEWAY_PID = process.pid;

describe("/telegram status identity check (#1523)", () => {
  it("reports a recycled pid as not running and removes the stale pid file", async (t) => {
    if (process.platform !== "linux") {
      t.skip("identity check reads /proc/<pid>/cmdline; no seam on this host");
      return;
    }
    await withHome(async (homeDir, pidFile) => {
      plantPidFile(pidFile, LIVE_NON_GATEWAY_PID);
      const run = await runTelegram("status", homeDir);
      assert.match(run.output, /not running \(stale PID file/);
      assert.doesNotMatch(run.output, /is running/);
      assert.equal(
        fs.existsSync(pidFile),
        false,
        "stale pid file must be removed when identity verification fails",
      );
    });
  });
});

describe("/telegram start identity check (#1523)", () => {
  it("does not refuse with 'already running' for a recycled pid, and cleans the stale pid file", async (t) => {
    if (process.platform !== "linux") {
      t.skip("identity check reads /proc/<pid>/cmdline; no seam on this host");
      return;
    }
    await withHome(async (homeDir, pidFile) => {
      plantPidFile(pidFile, LIVE_NON_GATEWAY_PID);
      const run = await runTelegram("start", homeDir);
      assert.doesNotMatch(
        run.output,
        /already running/,
        "a recycled pid must not block startup as 'already running'",
      );
      assert.equal(fs.existsSync(pidFile), false);
    });
  });
});
