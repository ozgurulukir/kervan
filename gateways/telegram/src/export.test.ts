import { test, describe } from "node:test";
import assert from "node:assert/strict";
import {
  formatTranscriptToMarkdown,
  markdownToPdf,
  type TranscriptEntry,
} from "./export.js";

describe("export module", () => {
  test("formats transcript to markdown and converts to pdf", async () => {
    const entries: TranscriptEntry[] = [
      { role: "user", text: "ping", timestamp: "2026-01-01 10:00:00" },
    ];
    const markdown = formatTranscriptToMarkdown(entries, { sessionId: "s1" });
    assert.match(markdown, /## User \(2026-01-01 10:00:00\)/);
    assert.match(markdown, /\*\*Session\*\*: s1/);

    const pdfBuffer = await markdownToPdf(markdown);
    assert.ok(Buffer.isBuffer(pdfBuffer));
    assert.equal(pdfBuffer.subarray(0, 5).toString("ascii"), "%PDF-");
  });
});

describe("private export temp dir (#423)", () => {
  test("withPrivateExportDir writes 0600 files and removes the whole directory", async () => {
    const { withPrivateExportDir, defaultExportFilename } = await import(
      "./export.js"
    );
    const os = await import("os");
    const fs = await import("fs");
    const path = await import("path");

    let usedDir = "";
    const filepath = await withPrivateExportDir(async (dir) => {
      usedDir = dir;
      assert.ok(
        path.basename(dir).startsWith("kervan-export-"),
        "temp dir must use the kervan-export- prefix",
      );
      assert.ok(
        path.dirname(dir) === os.tmpdir(),
        "temp dir must live under os.tmpdir()",
      );
      const p = path.join(dir, defaultExportFilename("markdown"));
      fs.writeFileSync(p, "# transcript", { encoding: "utf-8", mode: 0o600 });
      // "During the upload": the file must be there while fn runs.
      assert.ok(fs.existsSync(p), "file must exist during the upload");
      if (process.platform !== "win32") {
        // Windows ignores POSIX mode bits; the check is meaningful on Linux.
        const mode = fs.statSync(p).mode & 0o777;
        assert.equal(mode, 0o600, "transcript must not be world-readable");
      }
      return p;
    });
    assert.ok(filepath.endsWith(".md"));
    assert.equal(
      fs.existsSync(usedDir),
      false,
      "the whole temp directory must be removed afterwards",
    );
  });

  test("withPrivateExportDir removes the directory even when the upload throws", async () => {
    const { withPrivateExportDir } = await import("./export.js");
    let usedDir = "";
    await assert.rejects(
      withPrivateExportDir(async (dir) => {
        usedDir = dir;
        throw new Error("upload failed");
      }),
      /upload failed/,
    );
    const fs = await import("fs");
    assert.equal(fs.existsSync(usedDir), false);
  });

  test("handlers.ts no longer writes the export into os.tmpdir() directly", async () => {
    const fs = await import("fs");
    const path = await import("path");
    const handlersPath = path.resolve("src/handlers.ts");
    const code = fs.readFileSync(handlersPath, "utf-8");
    // Regression guard for the predictable world-readable transcript path.
    assert.doesNotMatch(code, /path\.join\(os\.tmpdir\(\), filename\)/);
    assert.match(code, /withPrivateExportDir/);
    assert.match(code, /mode: 0o600/);
  });
});
