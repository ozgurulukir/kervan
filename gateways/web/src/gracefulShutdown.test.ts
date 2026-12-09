import { describe, test } from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import vm from "node:vm";
import http from "node:http";
import { WebSocketServer, WebSocket } from "ws";
import {
  createShutdownHandler,
  WS_RESTART_CLOSE_CODE,
  WS_RESTART_REASON,
  type RestartableSocket,
  type ShutdownDeps,
  type ShutdownSignal,
} from "./gracefulShutdown.js";

interface ClosedCall {
  code?: number;
  reason?: string;
}

function fakeSocket(): RestartableSocket & {
  closes: ClosedCall[];
  terms: number;
} {
  const closes: ClosedCall[] = [];
  return {
    closes,
    terms: 0,
    readyState: 1,
    close(code?: number, reason?: string) {
      closes.push({ code, reason });
    },
    terminate() {
      this.terms += 1;
    },
  };
}

interface Harness {
  shutdown: ReturnType<typeof createShutdownHandler>;
  signals: Map<ShutdownSignal, () => void>;
  sockets: ReturnType<typeof fakeSocket>[];
  httpCloses: number;
  wssCloses: number;
  exits: number[];
  warns: string[];
  infos: string[];
  timer: { fn: () => void; ms: number } | null;
  clears: number;
  /** Ordered lifecycle events: before-drain, http-close, wss-close. */
  events: string[];
  /** Simulate every socket draining, which fires wss.close's callback. */
  drain(): void;
  deps: ShutdownDeps & { wssCallback: (() => void) | null };
}

function makeHarness(
  opts: { forceExitMs?: number; beforeDrainThrows?: boolean } = {},
): Harness {
  const sockets = [fakeSocket(), fakeSocket()];
  const exits: number[] = [];
  const warns: string[] = [];
  const infos: string[] = [];
  const signals = new Map<ShutdownSignal, () => void>();
  const events: string[] = [];
  let httpCloses = 0;
  let wssCloses = 0;
  let timer: { fn: () => void; ms: number } | null = null;
  let clears = 0;
  const deps: ShutdownDeps & { wssCallback: (() => void) | null } = {
    beforeDrain: () => {
      events.push("before-drain");
      if (opts.beforeDrainThrows) throw new Error("hook exploded");
    },
    wss: {
      clients: new Set(sockets),
      close(callback?: (error?: Error) => void) {
        events.push("wss-close");
        wssCloses += 1;
        deps.wssCallback = callback ?? null;
      },
    },
    httpServer: {
      close() {
        events.push("http-close");
        httpCloses += 1;
      },
    },
    log: {
      info: (m) => void infos.push(m),
      warn: (m) => void warns.push(m),
    },
    exit: (code) => void exits.push(code),
    register: (signal, handler) => void signals.set(signal, handler),
    setTimer: (fn, ms) => {
      timer = { fn, ms };
      return "force-timer";
    },
    clearTimer: () => {
      clears += 1;
    },
    wssCallback: null,
    ...(opts.forceExitMs !== undefined
      ? { forceExitMs: opts.forceExitMs }
      : {}),
  };
  const shutdown = createShutdownHandler(deps);
  return {
    shutdown,
    signals,
    sockets,
    exits,
    warns,
    infos,
    get httpCloses() {
      return httpCloses;
    },
    get wssCloses() {
      return wssCloses;
    },
    get timer() {
      return timer;
    },
    get clears() {
      return clears;
    },
    get events() {
      return events;
    },
    drain: () => deps.wssCallback?.(),
    deps,
  };
}

describe("graceful gateway shutdown (#787)", () => {
  for (const signal of ["SIGTERM", "SIGINT"] as const) {
    test(`${signal} closes sockets with 1012, stops HTTP, and exits 0`, () => {
      const h = makeHarness();
      h.signals.get(signal)!();
      // Sockets are closed before the process exits, with a classifiable code.
      for (const socket of h.sockets) {
        assert.deepEqual(socket.closes, [
          { code: WS_RESTART_CLOSE_CODE, reason: WS_RESTART_REASON },
        ]);
      }
      assert.equal(h.httpCloses, 1, "the HTTP listener stops accepting");
      assert.equal(h.wssCloses, 1, "upgrades stop being accepted");
      assert.ok(h.infos.some((m) => m.includes(signal)));
      // Exit waits for the sockets to drain, then clears the hard timer.
      assert.deepEqual(h.exits, [], "not exited while sockets are still open");
      h.drain();
      assert.deepEqual(h.exits, [0]);
      assert.equal(h.clears, 1, "the hard timer is disarmed on a clean drain");
    });
  }

  test("a second signal is a no-op (no double close or exit)", () => {
    const h = makeHarness();
    h.signals.get("SIGTERM")!();
    h.signals.get("SIGINT")!();
    h.drain();
    for (const socket of h.sockets) {
      assert.equal(socket.closes.length, 1);
    }
    assert.equal(h.httpCloses, 1);
    assert.equal(h.wssCloses, 1);
    assert.deepEqual(h.exits, [0]);
  });

  test("beforeDrain runs at shutdown entry, before any socket is touched", () => {
    const h = makeHarness();
    h.signals.get("SIGTERM")!();
    assert.deepEqual(h.events, ["before-drain", "http-close", "wss-close"]);
    h.drain();
    assert.deepEqual(h.exits, [0]);
  });

  test("a throwing beforeDrain hook is logged and does not wedge the shutdown", () => {
    const h = makeHarness({ beforeDrainThrows: true });
    h.signals.get("SIGTERM")!();
    assert.deepEqual(h.events, ["before-drain", "http-close", "wss-close"]);
    assert.ok(h.timer, "the hard timer is still armed after the throw");
    assert.ok(
      h.warns.some((m) => m.includes("shutdown hook failed: hook exploded")),
      h.warns.join("\n"),
    );
    h.drain();
    assert.deepEqual(h.exits, [0]);
  });

  test("the hard timer forces exit 0 when a socket never drains", () => {
    const h = makeHarness({ forceExitMs: 5_000 });
    h.signals.get("SIGTERM")!();
    // No drain(): one stuck socket leaves wss.close's callback pending.
    assert.ok(h.timer, "a hard timer must be armed");
    assert.equal(h.timer!.ms, 5_000);
    h.timer!.fn();
    assert.deepEqual(h.exits, [0]);
    assert.ok(
      h.warns.some((m) => m.includes("forcing exit")),
      "a forced exit is announced, not silent",
    );
    // A later drain cannot exit a second time.
    h.drain();
    assert.deepEqual(h.exits, [0]);
  });

  test("the restart reason is classified transient by the browser table", () => {
    // Behavioural: run the shipped client bundle, then ask it to classify the
    // exact (code, reason) pair the gateway sends. No source-text assertion.
    const src = fs.readFileSync(
      new URL("../public/closeCodes.js", import.meta.url),
      "utf-8",
    );
    const sandbox: Record<string, unknown> = {};
    sandbox.window = sandbox;
    vm.runInNewContext(src, sandbox, { filename: "closeCodes.js" });
    const cc = sandbox.KervanCloseCodes as {
      classifyClose: (code: number, reason?: string) => string;
    };
    assert.equal(
      cc.classifyClose(WS_RESTART_CLOSE_CODE, WS_RESTART_REASON),
      "transient",
    );
  });

  test("SIGTERM delivers 1012 to a real socket and stops the HTTP listener", async () => {
    const server = http.createServer();
    const wss = new WebSocketServer({ noServer: true });
    server.on("upgrade", (req, socket, head) => {
      wss.handleUpgrade(req, socket, head, (ws) =>
        wss.emit("connection", ws, req),
      );
    });
    wss.on("connection", () => {});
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

    const exits: number[] = [];
    let markExit: (code: number) => void = () => {};
    const exited = new Promise<number>((resolve) => {
      markExit = resolve;
    });
    const handlers = new Map<ShutdownSignal, () => void>();
    createShutdownHandler({
      wss,
      httpServer: server,
      log: { info: () => {}, warn: () => {} },
      exit: (code) => {
        exits.push(code);
        markExit(code);
      },
      register: (signal, handler) => void handlers.set(signal, handler),
    });

    const ws = new WebSocket(`ws://127.0.0.1:${port}/`);
    try {
      await new Promise<void>((resolve, reject) => {
        ws.once("open", () => resolve());
        ws.once("error", reject);
      });
      const closed = new Promise<{ code: number; reason: string }>(
        (resolve) => {
          ws.once("close", (code, reason) =>
            resolve({ code, reason: reason.toString() }),
          );
        },
      );
      handlers.get("SIGTERM")!();
      const close = await closed;
      assert.equal(close.code, WS_RESTART_CLOSE_CODE);
      assert.equal(close.reason, WS_RESTART_REASON);
      assert.equal(await exited, 0);
      assert.deepEqual(exits, [0]);

      const refused = await new Promise<boolean>((resolve) => {
        const req = http.get({ host: "127.0.0.1", port, path: "/" }, (res) => {
          res.resume();
          resolve(false);
        });
        req.on("error", () => resolve(true));
      });
      assert.equal(refused, true, "the HTTP listener stopped accepting");
    } finally {
      ws.terminate();
      for (const client of wss.clients) client.terminate();
      await new Promise<void>((resolve) => server.close(() => resolve()));
    }
  });

  test("a CONNECTING socket is terminated rather than closed with an invalid state", () => {
    const h = makeHarness();
    h.sockets[1].readyState = 0;
    h.signals.get("SIGTERM")!();
    assert.deepEqual(h.sockets[0].closes, [
      { code: WS_RESTART_CLOSE_CODE, reason: WS_RESTART_REASON },
    ]);
    assert.deepEqual(h.sockets[1].closes, []);
    assert.equal(h.sockets[1].terms, 1);
  });
});
