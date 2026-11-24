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
