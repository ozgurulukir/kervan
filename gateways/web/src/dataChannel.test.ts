import { test, describe } from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import {
  MAX_DATA_FILE_BYTES,
  closeDataWatchers,
  handleDataAction,
  parseDataFile,
  parseTail,
  safeDataPath,
  type DataSocket,
} from "./dataChannel.js";

class FakeSocket implements DataSocket {
  sent: string[] = [];
  send(data: string): void {
    this.sent.push(data);
  }
  replies(): Array<Record<string, unknown>> {
    return this.sent.map((m) => JSON.parse(m) as Record<string, unknown>);
  }
}

function makeRoot(): string {
  return fs.mkdtempSync(path.join(os.tmpdir(), "smartui-data-"));
}

const sleep = (ms: number) => new Promise((r) => setTimeout(r, ms));

async function until(fn: () => boolean, ms = 5000): Promise<void> {
  const start = Date.now();
  while (!fn()) {
    if (Date.now() - start > ms) throw new Error("condition not reached");
    await sleep(25);
  }
}

describe("safeDataPath", () => {
  test("accepts paths inside the root", () => {
    const root = makeRoot();
    assert.equal(
      safeDataPath(root, path.join(root, "memory.jsonl")),
      path.join(root, "memory.jsonl"),
    );
    assert.equal(
      safeDataPath(root, path.join(root, "sub", "x.json")),
      path.join(root, "sub", "x.json"),
    );
    assert.equal(
      safeDataPath(root, path.join(root, "missing.json")),
      path.join(root, "missing.json"),
    );
  });

  test("rejects traversal outside the root", () => {
    const root = makeRoot();
    assert.equal(safeDataPath(root, "/etc/passwd"), null);
    assert.equal(safeDataPath(root, "../etc/passwd"), null);
    assert.equal(
      safeDataPath(root, path.join(root, "..", "..", "etc", "passwd")),
      null,
    );
    assert.equal(safeDataPath(root, "config.json"), null);
    assert.equal(safeDataPath(root, "~"), null);
    assert.equal(safeDataPath(root, ""), null);
    assert.equal(safeDataPath(root, 42), null);
  });

  test("rejects a symlink escaping the root", () => {
    const root = makeRoot();
    const link = path.join(root, "escape");
    fs.symlinkSync("/etc/passwd", link);
    assert.equal(safeDataPath(root, link), null);
    fs.mkdirSync(path.join(root, "nested"));
    fs.symlinkSync("/etc/passwd", path.join(root, "nested", "escape"));
    assert.equal(safeDataPath(root, path.join(root, "nested", "escape")), null);
  });

  test("accepts a symlink staying inside the root", () => {
    const root = makeRoot();
    const target = path.join(root, "real.json");
    fs.writeFileSync(target, "{}");
    fs.symlinkSync(target, path.join(root, "alias.json"));
    assert.equal(
      safeDataPath(root, path.join(root, "alias.json")),
      path.join(root, "alias.json"),
    );
  });
});

describe("parseDataFile", () => {
  test("parses .json", async () => {
    const root = makeRoot();
    const p = path.join(root, "a.json");
    fs.writeFileSync(p, '{"v": 1}');
    assert.deepEqual(await parseDataFile(p), { v: 1 });
  });

  test("rejects malformed .json", async () => {
    const root = makeRoot();
    const p = path.join(root, "bad.json");
    fs.writeFileSync(p, "{nope");
    await assert.rejects(() => parseDataFile(p));
  });

  test("parses .jsonl, tolerating unparseable lines", async () => {
    const root = makeRoot();
    const p = path.join(root, "a.jsonl");
    fs.writeFileSync(p, '{"v": 1}\n\nnot json\n{"v": 2}\n');
    assert.deepEqual(await parseDataFile(p), [
      { v: 1 },
      { line: "not json" },
      { v: 2 },
    ]);
  });

  test("returns other extensions as raw text", async () => {
    const root = makeRoot();
    const txt = path.join(root, "a.txt");
    fs.writeFileSync(txt, "hello");
    assert.equal(await parseDataFile(txt), "hello");
    const noExt = path.join(root, "a");
    fs.writeFileSync(noExt, "raw");
    assert.equal(await parseDataFile(noExt), "raw");
  });

  test("enforces the size cap", async () => {
    const root = makeRoot();
    const p = path.join(root, "big.json");
    fs.writeFileSync(p, "x".repeat(MAX_DATA_FILE_BYTES + 1));
    await assert.rejects(() => parseDataFile(p), /byte cap/);
  });
});

describe("handleDataAction", () => {
  test("replies with an error outside the allowed root", async () => {
    const root = makeRoot();
    const ws = new FakeSocket();
    await handleDataAction(root, ws, {
      id: "t",
      op: "watch",
      path: "/etc/passwd",
    });
    const [reply] = ws.replies();
    assert.equal(reply.op, "error");
    assert.match(String(reply.message), /outside allowed root/);
  });

  test("snapshot + live update across an atomic rename", async () => {
    const root = makeRoot();
    const file = path.join(root, "memory.json");
    fs.writeFileSync(file, JSON.stringify({ v: 1 }));
    const ws = new FakeSocket();
    await handleDataAction(root, ws, { id: "t1", op: "watch", path: file });
    assert.deepEqual(ws.replies()[0], {
      type: "data",
      id: "t1",
      op: "snapshot",
      path: file,
      body: { v: 1 },
    });

    // The daemon persists state via write-temp + rename, which swaps the
    // inode — the update must still arrive.
    const tmp = file + ".tmp";
    fs.writeFileSync(tmp, JSON.stringify({ v: 2 }));
    fs.renameSync(tmp, file);

    await until(() => ws.replies().some((m) => m.op === "update"));
    const update = ws.replies().find((m) => m.op === "update");
    assert.equal(update?.id, "t1");
    assert.equal(update?.path, file);
    assert.deepEqual(update?.body, { v: 2 });
    closeDataWatchers(ws);
  });

  test("re-reads after an in-place append", async () => {
    const root = makeRoot();
    const file = path.join(root, "log.jsonl");
    fs.writeFileSync(file, '{"n": 1}\n');
    const ws = new FakeSocket();
    await handleDataAction(root, ws, { id: "t1", op: "watch", path: file });
    fs.appendFileSync(file, '{"n": 2}\n');
    await until(() => ws.replies().some((m) => m.op === "update"));
    assert.deepEqual(ws.replies().find((m) => m.op === "update")?.body, [
      { n: 1 },
      { n: 2 },
    ]);
    closeDataWatchers(ws);
  });

  test("unwatch stops update pushes", async () => {
    const root = makeRoot();
    const file = path.join(root, "w.json");
    fs.writeFileSync(file, '{"v": 1}');
    const ws = new FakeSocket();
    await handleDataAction(root, ws, { id: "a", op: "watch", path: file });
    await handleDataAction(root, ws, { id: "b", op: "unwatch", path: file });

    const tmp = file + ".tmp";
    fs.writeFileSync(tmp, '{"v": 2}');
    fs.renameSync(tmp, file);
    await sleep(700);
    assert.equal(
      ws.replies().some((m) => m.op === "update"),
      false,
    );
  });

  test("unwatch for an unknown path is a no-op", async () => {
    const root = makeRoot();
    const ws = new FakeSocket();
    await handleDataAction(root, ws, {
      id: "b",
      op: "unwatch",
      path: path.join(root, "none.json"),
    });
    assert.deepEqual(ws.replies(), []);
  });

  test("read errors are reported per request id", async () => {
    const root = makeRoot();
    const ws = new FakeSocket();
    await handleDataAction(root, ws, {
      id: "t9",
      op: "watch",
      path: path.join(root, "gone.json"),
    });
    const [reply] = ws.replies();
    assert.equal(reply.id, "t9");
    assert.equal(reply.op, "error");
  });

  test("messages without an id are ignored", async () => {
    const root = makeRoot();
    const ws = new FakeSocket();
    await handleDataAction(root, ws, {
      op: "watch",
      path: path.join(root, "a.json"),
    });
    assert.deepEqual(ws.replies(), []);
  });

  test("closeDataWatchers releases every socket watcher", async () => {
    const root = makeRoot();
    const file = path.join(root, "c.json");
    fs.writeFileSync(file, '{"v": 1}');
    const ws = new FakeSocket();
    await handleDataAction(root, ws, { id: "a", op: "watch", path: file });
    closeDataWatchers(ws);

    const tmp = file + ".tmp";
    fs.writeFileSync(tmp, '{"v": 2}');
    fs.renameSync(tmp, file);
    await sleep(700);
    assert.equal(
      ws.replies().some((m) => m.op === "update"),
      false,
    );
  });
});

describe("parseTail", () => {
  test("clamps to 1..1000 and ignores non-numbers", () => {
    assert.equal(parseTail(200), 200);
    assert.equal(parseTail(0), 1);
    assert.equal(parseTail(-5), 1);
    assert.equal(parseTail(99_999), 1000);
    assert.equal(parseTail(2.9), 2);
    assert.equal(parseTail("200"), null);
    assert.equal(parseTail(undefined), null);
    assert.equal(parseTail(Number.NaN), null);
  });
});

describe("tail reads for the rotating event feed", () => {
  test("snapshot returns only the last N jsonl rows", async () => {
    const root = makeRoot();
    const file = path.join(root, "live.jsonl");
    fs.writeFileSync(file, '{"n":1}\n{"n":2}\n{"n":3}\n{"n":4}\n');
    const ws = new FakeSocket();
    await handleDataAction(root, ws, {
      id: "t",
      op: "watch",
      path: file,
      tail: 2,
    });
    const [reply] = ws.replies();
    assert.equal(reply.op, "snapshot");
    assert.deepEqual(reply.body, [{ n: 3 }, { n: 4 }]);
    closeDataWatchers(ws);
  });

  test("updates keep the tail clamp across an append", async () => {
    const root = makeRoot();
    const file = path.join(root, "live.jsonl");
    fs.writeFileSync(file, '{"n":1}\n');
    const ws = new FakeSocket();
    await handleDataAction(root, ws, {
      id: "t",
      op: "watch",
      path: file,
      tail: 2,
    });
    fs.appendFileSync(file, '{"n":2}\n{"n":3}\n{"n":4}\n');
    await until(() => ws.replies().some((m) => m.op === "update"));
    assert.deepEqual(ws.replies().find((m) => m.op === "update")?.body, [
      { n: 3 },
      { n: 4 },
    ]);
    closeDataWatchers(ws);
  });

  test("an update still arrives after a rotation rename + recreate", async () => {
    const root = makeRoot();
    const file = path.join(root, "live.jsonl");
    fs.writeFileSync(file, '{"n":1}\n');
    const ws = new FakeSocket();
    await handleDataAction(root, ws, { id: "t", op: "watch", path: file });
    // Rotating feeds rename live.jsonl -> live.1.jsonl, then recreate it.
    fs.renameSync(file, path.join(root, "live.1.jsonl"));
    fs.writeFileSync(file, '{"n":2}\n');
    await until(() => ws.replies().some((m) => m.op === "update"));
    assert.deepEqual(ws.replies().find((m) => m.op === "update")?.body, [
      { n: 2 },
    ]);
    closeDataWatchers(ws);
  });

  test("a live file just past the 1 MiB rotation threshold is still servable", async () => {
    // events_feed.rs rotates live.jsonl at 1 MiB; this gateway refuses
    // files over MAX_DATA_FILE_BYTES. Rotation must fire first, or the
    // activity feed spends the whole window above the cap returning errors.
    const root = makeRoot();
    const file = path.join(root, "live.jsonl");
    const row =
      JSON.stringify({ ts: "t", kind: "session.wake", pad: "x".repeat(96) }) +
      "\n";
    const count = Math.ceil((1024 * 1024 + 4096) / row.length);
    fs.writeFileSync(file, row.repeat(count));
    assert.ok(fs.statSync(file).size > 1024 * 1024);
    assert.ok(fs.statSync(file).size < MAX_DATA_FILE_BYTES);
    const ws = new FakeSocket();
    await handleDataAction(root, ws, {
      id: "t",
      op: "watch",
      path: file,
      tail: 3,
    });
    const [reply] = ws.replies();
    assert.equal(reply.op, "snapshot");
    assert.equal((reply.body as unknown[]).length, 3);
    closeDataWatchers(ws);
  });
});
