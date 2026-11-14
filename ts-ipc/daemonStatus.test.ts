import * as assert from "node:assert/strict";
import { describe, test } from "node:test";
import { daemonSocketStatus, type DaemonSocketLevel } from "./daemonStatus.js";

const LEVELS: DaemonSocketLevel[] = ["active", "degraded", "idle"];

describe("daemonStatus: doctor Daemon Socket verdict (#320)", () => {
  test("live daemons → active with the honest count", () => {
    const one = daemonSocketStatus(false, 1);
    assert.equal(one.level, "active");
    assert.equal(one.mark, "✓");
    assert.equal(one.text, "Active (found 1 running daemon(s))");

    const many = daemonSocketStatus(true, 3);
    assert.equal(many.level, "active");
    assert.equal(many.text, "Active (found 3 running daemon(s))");
  });

  test("stale socket file with no live daemon → degraded, not active", () => {
    const status = daemonSocketStatus(true, 0);
    assert.equal(status.level, "degraded");
    assert.equal(status.mark, "⚠");
    assert.equal(
      status.text,
      "Degraded — stale socket, no live daemon (auto-starts on next use)",
    );
    assert.doesNotMatch(status.text, /Active/);
    assert.doesNotMatch(status.text, /0 running daemon/);
  });

  test("neither socket nor daemons → idle", () => {
    const status = daemonSocketStatus(false, 0);
    assert.equal(status.level, "idle");
    assert.equal(status.mark, "○");
    assert.equal(status.text, "Idle (will auto-start when needed)");
  });

  test("regression pin: 0 live daemons never renders as active", () => {
    for (const socketFilePresent of [true, false]) {
      const status = daemonSocketStatus(socketFilePresent, 0);
      assert.notEqual(
        status.level,
        "active",
        `socket present=${socketFilePresent} must not be Active with 0 daemons`,
      );
      assert.doesNotMatch(status.text, /Active/);
      assert.doesNotMatch(status.text, /0 running daemon/);
      assert.ok(
        LEVELS.includes(status.level),
        "level must stay in the declared union",
      );
    }
  });

  test("regression pin: active always carries a non-zero count", () => {
    for (const live of [1, 2, 7]) {
      for (const socketFilePresent of [true, false]) {
        const status = daemonSocketStatus(socketFilePresent, live);
        assert.equal(status.level, "active");
        assert.match(status.text, new RegExp(`found ${live} running daemon`));
        assert.doesNotMatch(status.text, /found 0 /);
      }
    }
  });

  test("nonsense counts degrade safely instead of faking a live daemon", () => {
    for (const bogus of [-3, Number.NaN, Number.POSITIVE_INFINITY]) {
      const status = daemonSocketStatus(true, bogus);
      assert.notEqual(status.level, "active", `count ${bogus} is not liveness`);
    }
    assert.equal(daemonSocketStatus(false, -1).level, "idle");
  });
});
