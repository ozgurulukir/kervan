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
import { spawn } from "node:child_process";
import { describe, it } from "node:test";
import { telegramCommands } from "./telegram.js";
import { telegramGatewayCmdlineVerified } from "./telegramStopTarget.js";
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
      // The unlink must be a fall-through into the spawn attempt, not a
      // silent return: an unlink-then-return regression would pass the
      // assertions above. The "Telegram gateway starting..." line is
      // printed only after spawn() is issued (telegram.ts spawn block),
      // so it proves execution reached past the stale-pid cleanup into
      // the spawn path. (Where no gateway script exists, the
      // verifyCoreBinary refusal is the equivalent fall-through evidence.)
      assert.match(
        run.output,
        /Telegram gateway starting|Refusing to start Telegram gateway/,
        "start must fall through past the stale-pid cleanup into the spawn attempt",
      );
      assert.match(run.output, /was not the Telegram gateway|recycled/);
    });
  });
});

describe("/telegram verified-alive identity path (#1523)", () => {
  // Spawn a real process whose argv is the exact gateway shape
  // (`node …/telegram/src/gateway.js`) so the positive verified path is
  // exercised at this layer, not only in the helper's own unit tests.
  async function withLiveGatewayPid(
    fn: (pid: number) => Promise<void>,
  ): Promise<void> {
    const dir = fs.mkdtempSync(
      path.join(os.tmpdir(), "kervan-tg-gateway-fixture-"),
    );
    const scriptDirDir = path.join(dir, "telegram", "src");
    fs.mkdirSync(scriptDirDir, { recursive: true });
    const script = path.join(scriptDirDir, "gateway.js");
    fs.writeFileSync(script, "setTimeout(() => {}, 30000);\n");
    const child = spawn(process.execPath, [script], { stdio: "ignore" });
    try {
      // Wait until /proc exposes the child's argv.
      const deadline = Date.now() + 5000;
      let ready = false;
      while (Date.now() < deadline) {
        try {
          const cmdline = fs.readFileSync(
            `/proc/${child.pid}/cmdline`,
            "utf-8",
          );
          if (cmdline.includes("gateway.js")) {
            ready = true;
            break;
          }
        } catch {}
        await new Promise((r) => setTimeout(r, 20));
      }
      assert.equal(ready, true, "fixture gateway argv never appeared");
      await fn(child.pid!);
    } finally {
      child.kill("SIGKILL");
      fs.rmSync(dir, { recursive: true, force: true });
    }
  }

  it("status reports a verified gateway pid as running and keeps the pid file", async (t) => {
    if (process.platform !== "linux") {
      t.skip("identity check reads /proc/<pid>/cmdline; no seam on this host");
      return;
    }
    await withLiveGatewayPid(async (pid) => {
      assert.equal(
        telegramGatewayCmdlineVerified(pid),
        true,
        "fixture child must verify as the gateway",
      );
      await withHome(async (homeDir, pidFile) => {
        plantPidFile(pidFile, pid);
        const run = await runTelegram("status", homeDir);
        assert.match(run.output, /Telegram gateway is running/);
        assert.equal(
          fs.existsSync(pidFile),
          true,
          "verified-alive pid file must not be removed",
        );
      });
    });
  });

  it("start refuses with 'already running' only for a verified gateway pid", async (t) => {
    if (process.platform !== "linux") {
      t.skip("identity check reads /proc/<pid>/cmdline; no seam on this host");
      return;
    }
    await withLiveGatewayPid(async (pid) => {
      await withHome(async (homeDir, pidFile) => {
        plantPidFile(pidFile, pid);
        const run = await runTelegram("start", homeDir);
        assert.match(run.output, /already running/);
        assert.equal(
          fs.existsSync(pidFile),
          true,
          "verified-alive pid file must not be removed by start",
        );
      });
    });
  });
});
