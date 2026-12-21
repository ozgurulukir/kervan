import { describe, expect, it } from "vitest";
import {
  formatToolOutputText,
  formatToolSummary,
  psSummary,
  safeHref,
  toolImagePrompt,
  toolLabel,
  toolOutputImages,
  toolOutputText,
  webSearchResults,
} from "./toolCards";

describe("toolCards helpers", () => {
  it("formats summaries by tool name", () => {
    expect(formatToolSummary("Shell", { command: "ls" })).toBe("$ ls");
    expect(formatToolSummary("Read", { file_path: "/a" })).toContain("/a");
    expect(formatToolSummary("GrepTool", { pattern: "x" })).toContain("/x/");
    expect(formatToolSummary("WebSearchTool", { query: "q" })).toContain('"q"');
    expect(formatToolSummary("Other", {})).toBe("Other");
    expect(toolLabel({ name: "Shell", detail: "ls" })).toBe("Shell");
    expect(toolLabel("Bash")).toBe("Bash");
    expect(
      psSummary({
        a: 1,
        b: "12345678901234567890123456789012345678901234567890",
      }),
    ).toContain("a=1");
  });

  it("restricts search result hrefs to http(s)", () => {
    expect(safeHref("https://example.test/doc")).toBe(
      "https://example.test/doc",
    );
    expect(safeHref("HTTPS://EXAMPLE.COM/x")).toBe("HTTPS://EXAMPLE.COM/x");
    for (const evil of [
      "javascript:alert(1)",
      "JaVaScRiPt:alert(1)",
      "\tjavascript:alert(1)",
      "//example.test/path",
      "data:text/html,hi",
    ])
      expect(safeHref(evil)).toBe("#");
    expect(webSearchResults({ results: [] })).toEqual([]);
    expect(
      webSearchResults({
        results: [{ url: "javascript:1", title: "evil", snippet: "s" }],
      })[0]?.url,
    ).toBe("#");
  });

  it("extracts shell diff text and formats results", () => {
    const diff = "diff --git a/x b/x\n--- a/x\n+++ b/x\n@@ -1 +1 @@\n-a\n+b";
    const output = { stdout: diff + "\n", output: diff + "\n", exit_code: 0 };
    expect(toolOutputText("Shell", output)).toBe(diff + "\n");
    expect(formatToolOutputText("Shell", output)).toBe(diff + "\n");
    expect(
      formatToolOutputText("Read", { lines_read: 3, file_path: "/a" }),
    ).toBe("3 lines from /a");
    expect(
      formatToolOutputText("Write", { file_path: "/a", bytes_written: 5 }),
    ).toBe("/a (5 bytes)");
    expect(formatToolOutputText("GrepTool", { matches: [1, 2] })).toBe(
      "2 matches",
    );
    expect(formatToolOutputText("GlobTool", { files: ["a"] })).toBe("1 files");
    expect(formatToolOutputText("AgentTool", { result: "ok" })).toBe("ok");
    expect(toolOutputText("Read", { content: 42 })).toBe("");
  });

  it("extracts image data urls and prompts", () => {
    expect(
      toolOutputImages({
        type: "image",
        source: { media_type: "image/jpeg", data: "abc" },
        prompt: "look",
      }),
    ).toEqual(["data:image/jpeg;base64,abc"]);
    expect(toolImagePrompt({ prompt: "look" })).toBe("look");
    expect(
      toolOutputImages({
        content: [{ type: "image", mimeType: "image/png", data: "x" }],
      }),
    ).toEqual(["data:image/png;base64,x"]);
    expect(
      toolOutputImages({ content: [{ type: "text", text: "x" }] }),
    ).toEqual([]);
    expect(toolOutputImages(null)).toEqual([]);
  });
});
