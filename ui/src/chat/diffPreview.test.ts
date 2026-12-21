import { describe, expect, it } from "vitest";
import { diffFileSections, diffSummary, looksLikeDiff } from "./diffPreview";

const DIFF = [
  "diff --git a/bun.lock b/bun.lock",
  "index 111..222 100644",
  "--- a/bun.lock",
  "+++ b/bun.lock",
  "@@ -1,3 +1,3 @@",
  '-{"lockfileVersion":0}',
  '+{"lockfileVersion":1}',
  "diff --git a/src/app.ts b/src/app.ts",
  "index 333..444 100644",
  "--- a/src/app.ts",
  "+++ b/src/app.ts",
  "@@ -10,2 +10,3 @@",
  " const x = 1;",
  "+const y = 2;",
].join("\n");

describe("diffPreview", () => {
  it("recognises unified diffs only at line starts", () => {
    expect(looksLikeDiff(DIFF)).toBe(true);
    expect(looksLikeDiff("@@ deploy @@ done\n")).toBe(false);
    expect(looksLikeDiff('src/x.ts:1: const s = "@@";\n')).toBe(false);
    expect(looksLikeDiff("see --- a/file and +++ b/file above\n")).toBe(false);
    expect(looksLikeDiff(42)).toBe(false);
    expect(looksLikeDiff("hello\n")).toBe(false);
  });

  it("summarises hunks and files from parsed sections", () => {
    const summary = diffSummary(DIFF);
    expect(summary.add).toBe(2);
    expect(summary.del).toBe(1);
    expect(summary.files).toBe(2);
    expect(summary.hunks).toBe(2);
    expect(summary.label).toBe("+2 \u22121 \u00B7 2 files \u00B7 2 hunks");
    expect(diffFileSections(DIFF)).toHaveLength(2);
    expect(diffFileSections(DIFF)[0]?.path).toBe("bun.lock");
  });

  it("counts added markers inside hunks as content, not files", () => {
    const tricky = [
      "diff --git a/x b/x",
      "--- a/x",
      "+++ b/x",
      "@@ -1,1 +1,2 @@",
      "--- old line",
      "+++ new line",
    ].join("\n");
    const summary = diffSummary(tricky);
    expect(summary.files).toBe(1);
    expect(summary.add).toBe(1);
    expect(summary.del).toBe(1);
  });
});
