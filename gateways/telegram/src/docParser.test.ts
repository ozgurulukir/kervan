import { test, describe } from "node:test";
import assert from "node:assert/strict";
import { createRequire } from "node:module";
import {
  parseDocument,
  buildDocumentBlock,
  buildImageBlock,
} from "./docParser.js";

describe("docParser", () => {
  describe("parseDocument", () => {
    test("rejects legacy .doc format", async () => {
      const res = await parseDocument(
        Buffer.from("dummy"),
        "application/msword",
        "test.doc",
      );
      assert.equal(res.text, "");
      assert.equal(
        res.error,
        "Legacy .doc format is not supported. Please convert it to .docx and try again.",
      );
    });

    test("rejects unsupported file mime/types", async () => {
      const res = await parseDocument(
        Buffer.from("dummy"),
        "application/zip",
        "archive.zip",
      );
      assert.equal(res.text, "");
      assert.match(
        res.error || "",
        /Unsupported file type: application\/zip \(zip\)/,
      );
    });

    test("handles pdf error gracefully with invalid pdf buffer", async () => {
      const res = await parseDocument(
        Buffer.from("not a pdf"),
        "application/pdf",
        "sample.pdf",
      );
      assert.equal(res.text, "");
      assert.match(res.error || "", /PDF parse failed/);
    });

    test("handles docx error gracefully with invalid docx buffer", async () => {
      const res = await parseDocument(
        Buffer.from("not a docx"),
        "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        "sample.docx",
      );
      assert.equal(res.text, "");
      assert.match(res.error || "", /DOCX parse failed/);
    });

    test("dotless filenames are not mistaken for extensions (#1291)", async () => {
      for (const name of ["pdf", "docx", "doc"]) {
        const res = await parseDocument(
          Buffer.from("dummy"),
          "application/octet-stream",
          name,
        );
        assert.equal(res.text, "");
        assert.match(
          res.error || "",
          /Unsupported file type: application\/octet-stream \(\)/,
        );
      }
    });
  });

  test("parsePdf and parseDocx stringify non-Error rejections (#1291)", async () => {
    const req = createRequire(import.meta.url);
    const pdfPath = req.resolve("pdf-parse");
    const mammothPath = req.resolve("mammoth");
    const savedPdf = req.cache[pdfPath];
    const savedMammoth = req.cache[mammothPath];
    req.cache[pdfPath] = {
      id: pdfPath,
      filename: pdfPath,
      loaded: true,
      exports: () => Promise.reject("pdf boom"),
    } as unknown as NodeModule;
    req.cache[mammothPath] = {
      id: mammothPath,
      filename: mammothPath,
      loaded: true,
      exports: { extractRawText: () => Promise.reject(42) },
    } as unknown as NodeModule;
    try {
      const fresh = await import(`./docParser.js?nonerror=${Date.now()}`);
      assert.deepEqual(await fresh.parsePdf(Buffer.from("x")), {
        text: "",
        error: "PDF parse failed: pdf boom",
      });
      assert.deepEqual(await fresh.parseDocx(Buffer.from("x")), {
        text: "",
        error: "DOCX parse failed: 42",
      });
    } finally {
      if (savedPdf) req.cache[pdfPath] = savedPdf;
      else delete req.cache[pdfPath];
      if (savedMammoth) req.cache[mammothPath] = savedMammoth;
      else delete req.cache[mammothPath];
    }
  });

  describe("buildDocumentBlock", () => {
    test("returns document block for PDF", () => {
      const buf = Buffer.from("pdf data");
      const block = buildDocumentBlock(buf, "application/pdf");
      assert.deepEqual(block, {
        type: "document",
        source: {
          type: "base64",
          media_type: "application/pdf",
          data: buf.toString("base64"),
        },
      });
    });

    test("returns null for non-PDF mime types", () => {
      const buf = Buffer.from("docx data");
      const block = buildDocumentBlock(
        buf,
        "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
      );
      assert.equal(block, null);
    });
  });

  describe("buildImageBlock", () => {
    test("returns image block with correct media type and base64 data", () => {
      const buf = Buffer.from("image data");
      const block = buildImageBlock(buf, "image/jpeg");
      assert.deepEqual(block, {
        type: "image",
        source: {
          type: "base64",
          media_type: "image/jpeg",
          data: buf.toString("base64"),
        },
      });
    });
  });
});
