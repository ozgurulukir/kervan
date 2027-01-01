import { describe, it, afterEach, beforeEach } from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { extractAndSaveImages } from "./imageExtract.js";
import { imageDir } from "../images.js";

describe("imageExtract.ts - multiple images in one tool result (#1513)", () => {
  let sandbox: string | undefined;
  let prevEnv: string | undefined;
  let prevLog: typeof console.log;
  let printed: string[];

  beforeEach(() => {
    prevEnv = process.env.KERVAN_IMAGE_DIR;
    // Hermetic: every write lands in a per-test sandbox under the OS
    // temp root, never the real image directory.
    // Space in the prefix pins the savedPaths() parser against tmpdirs
    // whose paths contain spaces (e.g. Windows profiles).
    sandbox = fs.mkdtempSync(path.join(os.tmpdir(), "kervan images test-"));
    process.env.KERVAN_IMAGE_DIR = path.join(sandbox, "kervan-images");
    printed = [];
    prevLog = console.log;
    console.log = (...args: unknown[]) => {
      printed.push(args.map(String).join(" "));
    };
  });

  afterEach(() => {
    console.log = prevLog;
    if (prevEnv === undefined) delete process.env.KERVAN_IMAGE_DIR;
    else process.env.KERVAN_IMAGE_DIR = prevEnv;
    if (sandbox) {
      try {
        fs.rmSync(sandbox, { recursive: true, force: true });
      } catch {}
    }
    sandbox = undefined;
  });

  function savedPaths(): string[] {
    return (
      printed
        .map((line) => line.replace(/\x1b\[[0-9;]*m/g, ""))
        // Space-tolerant: the path (which may contain spaces) runs to its
        // extension, followed by whitespace (optional prompt) or end of line.
        .map(
          (line) => line.match(/Image saved: (.+?\.[A-Za-z0-9]+)(?:\s|$)/)?.[1],
        )
        .filter((p): p is string => typeof p === "string" && p.length > 0)
    );
  }

  it("saves two distinct base64 images in one content array to distinct files without overwriting", () => {
    const imageA = Buffer.from("IMAGE_A").toString("base64");
    const imageB = Buffer.from("IMAGE_B").toString("base64");
    const output = {
      content: [
        {
          type: "image",
          source: { type: "base64", media_type: "image/png", data: imageA },
        },
        {
          type: "image",
          source: { type: "base64", media_type: "image/png", data: imageB },
        },
      ],
    };

    const count = extractAndSaveImages(output);

    assert.equal(count, 2);
    const paths = savedPaths();
    assert.equal(paths.length, 2, `printed lines: ${printed.join("\n")}`);
    assert.notEqual(paths[0], paths[1]);
    assert.equal(fs.readFileSync(paths[0], "utf-8"), "IMAGE_A");
    assert.equal(fs.readFileSync(paths[1], "utf-8"), "IMAGE_B");
    // Both files co-exist in the (unique) image directory.
    assert.deepEqual(
      new Set(fs.readdirSync(imageDir())),
      new Set(paths.map((p) => path.basename(p))),
    );
  });

  it("saves consecutive tool results within the same second to distinct files", () => {
    const first = {
      content: [
        {
          type: "image",
          source: {
            type: "base64",
            media_type: "image/png",
            data: Buffer.from("FIRST").toString("base64"),
          },
        },
      ],
    };
    const second = {
      content: [
        {
          type: "image",
          source: {
            type: "base64",
            media_type: "image/png",
            data: Buffer.from("SECOND").toString("base64"),
          },
        },
      ],
    };

    assert.equal(extractAndSaveImages(first), 1);
    assert.equal(extractAndSaveImages(second), 1);

    const paths = savedPaths();
    assert.equal(paths.length, 2);
    assert.notEqual(paths[0], paths[1]);
    assert.equal(fs.readFileSync(paths[0], "utf-8"), "FIRST");
    assert.equal(fs.readFileSync(paths[1], "utf-8"), "SECOND");
  });

  it("handles top-level and MCP image shapes without colliding across calls", () => {
    // Top-level and MCP shapes require >100 base64 chars, so pad payloads.
    const topPayload = "TOP-" + "x".repeat(100);
    const mcpTopPayload = "MCPTOP-" + "z".repeat(100);
    const mcpPayload = "MCP-" + "y".repeat(100);
    const topLevel = {
      type: "image",
      source: {
        type: "base64",
        media_type: "image/png",
        data: Buffer.from(topPayload).toString("base64"),
      },
    };
    // Case 2: top-level MCP image { type: "image", data, mimeType }.
    const mcpTopLevel = {
      type: "image",
      mimeType: "image/png",
      data: Buffer.from(mcpTopPayload).toString("base64"),
    };
    const mcp = {
      content: [
        {
          type: "image",
          mimeType: "image/png",
          data: Buffer.from(mcpPayload).toString("base64"),
        },
      ],
    };

    assert.equal(extractAndSaveImages(topLevel), 1);
    assert.equal(extractAndSaveImages(mcpTopLevel), 1);
    assert.equal(extractAndSaveImages(mcp), 1);

    const paths = savedPaths();
    assert.equal(paths.length, 3);
    assert.equal(new Set(paths).size, 3);
    assert.equal(fs.readFileSync(paths[0], "utf-8"), topPayload);
    assert.equal(fs.readFileSync(paths[1], "utf-8"), mcpTopPayload);
    assert.equal(fs.readFileSync(paths[2], "utf-8"), mcpPayload);
  });
});
