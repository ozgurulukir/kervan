import { describe, it } from "node:test";
import assert from "node:assert/strict";
import {
  MAX_RECONNECT_ATTEMPTS,
  reconnectDelayMs,
  runReconnectLoop,
} from "./reconnect.js";

describe("whatsapp reconnect (#674)", () => {
  it("reconnectDelayMs applies equal jitter within [base/2, base]", () => {
    const min = reconnectDelayMs(1, {
      baseMs: 5000,
      maxMs: 300000,
      random: () => 0,
    });
    const max = reconnectDelayMs(1, {
      baseMs: 5000,
      maxMs: 300000,
      random: () => 0.9999,
    });
    assert.equal(min, 2500);
    assert.ok(max <= 5000 && max >= 4990);
  });

  it("runReconnectLoop stops and calls onExhausted after MAX_RECONNECT_ATTEMPTS", async () => {
    let attempts = 0;
    let exhausted = 0;
    const ok = await runReconnectLoop({
      log: { warn() {}, error() {}, info() {} },
      connect: async () => {
        attempts++;
        throw new Error("ECONNREFUSED");
      },
      sleep: async () => {},
      onExhausted: () => {
        exhausted++;
      },
      random: () => 0.5,
    });
    assert.equal(ok, false);
    assert.equal(attempts, MAX_RECONNECT_ATTEMPTS);
    assert.equal(exhausted, 1);
  });

  it("runReconnectLoop returns true on success without calling onExhausted", async () => {
    let attempts = 0;
    let exhausted = 0;
    const ok = await runReconnectLoop({
      log: { warn() {}, error() {}, info() {} },
      connect: async () => {
        attempts++;
        if (attempts < 3) throw new Error("not yet");
      },
      sleep: async () => {},
      onExhausted: () => {
        exhausted++;
      },
    });
    assert.equal(ok, true);
    assert.equal(attempts, 3);
    assert.equal(exhausted, 0);
  });
});

describe("MediaHandler.cleanup containment", () => {
  it("refuses to unlink files outside the handler's tmpDir", async () => {
    const fs = await import("node:fs");
    const os = await import("node:os");
    const path = await import("node:path");
    const { MediaHandler } = await import("./media.js");

    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "kervan-wa-test-"));
    const victim = path.join(dir, "victim.txt");
    fs.writeFileSync(victim, "keep me");
    try {
      const handler = new MediaHandler();
      // Even before tmpDir is initialized, cleanup must be a no-op
      handler.cleanup(victim);
      assert.equal(fs.existsSync(victim), true);

      // Even after tmpDir is initialized, paths outside tmpDir must not be unlinked
      (handler as unknown as { ensureTmpDir(): string }).ensureTmpDir();
      handler.cleanup(victim);
      assert.equal(fs.existsSync(victim), true);
      handler.cleanupAll();
    } finally {
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });
});
