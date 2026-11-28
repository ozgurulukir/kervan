import { describe, test } from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import {
  CLOSE_SESSION_NOT_ALLOWED,
  CLOSE_WORKSPACE_NOT_ALLOWED,
  createRejectionLog,
  rejectSessionId,
  rejectSocket,
  rejectWorkspace,
} from "./wsReject.js";

const here = path.dirname(fileURLToPath(import.meta.url));
const publicDir = path.resolve(here, "../public");

interface FakeSocket {
  frames: string[];
  closes: Array<{ code?: number; reason?: string }>;
  send(data: string): void;
  close(code?: number, reason?: string): void;
}

function fakeSocket(opts: { sendThrows?: boolean } = {}): FakeSocket {
  const ws: FakeSocket = {
    frames: [],
    closes: [],
    send(data: string) {
      if (opts.sendThrows) throw new Error("socket already closed");
      ws.frames.push(data);
    },
    close(code?: number, reason?: string) {
      ws.closes.push({ code, reason });
    },
  };
  return ws;
}

function silentLog() {
  const lines: string[] = [];
  return { lines, log: (_k: string, m: string) => void lines.push(m) };
}

describe("refusing a websocket after the handshake (#779)", () => {
  test("the error frame precedes the close, and the close carries the code", () => {
    const ws = fakeSocket();
    rejectSocket(ws, {
      code: CLOSE_WORKSPACE_NOT_ALLOWED,
      reason: "workspace-not-allowed",
      message: "Workspace path is not in the gateway's allowed roots.",
    });
    assert.equal(ws.frames.length, 1);
    assert.deepEqual(JSON.parse(ws.frames[0]), {
      type: "error",
      message: "Workspace path is not in the gateway's allowed roots.",
    });
    // A bare close() is what made the client unable to tell a permanent
    // refusal from a transient drop: the code is the whole signal.
    assert.deepEqual(ws.closes, [
      { code: 4403, reason: "workspace-not-allowed" },
    ]);
  });

  test("a socket that died before the frame still gets classified", () => {
    const ws = fakeSocket({ sendThrows: true });
    rejectSocket(ws, {
      code: CLOSE_SESSION_NOT_ALLOWED,
      reason: "session-not-allowed",
      message: "nope",
    });
    assert.deepEqual(ws.closes, [
      { code: 4401, reason: "session-not-allowed" },
    ]);
  });

  test("both refusal reasons use distinct codes", () => {
    assert.notEqual(CLOSE_SESSION_NOT_ALLOWED, CLOSE_WORKSPACE_NOT_ALLOWED);
    for (const code of [
      CLOSE_SESSION_NOT_ALLOWED,
      CLOSE_WORKSPACE_NOT_ALLOWED,
    ]) {
      // 4000-4999 is the application range the browser surfaces verbatim.
      assert.ok(code >= 4000 && code <= 4999, String(code));
    }
  });

  test("a rejected workspace logs the requested path, once", () => {
    const log = silentLog();
    const ws = fakeSocket();
    rejectWorkspace(ws, "/tmp/baoclaw-e2e", log);
    assert.deepEqual(log.lines, [
      "[web-auth] rejected workspace outside the allowed roots",
    ]);
    assert.equal(ws.closes[0].code, CLOSE_WORKSPACE_NOT_ALLOWED);
  });

  test("a rejected session id logs and closes with its own code", () => {
    const log = silentLog();
    const ws = fakeSocket();
    rejectSessionId(ws, "someone-elses-session", log);
    assert.deepEqual(log.lines, [
      "[web-auth] rejected client-supplied session id",
    ]);
    assert.equal(ws.closes[0].code, CLOSE_SESSION_NOT_ALLOWED);
    assert.match(ws.frames[0], /only the shared 'home' session/);
  });
});

describe("rejection log throttling (#779)", () => {
  test("a retry storm is one line per key per window, with the count folded in", () => {
    const lines: string[] = [];
    let now = 1_000;
    const log = createRejectionLog({
      warn: (m) => lines.push(m),
      now: () => now,
      windowMs: 60_000,
    });
    log.log("cwd:/tmp/gone", "[web-auth] rejected workspace");
    for (let i = 0; i < 2_400; i += 1) {
      now += 1_000; // ~2,400 attempts/hour: the measured rate (#779)
      log.log("cwd:/tmp/gone", "[web-auth] rejected workspace");
    }
    assert.equal(
      lines.length,
      41,
      "one line per minute of a 40-minute storm, not 2,401",
    );
    // Volume is not lost: each line reports what it stood in for.
    assert.match(lines[1], /\(suppressed 59\)$/);
  });

  test("distinct keys keep their own budget", () => {
    const lines: string[] = [];
    let now = 0;
    const log = createRejectionLog({
      warn: (m) => lines.push(m),
      now: () => now,
    });
    log.log("cwd:/a", "rejected a");
    log.log("cwd:/b", "rejected b");
    log.log("cwd:/a", "rejected a");
    assert.deepEqual(lines, ["rejected a", "rejected b"]);
  });

  test("the key map is capped: a cwd spray cannot grow it unboundedly", () => {
    const lines: string[] = [];
    let now = 0;
    const log = createRejectionLog({
      warn: (m) => lines.push(m),
      now: () => now,
      maxKeys: 4,
    });
    for (let i = 0; i < 1_000; i += 1) {
      now += 1;
      log.log(`cwd:/spray-${i}`, "rejected");
    }
    assert.ok(lines.length <= 4 + 1, `logged ${lines.length} lines`);
    assert.ok(
      lines.some((l) => l.includes("distinct workspaces")),
      "the overflow is reported once, not per key",
    );
  });
});

describe("client/server close-code agreement (#779)", () => {
  test("reconnect.js classifies exactly the codes wsReject.ts sends", () => {
    const src = fs.readFileSync(path.join(publicDir, "reconnect.js"), "utf-8");
    const table = /TERMINAL_CLOSE_LABELS\s*=\s*\{([^}]*)\}/.exec(src);
    assert.ok(table, "TERMINAL_CLOSE_LABELS table not found in reconnect.js");
    const clientCodes = [...table[1].matchAll(/(\d+)\s*:/g)]
      .map((m) => Number(m[1]))
      .sort((a, b) => a - b);
    const serverCodes = [CLOSE_SESSION_NOT_ALLOWED, CLOSE_WORKSPACE_NOT_ALLOWED]
      .slice()
      .sort((a, b) => a - b);
    // The bug was the two halves disagreeing about what a refusal means: the
    // gateway closed silently and the client retried it forever.
    assert.deepEqual(clientCodes, serverCodes);
  });
});
