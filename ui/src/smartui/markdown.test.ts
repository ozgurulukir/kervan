import { describe, expect, it } from "vitest";
import { mdCell, toMarkdown } from "./markdown";

describe("toMarkdown", () => {
  it("renders a GFM table with separator row", () => {
    expect(
      toMarkdown(
        [{ label: "A" }, { label: "B" }],
        [
          ["1", "2"],
          ["3", "4"],
        ],
      ),
    ).toBe("| A | B |\n| --- | --- |\n| 1 | 2 |\n| 3 | 4 |");
  });

  it("pads short rows to the column count", () => {
    expect(toMarkdown([{ label: "A" }, { label: "B" }], [["1"]])).toBe(
      "| A | B |\n| --- | --- |\n| 1 |  |",
    );
  });

  it("returns empty text with no columns", () => {
    expect(toMarkdown([], [["x"]])).toBe("");
    expect(toMarkdown(null, null)).toBe("");
  });

  it("flattens tone cells and tolerates string columns", () => {
    expect(toMarkdown(["A"], [[{ text: "ok", tone: "ok" }]])).toBe(
      "| A |\n| --- |\n| ok |",
    );
  });
});

describe("mdCell", () => {
  it("escapes pipes so a cell cannot break the table", () => {
    expect(mdCell("a|b")).toBe("a\\|b");
  });

  it("escapes backslashes before pipes", () => {
    expect(mdCell("a\\b")).toBe("a\\\\b");
    expect(mdCell("\\|")).toBe("\\\\\\|");
  });

  it("folds newlines to spaces", () => {
    expect(mdCell("a\nb")).toBe("a b");
    expect(mdCell("a\r\nb")).toBe("a b");
  });

  it("handles nullish input", () => {
    expect(mdCell(null)).toBe("");
    expect(mdCell(undefined)).toBe("");
  });
});
