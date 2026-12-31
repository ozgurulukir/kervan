import { describe, it } from "node:test";
import * as assert from "node:assert/strict";
import { formatToolResult } from "./toolResultFormatting.js";

function withColumns<T>(columns: number | undefined, run: () => T): T {
  const descriptor = Object.getOwnPropertyDescriptor(
    process.stdout,
    "columns",
  );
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

const EDIT = { file_path: "a", old_string: "x", new_string: "y" };

describe("formatToolResult FileEdit diff at narrow terminal widths (#1517)", () => {
  for (const columns of [0, 1, 2, 4, 5, -10]) {
    it(`does not throw RangeError when stdout.columns is ${columns}`, () => {
      const formatted = withColumns(columns, () =>
        formatToolResult(EDIT, false, "FileEdit"),
      );
      assert.equal(typeof formatted, "string");
      assert.ok(formatted.includes("a"), formatted);
    });
  }

  it("truncates long diff lines instead of throwing at minimal width", () => {
    const formatted = withColumns(1, () =>
      formatToolResult(
        { file_path: "f.ts", old_string: "abcdefghij", new_string: "xyz" },
        false,
        "FileEdit",
      ),
    );
    assert.ok(formatted.includes("f.ts"), formatted);
    // +/- counts still render even when each side has room for one cell.
    assert.match(formatted, /-1/);
    assert.match(formatted, /\+1/);
  });

  it("treats a NaN column count like the existing 120-column fallback", () => {
    const formatted = withColumns(Number.NaN, () =>
      formatToolResult(EDIT, false, "FileEdit"),
    );
    assert.ok(formatted.includes("a"), formatted);
  });

  it("renders the unchanged diff shape at a normal width", () => {
    const formatted = withColumns(120, () =>
      formatToolResult(EDIT, false, "FileEdit"),
    );
    assert.ok(formatted.includes("a"), formatted);
    assert.match(formatted, /-1/);
    assert.match(formatted, /\+1/);
  });
});
