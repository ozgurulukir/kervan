import { describe, expect, it } from "vitest";
import {
  diffFileSections,
  diffOpenIndex,
  diffSectionMeta,
  diffSummary,
  looksLikeDiff,
} from "./diff";

const TWO_FILES = [
  "diff --git a/src/a.ts b/src/a.ts",
  "index 111..222 100644",
  "--- a/src/a.ts",
  "+++ b/src/a.ts",
  "@@ -1,3 +1,4 @@",
  " context",
  "-old line",
  "+new line",
  "+++ not a marker inside a hunk",
  " tail",
  "diff --git a/src/b.ts b/src/b.ts",
  "--- a/src/b.ts",
  "+++ b/src/b.ts",
  "@@ -5,2 +5,2 @@",
  "-gone",
  "+here",
  " stay",
].join("\n");

describe("diffFileSections", () => {
  it("splits per file and counts only inside hunks", () => {
    const secs = diffFileSections(TWO_FILES);
    expect(secs).toHaveLength(2);
    expect(secs[0]).toMatchObject({
      path: "src/a.ts",
      add: 2,
      del: 1,
      hunks: 1,
      isFile: true,
    });
    expect(secs[1]).toMatchObject({ path: "src/b.ts", add: 1, del: 1 });
  });

  it("keeps a ---/+++ pair inside an active hunk as content", () => {
    const text = [
      "diff --git a/x b/x",
      "@@ -1,2 +1,2 @@",
      "--- deleted content",
      "+++ added content",
    ].join("\n");
    const secs = diffFileSections(text);
    expect(secs).toHaveLength(1);
    expect(secs[0]).toMatchObject({ add: 1, del: 1 });
  });

  it("forms a headerless preamble section before the first file", () => {
    const text = "commit abc123\nAuthor: someone\n\n" + TWO_FILES;
    const secs = diffFileSections(text);
    expect(secs[0]?.isFile).toBe(false);
    expect(secs[0]?.header).toBe("");
    expect(secs).toHaveLength(3);
  });

  it("splits headerless diff -u output on ---/+++ boundaries", () => {
    const text = [
      "--- a/one.txt",
      "+++ b/one.txt",
      "@@ -1,1 +1,1 @@",
      "-a",
      "+b",
      "--- a/two.txt",
      "+++ b/two.txt",
      "@@ -1,1 +1,1 @@",
      "-c",
      "+d",
    ].join("\n");
    const secs = diffFileSections(text);
    expect(secs.map((s) => s.path)).toEqual(["one.txt", "two.txt"]);
  });

  it("tolerates CRLF line endings", () => {
    const secs = diffFileSections(TWO_FILES.replaceAll("\n", "\r\n"));
    expect(secs[0]).toMatchObject({ path: "src/a.ts", add: 2, del: 1 });
    expect(secs[0]?.lines.some((l) => l.endsWith("\r"))).toBe(false);
  });

  it("names paths with spaces via the +++ slice", () => {
    const text =
      "--- a/my file.txt\n+++ b/my file.txt\n@@ -1,1 +1,1 @@\n-x\n+y";
    expect(diffFileSections(text)[0]?.path).toBe("my file.txt");
  });
});

describe("looksLikeDiff", () => {
  it("accepts line-start markers and rejects mid-line prose", () => {
    expect(looksLikeDiff(TWO_FILES)).toBe(true);
    expect(looksLikeDiff("see @@ deploy @@ done")).toBe(false);
    expect(looksLikeDiff("a doc quoting --- a/ mid-line")).toBe(false);
    expect(looksLikeDiff("@@ -1,2 +3,4 @@")).toBe(true);
    expect(looksLikeDiff("plain output")).toBe(false);
    expect(looksLikeDiff(42)).toBe(false);
    expect(looksLikeDiff(null)).toBe(false);
  });
});

describe("diffSummary and meta", () => {
  it("aggregates counts with singular and plural labels", () => {
    expect(diffSummary(TWO_FILES)).toMatchObject({
      add: 3,
      del: 2,
      files: 2,
      hunks: 2,
    });
    expect(diffSummary(TWO_FILES).label).toBe(
      "+3 \u22122 \u00B7 2 files \u00B7 2 hunks",
    );
    const one = diffSummary("diff --git a/x b/x\n@@ -1,1 +1,1 @@\n-a\n+b");
    expect(one.label).toBe("+1 \u22121 \u00B7 1 file \u00B7 1 hunk");
  });

  it("renders section meta with and without hunks", () => {
    const secs = diffFileSections(TWO_FILES);
    expect(secs[0] && diffSectionMeta(secs[0])).toBe(
      "+2 \u22121 \u00B7 1 hunk",
    );
    expect(
      diffSectionMeta({
        header: "",
        path: "x",
        lines: [],
        kinds: [],
        add: 0,
        del: 0,
        hunks: 0,
        isFile: false,
      }),
    ).toBe("+0 \u22120");
  });

  it("opens the first section with a file header", () => {
    const secs = diffFileSections("preamble\n" + TWO_FILES);
    expect(diffOpenIndex(secs)).toBe(1);
    expect(diffOpenIndex(diffFileSections("no headers"))).toBe(0);
  });
});
