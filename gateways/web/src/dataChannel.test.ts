import { test, describe } from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import {
  DATA_ALLOWED_FILES,
  MAX_DATA_FILE_BYTES,
  MAX_DATA_WATCHES_PER_CONNECTION,
  closeDataWatchers,
  handleDataAction,
  isDataPathAllowed,
  parseDataFile,
  parseTail,
  resolveDataRoot,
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

/** Data root with the allowlisted feed artifacts laid out on disk. */
function makeRoot(): { root: string; feed: string; rotated: string } {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), "smartui-data-"));
  fs.mkdirSync(path.join(root, "events"));
  const feed = path.join(root, "events", "live.jsonl");
  const rotated = path.join(root, "events", "live.1.jsonl");
  return { root, feed, rotated };
}

/** Test-only allowlist with arbitrary names (seam for cap / refusal tests). */
function testAllowlist(names: string[]): ReadonlySet<string> {
  return new Set(names);
}

const sleep = (ms: number) => new Promise((r) => setTimeout(r, ms));

async function until(fn: () => boolean, ms = 5000): Promise<void> {
  const start = Date.now();
  while (!fn()) {
    if (Date.now() - start > ms) throw new Error("condition not reached");
    await sleep(25);
  }
}

describe("DATA_ALLOWED_FILES", () => {
  test("enumerates exactly the artifacts the UI binds", () => {
    // The fleet event feed and its one-deep rotated sibling — nothing else.
    assert.deepEqual([...DATA_ALLOWED_FILES].sort(), [
      "events/live.1.jsonl",
      "events/live.jsonl",
    ]);
  });
});

describe("isDataPathAllowed", () => {
  test("accepts the allowlisted artifacts", () => {
    const { root, feed, rotated } = makeRoot();
    assert.equal(isDataPathAllowed(root, feed), true);
    assert.equal(isDataPathAllowed(root, rotated), true);
  });

  test("refuses sensitive state and everything not enumerated", () => {
    const { root } = makeRoot();
    for (const p of [
      path.join(root, "config.json"), // bearer token + provider credentials
      path.join(root, "memory.jsonl"),
      path.join(root, "sessions", "abc.memory.md"),
      path.join(root, "sessions", "abc.jsonl"),
      path.join(root, "logs", "kervan.log"),
      path.join(root, "daemon.log"),
      path.join(root, "mailbox", "inbox.json"),
      path.join(root, "mesh_identity.json"),
      path.join(root, "projects.json"),
      path.join(root, "events", "other.jsonl"),
      path.join(root, "events"), // the root itself / directories
      root,
      path.join(root, "..", "elsewhere.json"),
    ]) {
      assert.equal(isDataPathAllowed(root, p), false, p);
    }
  });
});

describe("safeDataPath", () => {
  test("accepts paths inside the root", () => {
    const { root, feed } = makeRoot();
    assert.equal(safeDataPath(root, feed), feed);
    assert.equal(
      safeDataPath(root, path.join(root, "missing.json")),
      path.join(root, "missing.json"),
    );
  });

  test("rejects traversal outside the root", () => {
    const { root } = makeRoot();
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
    const { root } = makeRoot();
    const link = path.join(root, "escape");
    fs.symlinkSync("/etc/passwd", link);
    assert.equal(safeDataPath(root, link), null);
    fs.mkdirSync(path.join(root, "nested"));
    fs.symlinkSync("/etc/passwd", path.join(root, "nested", "escape"));
    assert.equal(safeDataPath(root, path.join(root, "nested", "escape")), null);
  });

  test("rejects an allowlisted name planted as an escaping symlink", () => {
    // The realpath check must hold even for a name the allowlist would
    // accept — a symlink at events/live.jsonl pointing outside the root
    // fails containment before the allowlist is consulted.
    const { root, feed } = makeRoot();
    fs.symlinkSync("/etc/passwd", feed);
    assert.equal(safeDataPath(root, feed), null);
  });

  test("rejects an in-root symlink even when target stays inside root (#535)", () => {
    const { root, feed } = makeRoot();
    const target = path.join(root, "config.json");
    fs.writeFileSync(target, '{"secret": "val"}');
    fs.symlinkSync(target, feed);
    assert.equal(safeDataPath(root, feed), null);
  });
});

describe("parseDataFile", () => {
  test("parses .json", async () => {
    const { root } = makeRoot();
    const p = path.join(root, "a.json");
    fs.writeFileSync(p, '{"v": 1}');
    assert.deepEqual(await parseDataFile(p), { v: 1 });
  });

  test("rejects malformed .json", async () => {
    const { root } = makeRoot();
    const p = path.join(root, "bad.json");
    fs.writeFileSync(p, "{nope");
    await assert.rejects(() => parseDataFile(p));
  });

  test("rejects parsing a symlink via O_NOFOLLOW (#535)", async () => {
    const { root } = makeRoot();
    const target = path.join(root, "real.json");
    fs.writeFileSync(target, '{"v": 1}');
    const link = path.join(root, "link.json");
    fs.symlinkSync(target, link);
    await assert.rejects(() => parseDataFile(link));
  });

  test("parses .jsonl, tolerating unparseable lines", async () => {
    const { root } = makeRoot();
    const p = path.join(root, "a.jsonl");
    fs.writeFileSync(p, '{"v": 1}\n\nnot json\n{"v": 2}\n');
    assert.deepEqual(await parseDataFile(p), [
      { v: 1 },
      { line: "not json" },
      { v: 2 },
    ]);
  });

  test("returns other extensions as raw text", async () => {
    const { root } = makeRoot();
    const txt = path.join(root, "a.txt");
    fs.writeFileSync(txt, "hello");
    assert.equal(await parseDataFile(txt), "hello");
    const noExt = path.join(root, "a");
    fs.writeFileSync(noExt, "raw");
    assert.equal(await parseDataFile(noExt), "raw");
  });

  test("enforces the size cap", async () => {
    const { root } = makeRoot();
    const p = path.join(root, "big.json");
    fs.writeFileSync(p, "x".repeat(MAX_DATA_FILE_BYTES + 1));
    await assert.rejects(() => parseDataFile(p), /byte cap/);
  });
});

describe("handleDataAction", () => {
  test("replies with an error outside the allowed root", async () => {
    const { root } = makeRoot();
    const ws = new FakeSocket();
    await handleDataAction(root, ws, {
      id: "t",
      op: "watch",
      path: "/etc/passwd",
    });
    const [reply] = ws.replies();
    assert.equal(reply.op, "error");
    // Root-relative wording (#669): the old text hardcoded `~/.kervan` (wrong
    // under a relocated root) and the next one echoed the absolute path — a
    // token holder has no business learning it.
    assert.match(String(reply.message), /outside the data root/);
    assert.ok(!String(reply.message).includes(root));
  });

  test("refuses the config file (bearer token lives there)", async () => {
    const { root } = makeRoot();
    fs.writeFileSync(
      path.join(root, "config.json"),
      JSON.stringify({ web: { token: "secret" } }),
    );
    const ws = new FakeSocket();
    await handleDataAction(root, ws, {
      id: "t",
      op: "watch",
      path: path.join(root, "config.json"),
    });
    const [reply] = ws.replies();
    assert.equal(reply.op, "error");
    assert.match(String(reply.message), /allowlist/);
  });

  test("refuses trajectory, service log and mailbox stores", async () => {
    const { root } = makeRoot();
    for (const rel of [
      path.join("sessions", "abc.jsonl"),
      path.join("logs", "kervan.log"),
      path.join("mailbox", "inbox.json"),
      "memory.jsonl",
    ]) {
      const abs = path.join(root, rel);
      fs.mkdirSync(path.dirname(abs), { recursive: true });
      fs.writeFileSync(abs, "x");
      const ws = new FakeSocket();
      await handleDataAction(root, ws, { id: "t", op: "watch", path: abs });
      const [reply] = ws.replies();
      assert.equal(reply.op, "error", rel);
      assert.match(String(reply.message), /allowlist/, rel);
    }
  });

  test("refuses an arbitrary state file not on the allowlist", async () => {
    const { root } = makeRoot();
    const ws = new FakeSocket();
    await handleDataAction(root, ws, {
      id: "t",
      op: "watch",
      path: path.join(root, "projects.json"),
    });
    const [reply] = ws.replies();
    assert.equal(reply.op, "error");
    assert.match(String(reply.message), /allowlist/);
  });

  test("serves the allowlisted fleet event feed with a snapshot", async () => {
    const { root, feed } = makeRoot();
    fs.writeFileSync(feed, '{"n":1}\n{"n":2}\n');
    const ws = new FakeSocket();
    await handleDataAction(root, ws, { id: "t1", op: "watch", path: feed });
    assert.deepEqual(ws.replies()[0], {
      type: "data",
      id: "t1",
      op: "snapshot",
      path: feed,
      body: [{ n: 1 }, { n: 2 }],
    });
    closeDataWatchers(ws);
  });

  test("serves the rotated feed sibling", async () => {
    const { root, rotated } = makeRoot();
    fs.writeFileSync(rotated, '{"old":true}\n');
    const ws = new FakeSocket();
    await handleDataAction(root, ws, { id: "t1", op: "watch", path: rotated });
    const [reply] = ws.replies();
    assert.equal(reply.op, "snapshot");
    assert.deepEqual(reply.body, [{ old: true }]);
    closeDataWatchers(ws);
  });

  test("snapshot + live update across an atomic rename", async () => {
    const { root, feed } = makeRoot();
    fs.writeFileSync(feed, '{"v": 1}\n');
    const ws = new FakeSocket();
    await handleDataAction(root, ws, { id: "t1", op: "watch", path: feed });

    // The daemon persists state via write-temp + rename, which swaps the
    // inode — the update must still arrive.
    const tmp = feed + ".tmp";
    fs.writeFileSync(tmp, '{"v": 2}\n');
    fs.renameSync(tmp, feed);

    await until(() => ws.replies().some((m) => m.op === "update"));
    const update = ws.replies().find((m) => m.op === "update");
    assert.equal(update?.id, "t1");
    assert.equal(update?.path, feed);
    assert.deepEqual(update?.body, [{ v: 2 }]);
    closeDataWatchers(ws);
  });

  test("re-reads after an in-place append", async () => {
    const { root, feed } = makeRoot();
    fs.writeFileSync(feed, '{"n": 1}\n');
    const ws = new FakeSocket();
    await handleDataAction(root, ws, { id: "t1", op: "watch", path: feed });
    fs.appendFileSync(feed, '{"n": 2}\n');
    await until(() => ws.replies().some((m) => m.op === "update"));
    assert.deepEqual(ws.replies().find((m) => m.op === "update")?.body, [
      { n: 1 },
      { n: 2 },
    ]);
    closeDataWatchers(ws);
  });

  test("unwatch stops update pushes", async () => {
    const { root, feed } = makeRoot();
    fs.writeFileSync(feed, '{"v": 1}\n');
    const ws = new FakeSocket();
    await handleDataAction(root, ws, { id: "a", op: "watch", path: feed });
    await handleDataAction(root, ws, { id: "b", op: "unwatch", path: feed });

    const tmp = feed + ".tmp";
    fs.writeFileSync(tmp, '{"v": 2}\n');
    fs.renameSync(tmp, feed);
    await sleep(700);
    assert.equal(
      ws.replies().some((m) => m.op === "update"),
      false,
    );
  });

  test("unwatch for an unknown allowlisted path is a no-op", async () => {
    const { root, feed } = makeRoot();
    const ws = new FakeSocket();
    await handleDataAction(root, ws, { id: "b", op: "unwatch", path: feed });
    assert.deepEqual(ws.replies(), []);
  });

  test("unwatch for a non-allowlisted path is refused", async () => {
    const { root } = makeRoot();
    const ws = new FakeSocket();
    await handleDataAction(root, ws, {
      id: "b",
      op: "unwatch",
      path: path.join(root, "config.json"),
    });
    const [reply] = ws.replies();
    assert.equal(reply.op, "error");
    assert.match(String(reply.message), /allowlist/);
  });

  test("read errors are reported per request id", async () => {
    const { root, feed } = makeRoot();
    const ws = new FakeSocket();
    await handleDataAction(root, ws, {
      id: "t9",
      op: "watch",
      path: feed, // allowlisted but not on disk yet
    });
    const [reply] = ws.replies();
    assert.equal(reply.id, "t9");
    assert.equal(reply.op, "error");
  });

  test("messages without an id are ignored", async () => {
    const { root, feed } = makeRoot();
    fs.writeFileSync(feed, '{"v": 1}\n');
    const ws = new FakeSocket();
    await handleDataAction(root, ws, { op: "watch", path: feed });
    assert.deepEqual(ws.replies(), []);
  });

  test("closeDataWatchers releases every socket watcher", async () => {
    const { root, feed } = makeRoot();
    fs.writeFileSync(feed, '{"v": 1}\n');
    const ws = new FakeSocket();
    await handleDataAction(root, ws, { id: "a", op: "watch", path: feed });
    closeDataWatchers(ws);

    const tmp = feed + ".tmp";
    fs.writeFileSync(tmp, '{"v": 2}\n');
    fs.renameSync(tmp, feed);
    await sleep(700);
    assert.equal(
      ws.replies().some((m) => m.op === "update"),
      false,
    );
  });
});

describe("per-connection watch cap (#467)", () => {
  test("bounds the number of bound files and refuses beyond it", async () => {
    const { root } = makeRoot();
    const names = ["a.jsonl", "b.jsonl", "c.jsonl", "d.jsonl"];
    const allowed = testAllowlist(names);
    const files = names.map((n) => {
      const p = path.join(root, n);
      fs.writeFileSync(p, '{"v":1}\n');
      return p;
    });
    const ws = new FakeSocket();
    const opts = { allowedFiles: allowed, maxWatches: 2 };
    await handleDataAction(root, ws, { id: "1", path: files[0] }, opts);
    await handleDataAction(root, ws, { id: "2", path: files[1] }, opts);
    // Same connection (the FakeSocket identity carries the registry) —
    // the cap is counted per connection.
    await handleDataAction(root, ws, { id: "3", path: files[2] }, opts);
    const capReply = ws.replies().find((m) => m.id === "3");
    assert.equal(capReply?.op, "error");
    assert.match(String(capReply?.message), /Watch cap reached/);

    // The first two bindings still push live updates.
    const tmp = files[0] + ".tmp";
    fs.writeFileSync(tmp, '{"v":2}\n');
    fs.renameSync(tmp, files[0]);
    await until(() =>
      ws.replies().some((m) => m.id === "1" && m.op === "update"),
    );
    closeDataWatchers(ws);
  });

  test("re-requesting an already-bound file never hits the cap", async () => {
    const { root } = makeRoot();
    const allowed = testAllowlist(["a.jsonl"]);
    const file = path.join(root, "a.jsonl");
    fs.writeFileSync(file, '{"v":1}\n');
    const ws = new FakeSocket();
    const opts = { allowedFiles: allowed, maxWatches: 1 };
    await handleDataAction(root, ws, { id: "1", path: file }, opts);
    await handleDataAction(root, ws, { id: "2", path: file }, opts);
    const second = ws.replies().find((m) => m.id === "2");
    assert.equal(second?.op, "snapshot");
    closeDataWatchers(ws);
  });

  test("production cap constant is a sane bound", () => {
    assert.ok(MAX_DATA_WATCHES_PER_CONNECTION >= 2);
    assert.ok(MAX_DATA_WATCHES_PER_CONNECTION <= 256);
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
    const { root, feed } = makeRoot();
    fs.writeFileSync(feed, '{"n":1}\n{"n":2}\n{"n":3}\n{"n":4}\n');
    const ws = new FakeSocket();
    await handleDataAction(root, ws, {
      id: "t",
      op: "watch",
      path: feed,
      tail: 2,
    });
    const [reply] = ws.replies();
    assert.equal(reply.op, "snapshot");
    assert.deepEqual(reply.body, [{ n: 3 }, { n: 4 }]);
    closeDataWatchers(ws);
  });

  test("updates keep the tail clamp across an append", async () => {
    const { root, feed } = makeRoot();
    fs.writeFileSync(feed, '{"n":1}\n');
    const ws = new FakeSocket();
    await handleDataAction(root, ws, {
      id: "t",
      op: "watch",
      path: feed,
      tail: 2,
    });
    fs.appendFileSync(feed, '{"n":2}\n{"n":3}\n{"n":4}\n');
    await until(() => ws.replies().some((m) => m.op === "update"));
    assert.deepEqual(ws.replies().find((m) => m.op === "update")?.body, [
      { n: 3 },
      { n: 4 },
    ]);
    closeDataWatchers(ws);
  });

  test("an update still arrives after a rotation rename + recreate", async () => {
    const { root, feed, rotated } = makeRoot();
    fs.writeFileSync(feed, '{"n":1}\n');
    const ws = new FakeSocket();
    await handleDataAction(root, ws, { id: "t", op: "watch", path: feed });
    // Rotating feeds rename live.jsonl -> live.1.jsonl, then recreate it.
    fs.renameSync(feed, rotated);
    fs.writeFileSync(feed, '{"n":2}\n');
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
    const { root, feed } = makeRoot();
    const row =
      JSON.stringify({ ts: "t", kind: "session.wake", pad: "x".repeat(96) }) +
      "\n";
    const count = Math.ceil((1024 * 1024 + 4096) / row.length);
    fs.writeFileSync(feed, row.repeat(count));
    assert.ok(fs.statSync(feed).size > 1024 * 1024);
    assert.ok(fs.statSync(feed).size < MAX_DATA_FILE_BYTES);
    const ws = new FakeSocket();
    await handleDataAction(root, ws, {
      id: "t",
      op: "watch",
      path: feed,
      tail: 3,
    });
    const [reply] = ws.replies();
    assert.equal(reply.op, "snapshot");
    assert.equal((reply.body as unknown[]).length, 3);
    closeDataWatchers(ws);
  });
});

/** Run `fn` with the home env vars replaced by the given values. */
function withHomeEnv(
  env: {
    home?: string;
    userprofile?: string;
    kervan?: string;
  },
  fn: () => void,
): void {
  const saved = {
    home: process.env.HOME,
    userprofile: process.env.USERPROFILE,
    kervan: process.env.KERVAN_HOME,
  };
  const set = (key: string, value: string | undefined) => {
    if (value === undefined) delete process.env[key];
    else process.env[key] = value;
  };
  set("HOME", env.home);
  set("USERPROFILE", env.userprofile);
  set("KERVAN_HOME", env.kervan);
  try {
    fn();
  } finally {
    set("HOME", saved.home);
    set("USERPROFILE", saved.userprofile);
    set("KERVAN_HOME", saved.kervan);
  }
}

describe("resolveDataRoot containment root", () => {
  test("resolves the state root when one exists", () => {
    withHomeEnv({ kervan: " /srv/state" }, () => {
      assert.equal(resolveDataRoot(), path.resolve("/srv/state"));
    });
  });

  // Regression (#669): the resolver used to end in `os.homedir() || "."`, so a
  // daemon-less gateway with no state root served files out of its own cwd.
  // `null` makes the live data channel refuse instead.
  test("returns null with no state root, never a cwd-relative root", () => {
    withHomeEnv({ home: "   ", userprofile: "", kervan: "" }, () => {
      assert.equal(resolveDataRoot(), null);
    });
  });
});

describe("handleDataAction with no state root", () => {
  // Regression (#669): a null root must be refused, not translated into
  // `path.resolve("")` (the gateway's cwd) as the containment root.
  test("replies with an error and serves nothing", async () => {
    const ws = new FakeSocket();
    await handleDataAction(null, ws, {
      id: "req-1",
      op: "snapshot",
      path: "events/live.jsonl",
    });
    assert.equal(ws.sent.length, 1);
    const reply = JSON.parse(ws.sent[0]!);
    assert.equal(reply.type, "data");
    assert.equal(reply.id, "req-1");
    assert.equal(reply.op, "error");
    assert.match(reply.message, /no state root/i);
    assert.equal(reply.body, undefined);
  });
});

test("safeDataPath expands ~ through the injected home, and refuses without one", () => {
  // The resolver is a parameter, so `~` cannot silently fall back to
  // `os.homedir()` (a passwd lookup the Rust resolver never does): the two
  // behaviours are distinguishable in a test, and the ambient env is untouched.
  const root = fs.mkdtempSync(path.join(os.tmpdir(), "data-home-"));
  try {
    assert.equal(
      safeDataPath(root, "~/data.json", () => root),
      path.join(root, "data.json"),
    );
    assert.equal(
      safeDataPath(root, "~/data.json", () => "/elsewhere"),
      null,
    );
    // No home to expand to: `~` is refused, not left as a cwd-relative literal.
    assert.equal(
      safeDataPath(root, "~/data.json", () => null),
      null,
    );
    // Without a `~` the resolver is never consulted.
    assert.equal(
      safeDataPath(root, "data.json", () => null),
      null,
    );
  } finally {
    fs.rmSync(root, { recursive: true, force: true });
  }
});
