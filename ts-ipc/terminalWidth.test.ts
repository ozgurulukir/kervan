import { describe, it } from "node:test";
import * as assert from "node:assert/strict";
import { terminalColumns } from "./terminalWidth.js";

function withColumns<T>(columns: number | undefined, run: () => T): T {
  const descriptor = Object.getOwnPropertyDescriptor(process.stdout, "columns");
  Object.defineProperty(process.stdout, "columns", {
    value: columns,
    configurable: true,
    writable: true,
  });
  try {
    return run();
  } finally {
    if (descriptor) {
      Object.defineProperty(process.stdout, "columns", descriptor);
    } else {
      delete (process.stdout as { columns?: number }).columns;
    }
  }
}

describe("terminalColumns (#1517)", () => {
  for (const columns of [
    undefined,
    0,
    -10,
    Number.NaN,
    Number.POSITIVE_INFINITY,
  ]) {
    it(`falls back when stdout.columns is ${String(columns)}`, () => {
      assert.equal(
        withColumns(columns, () => terminalColumns(80)),
        80,
      );
    });
  }

  it("passes a usable width through, floor-free", () => {
    assert.equal(
      withColumns(4, () => terminalColumns(80)),
      4,
    );
    assert.equal(
      withColumns(4.5, () => terminalColumns(80)),
      4.5,
    );
  });

  it("never feeds a negative count into String.repeat at call sites", () => {
    for (const columns of [0, 1, 2, 4, -10, Number.NaN]) {
      const cols = withColumns(columns, () => terminalColumns(80));
      assert.doesNotThrow(() =>
        "─".repeat(Math.max(0, Math.min(cols - 2, 70))),
      );
      assert.doesNotThrow(() =>
        "─".repeat(Math.max(0, Math.min(cols - 4, 100))),
      );
    }
  });
});
