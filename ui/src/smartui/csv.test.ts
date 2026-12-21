import { describe, expect, it } from "vitest";
import { CSV_BOM, cellText, colLabel, csvField, csvText, toCsv } from "./csv";

describe("toCsv", () => {
  it("leads with the header row and joins rows with LF", () => {
    expect(
      toCsv(
        [{ label: "A" }, { label: "B" }],
        [
          [1, 2],
          [3, 4],
        ],
      ),
    ).toBe("A,B\n1,2\n3,4");
  });

  it("quotes fields carrying comma, quote or newline (quotes doubled)", () => {
    expect(toCsv([{ label: "A" }], [["a,b"]])).toBe('A\n"a,b"');
    expect(toCsv([{ label: "A" }], [['say "hi"']])).toBe('A\n"say ""hi"""');
    expect(toCsv([{ label: "A" }], [["a\nb"]])).toBe('A\n"a\nb"');
  });

  it("flattens tone cells to their text", () => {
    expect(toCsv([{ label: "A" }], [[{ text: "ok", tone: "ok" }]])).toBe(
      "A\nok",
    );
  });

  it("tolerates bare-string columns", () => {
    expect(toCsv(["A", "B"], [["x", "y"]])).toBe("A,B\nx,y");
    expect(colLabel("A")).toBe("A");
    expect(colLabel({ label: "L" })).toBe("L");
  });

  it("renders header only with no rows, body only with no columns", () => {
    expect(toCsv([{ label: "A" }, { label: "B" }], [])).toBe("A,B");
    expect(toCsv(null, [[1, 2]])).toBe("1,2");
    expect(toCsv([], [])).toBe("");
    expect(toCsv(undefined, undefined)).toBe("");
  });
});

describe("csvField formula-injection guard", () => {
  it("prefixes spreadsheet formula starters with an apostrophe", () => {
    expect(csvField("=1+1")).toBe("'=1+1");
    expect(csvField("+SUM(A1)")).toBe("'+SUM(A1)");
    expect(csvField("-2+3")).toBe("'-2+3");
    expect(csvField("@cmd")).toBe("'@cmd");
    expect(csvField("\tx")).toBe("'\tx");
  });

  it("quotes a CR-led field after guarding it", () => {
    expect(csvField("\rx")).toBe('"\'\rx"');
  });

  it("guards header labels too", () => {
    expect(toCsv([{ label: "=cmd" }], [["x"]])).toBe("'=cmd\nx");
  });

  it("leaves ordinary text untouched", () => {
    expect(csvField("hello")).toBe("hello");
    expect(csvField("a=b")).toBe("a=b");
    expect(csvField("")).toBe("");
    expect(csvField(null)).toBe("");
  });
});

describe("csvText BOM (#316)", () => {
  it("prepends the UTF-8 BOM; toCsv stays BOM-free", () => {
    const cols = [{ label: "Durum" }];
    const rows = [["Test altyapısı"]];
    expect(csvText(cols, rows)).toBe(CSV_BOM + toCsv(cols, rows));
    expect(csvText(cols, rows).startsWith("\uFEFF")).toBe(true);
    expect(toCsv(cols, rows).startsWith("\uFEFF")).toBe(false);
  });
});

describe("cellText", () => {
  it("flattens scalars, nullish and {text} cells", () => {
    expect(cellText("a")).toBe("a");
    expect(cellText(5)).toBe("5");
    expect(cellText(null)).toBe("");
    expect(cellText(undefined)).toBe("");
    expect(cellText({ text: "t", tone: "warn" })).toBe("t");
    expect(cellText({})).toBe("");
    expect(cellText({ text: null })).toBe("");
  });
});
