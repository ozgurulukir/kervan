import { describe, expect, it } from "vitest";
import { exportFilename, exportFormats } from "./exportGate";

describe("exportFormats opt-in gate (#316)", () => {
  it('renders no affordance without "export": true', () => {
    expect(exportFormats({})).toEqual([]);
    expect(exportFormats({ export: false })).toEqual([]);
    expect(exportFormats(null)).toEqual([]);
    expect(exportFormats("x")).toEqual([]);
  });

  it("offers every format by default when opted in", () => {
    expect(exportFormats({ export: true })).toEqual(["csv", "md"]);
  });

  it("narrows to the asked formats (array or bare string, case-insensitive)", () => {
    expect(exportFormats({ export: true, exportFormats: ["csv"] })).toEqual([
      "csv",
    ]);
    expect(exportFormats({ export: true, exportFormats: "md" })).toEqual([
      "md",
    ]);
    expect(exportFormats({ export: true, exportFormats: ["MD"] })).toEqual([
      "md",
    ]);
  });

  it("drops unknown names and falls back to all formats when unusable", () => {
    expect(exportFormats({ export: true, exportFormats: ["bogus"] })).toEqual([
      "csv",
      "md",
    ]);
    expect(
      exportFormats({ export: true, exportFormats: ["bogus", "csv"] }),
    ).toEqual(["csv"]);
  });
});

describe("exportFilename", () => {
  it("builds kervan-<panel>-<YYYY-MM-DD>.<ext>", () => {
    const d = new Date(2026, 0, 5);
    expect(exportFilename("table", "csv", d)).toBe(
      "kervan-table-2026-01-05.csv",
    );
    expect(exportFilename("", "md", d)).toBe("kervan-panel-2026-01-05.md");
  });
});
