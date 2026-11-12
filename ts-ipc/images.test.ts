import { describe, it, beforeEach, afterEach } from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import {
  saveBase64Image,
  ensureImageDir,
  IMAGE_DIR,
  imageFileExt,
} from "./images.js";

describe("images.ts - image saving and directory management", () => {
  const testFilesToClean: string[] = [];

  afterEach(() => {
    for (const file of testFilesToClean) {
      if (fs.existsSync(file)) {
        try {
          fs.unlinkSync(file);
        } catch {}
      }
    }
    testFilesToClean.length = 0;
  });

  it("ensureImageDir creates the directory if it does not exist", () => {
    // If directory exists, we don't necessarily want to remove it if it contains other files,
    // but ensureImageDir should execute without error either way.
    ensureImageDir();
    assert.equal(fs.existsSync(IMAGE_DIR), true);
  });

  it("saveBase64Image decodes base64 string data and writes binary content to file", () => {
    const rawContent = "Hello, Kervan image test!";
    const base64Data = Buffer.from(rawContent, "utf-8").toString("base64");
    const mediaType = "image/png";

    const savedPath = saveBase64Image(base64Data, mediaType);
    testFilesToClean.push(savedPath);

    assert.equal(fs.existsSync(savedPath), true);
    // saveBase64Image resolves IMAGE_DIR, so compare against the resolved
    // form ("/tmp/..." is a cwd-drive-relative path on Windows).
    assert.ok(savedPath.startsWith(path.resolve(IMAGE_DIR)));
    assert.ok(savedPath.endsWith(".png"));

    const writtenBuffer = fs.readFileSync(savedPath);
    assert.equal(writtenBuffer.toString("utf-8"), rawContent);
  });

  it("saveBase64Image normalizes jpeg to jpg extension", () => {
    const base64Data = Buffer.from("fake jpeg payload").toString("base64");
    const savedPath = saveBase64Image(base64Data, "image/jpeg");
    testFilesToClean.push(savedPath);

    assert.ok(savedPath.endsWith(".jpg"));
  });

  it("saveBase64Image extracts custom extensions like webp and gif", () => {
    const base64Webp = saveBase64Image(
      Buffer.from("webp").toString("base64"),
      "image/webp",
    );
    testFilesToClean.push(base64Webp);
    assert.ok(base64Webp.endsWith(".webp"));

    const base64Gif = saveBase64Image(
      Buffer.from("gif").toString("base64"),
      "image/gif",
    );
    testFilesToClean.push(base64Gif);
    assert.ok(base64Gif.endsWith(".gif"));
  });

  it("saveBase64Image falls back to png when mediaType has no slash", () => {
    const savedPath = saveBase64Image(
      Buffer.from("fallback").toString("base64"),
      "invalidMediaType",
    );
    testFilesToClean.push(savedPath);

    assert.ok(savedPath.endsWith(".png"));
  });

  it("saveBase64Image never escapes IMAGE_DIR even with traversal-bearing mediaType", () => {
    // Regression: mediaType comes from model/API output; "../" segments used to
    // survive into the generated filename and escape the IMAGE_DIR join.
    const savedPath = saveBase64Image(
      Buffer.from("payload").toString("base64"),
      "image/../../kervan-evil",
    );
    testFilesToClean.push(savedPath);

    assert.ok(
      path.resolve(savedPath).startsWith(path.resolve(IMAGE_DIR) + path.sep),
    );
    assert.ok(savedPath.endsWith(".png"));
  });
});

describe("imageFileExt", () => {
  it("maps supported media types to their safe extensions", () => {
    assert.equal(imageFileExt("image/png"), "png");
    assert.equal(imageFileExt("image/jpeg"), "jpg");
    assert.equal(imageFileExt("image/gif"), "gif");
    assert.equal(imageFileExt("image/webp"), "webp");
  });

  it("normalizes case", () => {
    assert.equal(imageFileExt("image/PNG"), "png");
  });

  it("falls back to png for traversal-bearing or unknown media types", () => {
    assert.equal(imageFileExt("image/../../evil"), "png");
    assert.equal(imageFileExt("image/png/../../evil"), "png");
    assert.equal(imageFileExt("image/"), "png");
    assert.equal(imageFileExt("application/pdf"), "png");
    assert.equal(imageFileExt(""), "png");
  });
});
