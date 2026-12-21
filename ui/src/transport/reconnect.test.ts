import { describe, expect, it } from "vitest";
import { MAX_RECONNECT_ATTEMPTS, planReconnect } from "./reconnect";

describe("planReconnect", () => {
  it("grows the delay with attempts and applies ±20% jitter", () => {
    expect(planReconnect(0, () => 0.5)).toBeNull();
    expect(planReconnect(1, () => 0.5)).toEqual({
      attempts: 1,
      delayMs: 1500,
    });
    expect(planReconnect(1, () => 0)).toEqual({ attempts: 1, delayMs: 1200 });
    expect(planReconnect(1, () => 1)).toEqual({ attempts: 1, delayMs: 1800 });
    const second = planReconnect(2, () => 0.5);
    expect(second?.delayMs).toBe(2250);
  });

  it("caps the base delay and stops once the budget is spent", () => {
    expect(planReconnect(6, () => 0.5)?.delayMs).toBe(11391);
    expect(
      planReconnect(MAX_RECONNECT_ATTEMPTS, () => 0.5)?.delayMs,
    ).toBeLessThanOrEqual(15000);
    expect(planReconnect(MAX_RECONNECT_ATTEMPTS + 1, () => 0.5)).toBeNull();
  });
});
