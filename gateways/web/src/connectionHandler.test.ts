// Post-handshake refusal routing, driven through a REAL `ws` connection.
//
// The upgrade gate has its own E2E suite (serverE2e.test.ts), but the body of
// the connection handler — cwd admission, session id, trust card, daemon
// compatibility — used to live inside main() where no test could reach it.
// #786 extracts it as `createConnectionHandler(deps)`; this harness wires that
// seam to a real HTTP+WS server with a fake IPC client and observes exactly
// what the browser sees: frames, close code/reason, and the journal line.
import { describe, test } from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import http from "node:http";
import { WebSocketServer, WebSocket } from "ws";
import {
  createConnectionHandler,
  createUpgradeHandler,
  type ConnectionControl,
  type ConnectionIpc,
} from "./server.js";
import type { IpcMethodMap, IpcMethodName } from "kervan-ipc";
import { createRejectionLog } from "./rejectionLog.js";
import { SessionTurnRegistry } from "./sessionTurns.js";

const TOKEN = "connection-harness-token-0123456789";

interface Frame {
  type?: string;
  message?: string;
  [key: string]: unknown;
}

interface CloseEvent {
  code: number;
  reason: string;
}

interface HandshakeOptions {
  cwd: string;
  allowedRoots: string[];
  query?: string;
  initResult?: unknown;
  initError?: unknown;
  /** Decision sent when the harness sees a trustCard frame. */
  trustDecision?: string;
  waitMs?: number;
  /** Payloads sent when the harness sees the init frame. */
  afterInit?: string[];
  /** Use a class-based fake IPC whose request reads `this` (like IpcClient). */
  useClassIpc?: boolean;
}

interface HandshakeResult {
  frames: Frame[];
  close: CloseEvent | null;
  warnings: string[];
  initCalls: number;
  ipcCalls: string[];
}

function makeRoots() {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), "kervan-web-root-"));
  const outside = fs.mkdtempSync(path.join(os.tmpdir(), "kervan-web-outside-"));
  return {
    root,
    outside,
    cleanup() {
      fs.rmSync(root, { recursive: true, force: true });
      fs.rmSync(outside, { recursive: true, force: true });
    },
  };
}

async function handshake(opts: HandshakeOptions): Promise<HandshakeResult> {
  const warnings: string[] = [];
  const rejectionLog = createRejectionLog({ warn: (m) => warnings.push(m) });
  let initCalls = 0;
  const ipcCalls: string[] = [];
  // A class fake whose request reads `this` through the instance: the real
  // IpcClient.request does (`this.socket`), so an unbound extraction at the
  // rpc/mailbox dispatch sites throws instead of reaching the daemon. The
  // object-literal fake below cannot catch that — its methods never read
  // `this`, which is how the unbound wrapper shipped green.
  class ClassIpc implements ConnectionIpc {
    async connect() {}
    async request<M extends keyof IpcMethodMap>(
      method: M,
      _params?: IpcMethodMap[M]["params"],
      _timeoutMs?: number,
    ): Promise<IpcMethodMap[M]["result"]> {
      this.calls.push(method);
      if (method === "initialize") {
        initCalls += 1;
        if (opts.initError) throw opts.initError;
        return (opts.initResult ?? {
          client_id: 7,
          session_id: "home",
        }) as IpcMethodMap[M]["result"];
      }
      if (method === "session.info") {
        return {
          turn_busy: false,
          session_id: "home",
        } as IpcMethodMap[M]["result"];
      }
      return {} as IpcMethodMap[M]["result"];
    }
    readonly calls = ipcCalls;
    onNotification() {}
    onDisconnect() {}
    async disconnect() {}
  }
  const objectIpc: ConnectionIpc = {
    async connect() {},
    async request<M extends keyof IpcMethodMap>(
      method: M,
      _params?: IpcMethodMap[M]["params"],
      _timeoutMs?: number,
    ): Promise<IpcMethodMap[M]["result"]> {
      if (method === "initialize") {
        initCalls += 1;
        if (opts.initError) throw opts.initError;
        return (opts.initResult ?? {
          client_id: 7,
          session_id: "home",
        }) as IpcMethodMap[M]["result"];
      }
      if (method === "session.info") {
        return {
          turn_busy: false,
          session_id: "home",
        } as IpcMethodMap[M]["result"];
      }
      return {} as IpcMethodMap[M]["result"];
    },
    onNotification() {},
    onDisconnect() {},
    async disconnect() {},
  };
  const ipc: ConnectionIpc = opts.useClassIpc ? new ClassIpc() : objectIpc;
  const control: ConnectionControl = {
    async request<M extends IpcMethodName>(
      _method: M,
      _params?: IpcMethodMap[M]["params"],
      _timeoutMs?: number,
    ): Promise<IpcMethodMap[M]["result"]> {
      return {} as IpcMethodMap[M]["result"];
    },
    async close() {},
  };

  const server = http.createServer();
  const wss = new WebSocketServer({ noServer: true });
  server.on(
    "upgrade",
    createUpgradeHandler(wss, { host: "127.0.0.1", expectedToken: TOKEN }),
  );
  const handleConnection = createConnectionHandler({
    log: {
      info: () => {},
      warn: (m) => warnings.push(m),
      error: () => {},
    },
    rejectionLog,
    cwd: opts.cwd,
    allowedRoots: opts.allowedRoots,
    daemon: { socket: "/fake/kervan.sock", pid: 1 },
    sessionTurns: new SessionTurnRegistry(),
    makeIpc: () => ipc,
    attachControl: async () => control,
  });
  wss.on("connection", (ws, req) => {
    void handleConnection(ws, req);
  });

  const port = await new Promise<number>((resolve, reject) => {
    server.once("error", reject);
    server.listen(0, "127.0.0.1", () => {
      const addr = server.address();
      if (!addr || typeof addr === "string") {
        reject(new Error("no listening port"));
        return;
      }
      resolve(addr.port);
    });
  });

  const query = opts.query ? `&${opts.query}` : "";
  const ws = new WebSocket(`ws://127.0.0.1:${port}/?token=${TOKEN}${query}`);
  const frames: Frame[] = [];
  const observed: { close: CloseEvent | null } = { close: null };
  const closed = new Promise<CloseEvent | null>((resolve) => {
    const timer = setTimeout(() => resolve(null), opts.waitMs ?? 400);
    ws.once("close", (code, reason) => {
      clearTimeout(timer);
      resolve({ code, reason: reason.toString() });
    });
  });
  ws.on("message", (raw) => {
    let frame: Frame;
    try {
      frame = JSON.parse(raw.toString()) as Frame;
    } catch {
      return;
    }
    frames.push(frame);
    if (
      frame.type === "init" &&
      opts.afterInit &&
      ws.readyState === WebSocket.OPEN
    ) {
      for (const payload of opts.afterInit) ws.send(payload);
    }
    if (
      opts.trustDecision &&
      frame.type === "trustCard" &&
      ws.readyState === WebSocket.OPEN
    ) {
      ws.send(
        JSON.stringify({ action: "trustDecision", choice: opts.trustDecision }),
      );
    }
  });

  try {
    await new Promise<void>((resolve, reject) => {
      ws.once("open", () => resolve());
      ws.once("error", reject);
    });
    observed.close = await closed;
    return {
      frames,
      close: observed.close,
      warnings,
      initCalls,
      ipcCalls,
    };
  } finally {
    ws.terminate();
    for (const client of wss.clients) client.terminate();
    await new Promise<void>((resolve) => wss.close(() => resolve()));
    await new Promise<void>((resolve) => server.close(() => resolve()));
  }
}

function errorFrame(frames: Frame[]): Frame | undefined {
  return frames.find((f) => f.type === "error");
}

describe("post-handshake refusal routing over a real socket (#786)", () => {
  test("a nonexistent child of an allowed root closes 4403 and says it does not exist", async () => {
    const roots = makeRoots();
    try {
      const gone = path.join(roots.root, "deleted-project");
      const result = await handshake({
        cwd: roots.root,
        allowedRoots: [roots.root],
        query: `cwd=${encodeURIComponent(gone)}`,
      });
      assert.equal(result.close?.code, 4403);
      assert.equal(result.close?.reason, "workspace-not-allowed:missing");
      assert.match(errorFrame(result.frames)?.message ?? "", /does not exist/);
      assert.ok(
        result.warnings.some((w) =>
          w.includes("does not exist or cannot be resolved"),
        ),
        `journal: ${result.warnings.join(" | ")}`,
      );
      assert.equal(
        result.initCalls,
        0,
        "a refused cwd never reaches the daemon",
      );
    } finally {
      roots.cleanup();
    }
  });

  test("a real path outside the roots closes 4403 and says outside the allowed roots", async () => {
    const roots = makeRoots();
    try {
      const result = await handshake({
        cwd: roots.root,
        allowedRoots: [roots.root],
        query: `cwd=${encodeURIComponent(roots.outside)}`,
      });
      assert.equal(result.close?.code, 4403);
      assert.equal(result.close?.reason, "workspace-not-allowed:outside-roots");
      assert.match(
        errorFrame(result.frames)?.message ?? "",
        /not in the gateway's allowed roots/,
      );
      assert.ok(
        result.warnings.some((w) => w.includes("outside the allowed roots")),
        `journal: ${result.warnings.join(" | ")}`,
      );
    } finally {
      roots.cleanup();
    }
  });

  test("an allowed path gets no refusal frame and no close", async () => {
    const roots = makeRoots();
    try {
      const result = await handshake({
        cwd: roots.root,
        allowedRoots: [roots.root],
        query: `cwd=${encodeURIComponent(roots.root)}`,
      });
      assert.equal(result.close, null, "the socket stays open");
      assert.equal(errorFrame(result.frames), undefined);
      assert.ok(
        result.frames.some((f) => f.type === "init"),
        `frames: ${result.frames.map((f) => f.type).join(",")}`,
      );
      assert.equal(result.initCalls, 1);
    } finally {
      roots.cleanup();
    }
  });

  test("session=someone-elses closes 4401 before any daemon call", async () => {
    const roots = makeRoots();
    try {
      const result = await handshake({
        cwd: roots.root,
        allowedRoots: [roots.root],
        query: "session=someone-elses",
      });
      assert.equal(result.close?.code, 4401);
      assert.equal(result.close?.reason, "session-not-allowed");
      assert.match(
        errorFrame(result.frames)?.message ?? "",
        /Client-supplied session ids/,
      );
      assert.ok(
        result.warnings.some((w) => w.includes("client-supplied session id")),
        `journal: ${result.warnings.join(" | ")}`,
      );
      assert.equal(result.initCalls, 0);
    } finally {
      roots.cleanup();
    }
  });

  test("initialize without client_id closes 4405", async () => {
    const roots = makeRoots();
    try {
      const result = await handshake({
        cwd: roots.root,
        allowedRoots: [roots.root],
        initResult: { session_id: "home" },
      });
      assert.equal(result.close?.code, 4405);
      assert.equal(result.close?.reason, "daemon-incompatible");
      assert.match(
        errorFrame(result.frames)?.message ?? "",
        /did not issue a client id/,
      );
      assert.ok(
        result.warnings.some((w) => w.includes("client_id")),
        `journal: ${result.warnings.join(" | ")}`,
      );
    } finally {
      roots.cleanup();
    }
  });

  test("a trust card answered Deny closes 4404 with only the trustDenied frame", async () => {
    const roots = makeRoots();
    try {
      const initError = Object.assign(new Error("workspace_untrusted"), {
        data: {
          code: "workspace_untrusted",
          canonical_path: roots.root,
        },
      });
      const result = await handshake({
        cwd: roots.root,
        allowedRoots: [roots.root],
        initError,
        trustDecision: "deny",
      });
      assert.equal(result.close?.code, 4404);
      assert.equal(result.close?.reason, "trust-denied");
      assert.ok(
        result.frames.some((f) => f.type === "trustCard"),
        "the operator was shown a card",
      );
      assert.ok(
        result.frames.some((f) => f.type === "trustDenied"),
        "the denial is visible before the close",
      );
      assert.equal(
        errorFrame(result.frames),
        undefined,
        "no duplicate error frame",
      );
      assert.ok(
        result.warnings.some((w) =>
          w.includes("workspace trust denied by the operator"),
        ),
        `journal: ${result.warnings.join(" | ")}`,
      );
    } finally {
      roots.cleanup();
    }
  });

  test("an unvalidated trust card outside allowedRoots closes 4403 with trust-card reason (#937)", async () => {
    const roots = makeRoots();
    try {
      const initError = Object.assign(new Error("workspace_untrusted"), {
        data: {
          code: "workspace_untrusted",
          canonical_path: roots.outside,
        },
      });
      const result = await handshake({
        cwd: roots.root,
        allowedRoots: [roots.root],
        initError,
      });
      assert.equal(result.close?.code, 4403);
      assert.equal(result.close?.reason, "workspace-not-allowed:trust-card");
      assert.match(errorFrame(result.frames)?.message ?? "", /not validated/);
    } finally {
      roots.cleanup();
    }
  });

  // Regression: the rpc wrapper and the mailbox forwarder extracted
  // `ipc.request` unbound, so `this` was the wrapper/undefined and every
  // such action failed "Not connected" → the generic error toast. The
  // object-literal fake above never reads `this`, so only a class-based
  // client (like the real IpcClient) exposes it.
  test("rpc and mailbox actions reach a class-based IPC client", async () => {
    const roots = makeRoots();
    try {
      const result = await handshake({
        cwd: roots.root,
        allowedRoots: [roots.root],
        useClassIpc: true,
        afterInit: [
          JSON.stringify({ action: "rpc", method: "session.tokens" }),
          JSON.stringify({ action: "mailbox", method: "mailbox.list" }),
        ],
        waitMs: 800,
      });
      assert.equal(
        errorFrame(result.frames),
        undefined,
        `frames: ${result.frames.map((f) => f.type).join(",")}`,
      );
      assert.ok(
        result.frames.some((f) => f.type === "rpcResult"),
        `frames: ${result.frames.map((f) => f.type).join(",")}`,
      );
      assert.ok(
        result.frames.some((f) => f.type === "mailboxResult"),
        `frames: ${result.frames.map((f) => f.type).join(",")}`,
      );
      assert.ok(
        result.ipcCalls.includes("session.tokens"),
        `ipc calls: ${result.ipcCalls.join(",")}`,
      );
      assert.ok(
        result.ipcCalls.includes("mailbox.list"),
        `ipc calls: ${result.ipcCalls.join(",")}`,
      );
    } finally {
      roots.cleanup();
    }
  });
});
