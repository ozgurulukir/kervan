import { describe, test } from "node:test";
import assert from "node:assert/strict";
import { createAuthThrottle } from "./authThrottle.js";

describe("web gateway auth throttle (#1199)", () => {
  test("exponential backoff uses the injected clock, never a real timer", () => {
    let now = 1000;
    const throttle = createAuthThrottle({
      baseDelayMs: 100,
      maxDelayMs: 250,
      lockoutAfter: 3,
      lockoutMs: 1000,
      nowMs: () => now,
    });
    assert.deepEqual(throttle.admit("a"), { allowed: true, retryAfterMs: 0 });
    throttle.recordFailure("a", now);
    assert.deepEqual(throttle.admit("a", 1099), {
      allowed: false,
      retryAfterMs: 1,
    });
    assert.deepEqual(throttle.admit("a", 1100), {
      allowed: true,
      retryAfterMs: 0,
    });
    throttle.recordFailure("a", 1200);
    assert.deepEqual(throttle.admit("a", 1399), {
      allowed: false,
      retryAfterMs: 1,
    });
    assert.equal(throttle.admit("a", 1400).allowed, true);
    throttle.recordFailure("a", 1500);
    assert.deepEqual(throttle.admit("a", 1600), {
      allowed: false,
      retryAfterMs: 900,
    });
    assert.equal(throttle.admit("a", 2499).allowed, false);
    assert.equal(throttle.admit("a", 2500).allowed, true);
  });

  test("delay is capped and the lockout is longer than the backoff", () => {
    const throttle = createAuthThrottle({
      baseDelayMs: 250,
      maxDelayMs: 3000,
      lockoutAfter: 20,
      lockoutMs: 300_000,
      nowMs: () => 0,
    });
    for (let i = 0; i < 7; i += 1) throttle.recordFailure("a", 0);
    assert.deepEqual(throttle.admit("a", 0), {
      allowed: false,
      retryAfterMs: 3000,
    });
    // The default production schedule keeps the 250 ms base and 30 s cap.
    const defaults = createAuthThrottle({ nowMs: () => 0 });
    defaults.recordFailure("a", 0);
    assert.equal(defaults.admit("a", 0).retryAfterMs, 250);
    for (let i = 0; i < 7; i += 1) defaults.recordFailure("a", 0);
    assert.equal(defaults.admit("a", 0).retryAfterMs, 300_000);
  });

  test("success clears only that client's failure state", () => {
    const throttle = createAuthThrottle({
      baseDelayMs: 1000,
      nowMs: () => 0,
    });
    throttle.recordFailure("a", 0);
    throttle.recordFailure("b", 0);
    throttle.recordSuccess("a");
    assert.equal(throttle.admit("a", 0).allowed, true);
    assert.equal(throttle.admit("b", 0).allowed, false);
    throttle.recordSuccess("b");
    assert.equal(throttle.size, 0);
  });

  test("a missing client key uses one bounded 'unknown' record", () => {
    const throttle = createAuthThrottle({
      baseDelayMs: 1000,
      nowMs: () => 0,
    });
    throttle.recordFailure(undefined, 0);
    assert.equal(throttle.admit(undefined, 0).allowed, false);
    assert.equal(throttle.admit("other", 0).allowed, true);
    assert.equal(throttle.size, 1);
    throttle.recordSuccess(undefined);
    assert.equal(throttle.size, 0);
  });

  test("the map evicts the least recently seen client at capacity", () => {
    const throttle = createAuthThrottle({
      baseDelayMs: 1000,
      capacity: 3,
      nowMs: () => 0,
    });
    throttle.recordFailure("a", 10);
    throttle.recordFailure("b", 20);
    throttle.recordFailure("c", 30);
    throttle.recordFailure("a", 40);
    throttle.recordFailure("d", 50);
    assert.equal(throttle.size, 3);
    assert.equal(throttle.admit("b", 50).allowed, true, "b is now oldest");
    assert.equal(throttle.admit("a", 50).allowed, false);
    assert.equal(throttle.admit("c", 50).allowed, false);
    assert.equal(throttle.admit("d", 50).allowed, false);
  });
});
