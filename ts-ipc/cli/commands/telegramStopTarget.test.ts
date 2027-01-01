/** Hermetic regression tests for the `/telegram stop` identity check (#1522). */
import * as assert from "node:assert/strict";
import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import { describe, it } from "node:test";
import { fileURLToPath } from "node:url";
import { telegramGatewayCmdlineVerified } from "./telegramStopTarget.js";

const FAKE_PID = 424242;

function plantedCmdline(dir: string, argv: string[]): string {
  const procDir = path.join(dir, "proc", String(FAKE_PID));
  fs.mkdirSync(procDir, { recursive: true });
  const cmdlinePath = path.join(procDir, "cmdline");
  fs.writeFileSync(cmdlinePath, argv.join("\0") + "\0");
  return cmdlinePath;
}

describe("telegram stop identity check (#1522)", () => {
  it("accepts the exact spawned argv: node <tsx> <telegram>/src/gateway.ts", () => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "kervan-tg-stop-"));
    try {
      const opts = {
        platform: "linux" as const,
        procRoot: path.join(dir, "proc"),
      };
      plantedCmdline(dir, [
        "/usr/bin/node",
        "/home/u/.kervan/node_modules/.bin/tsx",
        "/home/u/.kervan/gateways/telegram/src/gateway.ts",
      ]);
      assert.equal(telegramGatewayCmdlineVerified(FAKE_PID, opts), true);
      plantedCmdline(dir, [
        "node",
        "/opt/kervan/kervan-telegram/src/gateway.ts",
      ]);
      assert.equal(telegramGatewayCmdlineVerified(FAKE_PID, opts), true);
      plantedCmdline(dir, ["tsx", "/srv/gateways/telegram/src/gateway.js"]);
      assert.equal(telegramGatewayCmdlineVerified(FAKE_PID, opts), true);
    } finally {
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  it("refuses a recycled pid whose argv merely contains 'gateway' substrings", () => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "kervan-tg-stop-"));
    try {
      const opts = {
        platform: "linux" as const,
        procRoot: path.join(dir, "proc"),
      };
      // The issue repro: unrelated app with 'gateway' in its path.
      plantedCmdline(dir, ["node", "/srv/app/gateway.js"]);
      assert.equal(telegramGatewayCmdlineVerified(FAKE_PID, opts), false);
      // 'telegram' substring in an unrelated argument.
      plantedCmdline(dir, ["node", "/srv/app/main.js", "--telegram"]);
      assert.equal(telegramGatewayCmdlineVerified(FAKE_PID, opts), false);
      // gateway.ts not under a telegram segment (e.g. whatsapp gateway).
      plantedCmdline(dir, ["node", "/x/gateways/whatsapp/src/gateway.ts"]);
      assert.equal(telegramGatewayCmdlineVerified(FAKE_PID, opts), false);
      // Segment that merely contains 'telegram' as a substring.
      plantedCmdline(dir, ["node", "/x/my-telegram-app/src/gateway.ts"]);
      assert.equal(telegramGatewayCmdlineVerified(FAKE_PID, opts), false);
      // Right script, wrong executable.
      plantedCmdline(dir, [
        "cat",
        "/home/u/.kervan/gateways/telegram/src/gateway.ts",
      ]);
      assert.equal(telegramGatewayCmdlineVerified(FAKE_PID, opts), false);
      // Flag-form argument: the gateway path as a flag value, not a bare
      // positional script argument.
      plantedCmdline(dir, [
        "node",
        "/srv/app/main.js",
        "--script=/home/u/.kervan/gateways/telegram/src/gateway.ts",
      ]);
      assert.equal(telegramGatewayCmdlineVerified(FAKE_PID, opts), false);
    } finally {
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  it("fails closed on Linux for bad pid / unreadable cmdline; defers off Linux", () => {
    assert.equal(
      telegramGatewayCmdlineVerified(0, { platform: "linux" }),
      false,
    );
    assert.equal(
      telegramGatewayCmdlineVerified(FAKE_PID, {
        platform: "linux",
        readFile: () => {
          throw new Error("ENOENT");
        },
      }),
      false,
    );
    // Non-Linux: no /proc cmdline exists; caller keeps legacy behavior.
    assert.equal(
      telegramGatewayCmdlineVerified(FAKE_PID, { platform: "win32" }),
      true,
    );
    assert.equal(
      telegramGatewayCmdlineVerified(FAKE_PID, { platform: "darwin" }),
      true,
    );
  });

  it("is wired into /telegram stop instead of the substring check", () => {
    const source = fs.readFileSync(
      fileURLToPath(new URL("./telegram.ts", import.meta.url)),
      "utf8",
    );
    assert.match(source, /telegramGatewayCmdlineVerified\(pid\)/);
    assert.doesNotMatch(source, /cmdline\.includes\("telegram"\)/);
    assert.doesNotMatch(source, /cmdline\.includes\("gateway"\)/);
  });
});
