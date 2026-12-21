import { describe, expect, it } from "vitest";
import { chartBarHeight } from "./chart";
import { clampProgress, progressPercent } from "./progress";

describe("clampProgress / progressPercent", () => {
  it("clamps into [0, max] with a 100 default max", () => {
    expect(clampProgress(150, 100)).toEqual({ value: 100, max: 100 });
    expect(clampProgress(-5, 100)).toEqual({ value: 0, max: 100 });
    expect(clampProgress(50, undefined)).toEqual({ value: 50, max: 100 });
    expect(clampProgress("junk", 40)).toEqual({ value: 0, max: 40 });
  });

  it("computes fill percentages", () => {
    expect(progressPercent(25, 100)).toBe(25);
    expect(progressPercent(1, 4)).toBe(25);
    expect(progressPercent(0, 100)).toBe(0);
  });
});

describe("chartBarHeight", () => {
  it("scales to the view max with a 3% floor", () => {
    expect(chartBarHeight(0, 100)).toBe(3);
    expect(chartBarHeight(25, 100)).toBe(25);
    expect(chartBarHeight(100, 100)).toBe(100);
    expect(chartBarHeight(1, 1000)).toBe(3);
  });
});
