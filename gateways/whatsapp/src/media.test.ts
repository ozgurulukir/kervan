import assert from "node:assert/strict";
import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import { describe, test } from "node:test";
import type { IpcClient } from "kervan-ipc";
import {
  MediaHandler,
  extractMediaFileLength,
  parseMediaFileLength,
  readStreamWithLimit,
} from "./media.js";

describe("parseMediaFileLength & extractMediaFileLength (#745)", () => {
  test("parses number, bigint, string, and protobuf Long-like shapes", () => {
    assert.equal(parseMediaFileLength(1024), 1024);
    assert.equal(parseMediaFileLength(2048n), 2048);
    assert.equal(parseMediaFileLength("4096"), 4096);
    assert.equal(parseMediaFileLength({ toNumber: () => 8192 }), 8192);
    assert.equal(
      parseMediaFileLength({ low: 100, high: 1, unsigned: true }),
      0x1_0000_0000 + 100,
    );
    assert.equal(parseMediaFileLength(-1), null);
    // Protobuf Long low word is signed: -1 with high 0 is 4GiB-1, not -1.
    assert.equal(parseMediaFileLength({ low: -1, high: 0 }), 4294967295);
    assert.equal(
      parseMediaFileLength({ low: -1073741824, high: 0 }),
      3221225472,
    );
    // Signed -1 is {low:-1, high:-1}; float components must not truncate.
    assert.equal(parseMediaFileLength({ low: -1, high: -1 }), null);
    assert.equal(parseMediaFileLength({ low: 1.5, high: 0 }), null);
    assert.equal(parseMediaFileLength({ low: 1, high: 0.5 }), null);
    assert.equal(
      parseMediaFileLength({
        toNumber: () => {
          throw new Error("boom");
        },
      }),
      null,
    );
    assert.equal(parseMediaFileLength(-1n), null);
    assert.equal(parseMediaFileLength(10n ** 400n), null);
    assert.equal(parseMediaFileLength(null), null);
    assert.equal(parseMediaFileLength("not-a-number"), null);
  });

  test("rejects non-decimal strings and unsafe integer precision (#1291)", () => {
    for (const raw of [
      "",
      "   ",
      "+42",
      "-42",
      "0x10",
      "1e5",
      "4.2",
      "9007199254740992",
      Number.MAX_SAFE_INTEGER + 1,
      BigInt(Number.MAX_SAFE_INTEGER) + 1n,
      { toNumber: () => 1.5 },
      { toNumber: () => Number.MAX_SAFE_INTEGER + 1 },
    ]) {
      assert.equal(
        parseMediaFileLength(raw),
        null,
        `expected null for ${String(raw)}`,
      );
    }
    assert.equal(parseMediaFileLength("0"), 0);
    assert.equal(parseMediaFileLength(" 42 "), 42);
    assert.equal(
      parseMediaFileLength(" 9007199254740991 "),
      Number.MAX_SAFE_INTEGER,
    );
    assert.equal(
      parseMediaFileLength(BigInt(Number.MAX_SAFE_INTEGER)),
      Number.MAX_SAFE_INTEGER,
    );
  });

  test("extracts fileLength from document and image messages", () => {
    assert.equal(
      extractMediaFileLength({
        message: { documentMessage: { fileLength: 12345 } },
      }),
      12345,
    );
    assert.equal(
      extractMediaFileLength({
        message: { imageMessage: { fileLength: { toNumber: () => 999 } } },
      }),
      999,
    );
    assert.equal(extractMediaFileLength({ message: {} }), null);
  });
});

describe("readStreamWithLimit (#745)", () => {
  test("concatenates chunks within the byte limit", async () => {
    async function* gen() {
      yield Buffer.from("hello ");
      yield Buffer.from("world");
    }
    const buf = await readStreamWithLimit(gen(), 11);
    assert.equal(buf.toString("utf8"), "hello world");
  });

  test("destroys the stream and rejects as soon as bytes exceed limit", async () => {
    let destroyed = false;
    let yieldedThird = false;
    const stream = {
      destroy() {
        destroyed = true;
      },
      async *[Symbol.asyncIterator]() {
        yield Buffer.alloc(6, 0x61);
        yield Buffer.alloc(6, 0x62);
        yieldedThird = true;
        yield Buffer.alloc(6, 0x63);
      },
    };
    await assert.rejects(() => readStreamWithLimit(stream, 10), /too large/i);
    assert.equal(destroyed, true);
    assert.equal(yieldedThird, false);
  });
});

describe("MediaHandler downloadMedia & sendFile (#745)", () => {
  test("downloadMedia pre-checks declared fileLength before invoking downloader", async () => {
    let called = false;
    const handler = new MediaHandler(1, {
      downloadStream: async () => {
        called = true;
        async function* empty() {}
        return empty();
      },
    });
    const res = await handler.downloadMedia(
      {},
      { message: { documentMessage: { fileLength: 2 * 1024 * 1024 } } },
    );
    assert.equal(res, null);
    assert.equal(called, false);
  });

  test("downloadMedia aborts streaming download when actual bytes exceed limit", async () => {
    let destroyed = false;
    const handler = new MediaHandler(0.001, {
      downloadStream: async () => ({
        destroy() {
          destroyed = true;
        },
        async *[Symbol.asyncIterator]() {
          yield Buffer.alloc(2048, 0x41);
        },
      }),
    });
    const res = await handler.downloadMedia(
      {},
      { message: { documentMessage: { fileName: "big.bin" } } },
    );
    assert.equal(res, null);
    assert.equal(destroyed, true);
    handler.cleanupAll();
  });

  test("sendFile rejects directories and oversized files, and sends regular files", async () => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "kervan-wa-send-"));
    const smallFile = path.join(dir, "ok.txt");
    const bigFile = path.join(dir, "big.txt");
    fs.writeFileSync(smallFile, "hello");
    fs.writeFileSync(bigFile, Buffer.alloc(2048, 0x78));

    const sent: any[] = [];
    const sock = {
      sendMessage: async (jid: string, payload: any) => {
        sent.push({ jid, payload });
      },
    };
    const handler = new MediaHandler(0.001); // ~1048 bytes
    try {
      await assert.rejects(
        () => handler.sendFile(sock, "123@s.whatsapp.net", dir),
        /not a regular file/i,
      );
      await assert.rejects(
        () => handler.sendFile(sock, "123@s.whatsapp.net", bigFile),
        /too large/i,
      );
      await handler.sendFile(sock, "123@s.whatsapp.net", smallFile, "cap");
      assert.equal(sent.length, 1);
      assert.equal(sent[0].payload.document.toString("utf8"), "hello");
    } finally {
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });
});

describe("MediaHandler handleDocument (#967)", () => {
  const DOC_MSG = {
    message: {
      documentMessage: {
        fileName: "report.pdf",
        mimetype: "application/pdf",
      },
    },
  };

  function makeHandler(): MediaHandler {
    return new MediaHandler(10, {
      downloadStream: async () => {
        async function* gen() {
          yield Buffer.from("%PDF-1.4 test");
        }
        return gen();
      },
    });
  }

  test("consumes the docUpload {attachment, file_path} response and returns the attachment block with the derived file name", async () => {
    const handler = makeHandler();
    const attachment = {
      type: "document",
      source: {
        type: "base64",
        media_type: "application/pdf",
        data: "JVBERi0xLjQ=",
      },
    };
    const requests: { method: string; params: any }[] = [];
    let uploadedPath = "";
    const ipcClient = {
      request: async (method: string, params: any) => {
        requests.push({ method, params });
        uploadedPath = params.file_path;
        // Wire shape produced by the daemon (scm_doc_upload): no doc id.
        return { attachment, file_path: params.file_path };
      },
    } as unknown as IpcClient;

    const res = await handler.handleDocument({}, DOC_MSG, ipcClient);

    assert.equal(requests.length, 1);
    assert.equal(requests[0].method, "docUpload");
    assert.match(requests[0].params.file_path, /\.pdf$/);
    assert.ok(res);
    assert.deepEqual(res.attachment, attachment);
    // The echoed file_path is the daemon-side temp path (a uuid basename),
    // so the real WhatsApp document name wins and the temp basename is only
    // a fallback (#967 review).
    assert.notEqual(res.fileName, path.basename(uploadedPath));
    assert.equal(res.fileName, "report.pdf");
    // The staged temp file is cleaned up once the RPC settles.
    assert.equal(fs.existsSync(uploadedPath), false);
    handler.cleanupAll();
  });

  test("returns null on a docUpload RPC error and still cleans up the temp file", async () => {
    const handler = makeHandler();
    let uploadedPath = "";
    const ipcClient = {
      request: async (_method: string, params: any) => {
        uploadedPath = params.file_path;
        throw new Error("Document upload failed: FileTooLarge");
      },
    } as unknown as IpcClient;

    const res = await handler.handleDocument({}, DOC_MSG, ipcClient);

    assert.equal(res, null);
    assert.match(uploadedPath, /\.pdf$/);
    assert.equal(fs.existsSync(uploadedPath), false);
    handler.cleanupAll();
  });
});
