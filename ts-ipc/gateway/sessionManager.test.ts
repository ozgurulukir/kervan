import { describe, it } from "node:test";
import * as assert from "node:assert/strict";
import {
  retryDelayMs,
  RETRY_BASE_DELAY_MS,
  RETRY_MAX_DELAY_MS,
} from "./sessionManager.js";

describe("Gateway SessionManager retryDelayMs", () => {
  it("exports default retry delay constants", () => {
    assert.equal(RETRY_BASE_DELAY_MS, 3_000);
    assert.equal(RETRY_MAX_DELAY_MS, 30_000);
  });

  it("calculates exponential backoff with default parameters", () => {
    assert.equal(retryDelayMs(1), 3_000);
    assert.equal(retryDelayMs(2), 6_000);
    assert.equal(retryDelayMs(3), 12_000);
    assert.equal(retryDelayMs(4), 24_000);
  });

  it("caps delay at RETRY_MAX_DELAY_MS", () => {
    assert.equal(retryDelayMs(5), 30_000);
    assert.equal(retryDelayMs(10), 30_000);
  });

  it("handles retry count <= 1 by returning baseMs", () => {
    assert.equal(retryDelayMs(0), 3_000);
    assert.equal(retryDelayMs(-1), 3_000);
    assert.equal(retryDelayMs(-10), 3_000);
  });

  it("supports custom baseMs and maxMs parameters", () => {
    const base = 100;
    const max = 500;

    assert.equal(retryDelayMs(1, base, max), 100);
    assert.equal(retryDelayMs(2, base, max), 200);
    assert.equal(retryDelayMs(3, base, max), 400);
    assert.equal(retryDelayMs(4, base, max), 500);
    assert.equal(retryDelayMs(5, base, max), 500);
  });
});
