import { strict as assert } from "node:assert";
import { randomUUID } from "node:crypto";
import { chmodSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import * as net from "node:net";
import * as os from "node:os";
import * as path from "node:path";
import test from "node:test";
import {
  fixedSocketRelocationUnavailable,
  unixSocketTest,
  withSocketRoots,
} from "./socketTestSupport.js";
import { probeSocketAnswer } from "./platform.js";
import {
  DaemonConnector,
  discoverDaemons,
  validateDaemonMeta,
  type DaemonInfo,
} from "./daemon.js";

unixSocketTest(
  "DaemonConnector uses its configured session tag by default",
  async () => {
    const tempDir = mkdtempSync(path.join(os.tmpdir(), "kervan-daemon-test-"));
    const socketPath = path.join(tempDir, "daemon.sock");
    let initializeParams: Record<string, unknown> | undefined;
    const server = net.createServer((socket) => {
      let buffer = "";
      socket.on("data", (chunk) => {
        buffer += chunk.toString();
        const newline = buffer.indexOf("\n");
        if (newline === -1) return;
        const request = JSON.parse(buffer.slice(0, newline));
        initializeParams = request.params;
        socket.write(
          JSON.stringify({
            jsonrpc: "2.0",
            id: request.id,
            result: { session_id: "telegram" },
          }) + "\n",
        );
      });
    });

    try {
      await new Promise<void>((resolve) => server.listen(socketPath, resolve));
      const connector = new DaemonConnector({ sessionTag: "telegram" });
      const info: DaemonInfo = {
        pid: process.pid,
        cwd: process.cwd(),
        session_id: "telegram",
        socket: socketPath,
        started_at: new Date().toISOString(),
      };
      const client = await connector.connect(info);

      assert.equal(initializeParams?.shared_session_id, "telegram");
      assert.equal(connector.lastConnectAt instanceof Date, true);
      await client.disconnect();
    } finally {
      await new Promise<void>((resolve) => server.close(() => resolve()));
      rmSync(tempDir, { recursive: true, force: true });
    }
  },
);

unixSocketTest(
  "DaemonConnector applies initParamsOverride and exposes the effective params",
  async () => {
    const tempDir = mkdtempSync(path.join(os.tmpdir(), "kervan-daemon-test-"));
    const socketPath = path.join(tempDir, "daemon.sock");
    let initializeParams: Record<string, unknown> | undefined;
    const server = net.createServer((socket) => {
      let buffer = "";
      socket.on("data", (chunk) => {
        buffer += chunk.toString();
        const newline = buffer.indexOf("\n");
        if (newline === -1) return;
        const request = JSON.parse(buffer.slice(0, newline));
        initializeParams = request.params;
        socket.write(
          JSON.stringify({
            jsonrpc: "2.0",
            id: request.id,
            result: { session_id: "overridden", client_id: 7, resumed: true },
          }) + "\n",
        );
      });
    });

    try {
      await new Promise<void>((resolve) => server.listen(socketPath, resolve));
      const connector = new DaemonConnector({
        sessionTag: "telegram",
        initParamsOverride: (params) => ({
          ...params,
          cwd: "/overridden/cwd",
          shared_session_id: "overridden",
        }),
      });
      const info: DaemonInfo = {
        pid: process.pid,
        cwd: process.cwd(),
        session_id: "telegram",
        socket: socketPath,
        started_at: new Date().toISOString(),
      };
      const client = await connector.connect(info, "telegram");

      assert.equal(initializeParams?.cwd, "/overridden/cwd");
      assert.equal(initializeParams?.shared_session_id, "overridden");
      assert.deepEqual(connector.lastInitParams, initializeParams);
      assert.equal(connector.lastInitResult.resumed, true);
      assert.equal(connector.lastClientId, 7);
      await client.disconnect();
    } finally {
      await new Promise<void>((resolve) => server.close(() => resolve()));
      rmSync(tempDir, { recursive: true, force: true });
    }
  },
);

unixSocketTest(
  "DaemonConnector defaults to home session tag when omitted",
  async () => {
    const tempDir = mkdtempSync(path.join(os.tmpdir(), "kervan-daemon-test-"));
    const socketPath = path.join(tempDir, "daemon.sock");
    let initializeParams: Record<string, unknown> | undefined;
    const server = net.createServer((socket) => {
      let buffer = "";
      socket.on("data", (chunk) => {
        buffer += chunk.toString();
        const newline = buffer.indexOf("\n");
        if (newline === -1) return;
        const request = JSON.parse(buffer.slice(0, newline));
        initializeParams = request.params;
        socket.write(
          JSON.stringify({
            jsonrpc: "2.0",
            id: request.id,
            result: { session_id: "home" },
          }) + "\n",
        );
      });
    });

    try {
      await new Promise<void>((resolve) => server.listen(socketPath, resolve));
      const connector = new DaemonConnector();
      const info: DaemonInfo = {
        pid: process.pid,
        cwd: process.cwd(),
        session_id: "home",
        socket: socketPath,
        started_at: new Date().toISOString(),
      };
      const client = await connector.connect(info);

      assert.equal(initializeParams?.shared_session_id, "home");
      await client.disconnect();
    } finally {
      await new Promise<void>((resolve) => server.close(() => resolve()));
      rmSync(tempDir, { recursive: true, force: true });
    }
  },
);

// ═══════════════════════════════════════════════════════════════
// Discovery across transports (Faz 2: win32 named pipes)
// ═══════════════════════════════════════════════════════════════

const PLATFORM_KEY = Symbol.for("kervan-platform-stub");
type PlatformTarget = NodeJS.Process & { [PLATFORM_KEY]?: string };

function stubPlatform(value: string): void {
  const target = process as PlatformTarget;
  target[PLATFORM_KEY] = target[PLATFORM_KEY] ?? process.platform;
  Object.defineProperty(process, "platform", { value, configurable: true });
}

function restorePlatform(): void {
  const target = process as PlatformTarget;
  if (target[PLATFORM_KEY] !== undefined) {
    Object.defineProperty(process, "platform", {
      value: target[PLATFORM_KEY],
      configurable: true,
    });
  }
}

function writeMeta(tempDir: string, fileName: string, meta: DaemonInfo): void {
  writeFileSync(path.join(tempDir, fileName), JSON.stringify(meta));
}

test("discoverDaemons: POSIX regression — meta.socket must exist on disk", () => {
  if (process.platform === "win32") return;
  const tempDir = mkdtempSync(path.join(os.tmpdir(), "kervan-discover-"));
  try {
    writeMeta(tempDir, "a.json", {
      pid: process.pid,
      cwd: "/w",
      session_id: "s",
      socket: path.join(tempDir, "missing.sock"), // does NOT exist
      started_at: new Date().toISOString(),
    });
    assert.deepEqual(
      discoverDaemons(tempDir),
      [],
      "stale meta.socket must be skipped on POSIX",
    );
  } finally {
    restorePlatform();
    rmSync(tempDir, { recursive: true, force: true });
  }
});

test("discoverDaemons: win32 skips the existsSync probe (pipes cannot be stat'ed)", () => {
  const tempDir = mkdtempSync(path.join(os.tmpdir(), "kervan-discover-"));
  try {
    stubPlatform("win32");
    writeMeta(tempDir, "pipe.json", {
      pid: process.pid, // alive
      cwd: "C:\\w",
      session_id: "s",
      socket: "\\\\.\\pipe\\kervan-kervan.sock", // not a stat-able file
      started_at: new Date().toISOString(),
    });
    writeMeta(tempDir, "dead.json", {
      pid: 999_999_999, // dead
      cwd: "C:\\w",
      session_id: "s",
      socket: "\\\\.\\pipe\\kervan-dead.sock",
      started_at: new Date().toISOString(),
    });
    const found = discoverDaemons(tempDir);
    assert.equal(found.length, 1, "liveness only — no filesystem probe");
    assert.equal(found[0].socket, "\\\\.\\pipe\\kervan-kervan.sock");
  } finally {
    restorePlatform();
    rmSync(tempDir, { recursive: true, force: true });
  }
});

test("probeDaemonSocket: returns observation with socketAnswers=false when no daemon listens", async (t) => {
  // The probe dials ambient paths - the fixed rendezvous socket and the
  // per-cwd fallback - so pin both into a temp dir or a live daemon on this
  // host answers. win32 has no seam: it dials the machine-global pipe, so the
  // case reports that as its skip reason instead of reading the host.
  const unavailable = fixedSocketRelocationUnavailable();
  if (unavailable) return t.skip(unavailable);
  const tempDir = mkdtempSync(path.join(os.tmpdir(), "kervan-probe-"));
  try {
    await withSocketRoots(tempDir, async () => {
      const { probeDaemonSocket } = await import("./daemon.js");
      const obs = await probeDaemonSocket(tempDir, {
        probeTimeoutMs: 50,
        discoveryDir: tempDir,
      });
      assert.equal(obs.socketAnswers, false);
      assert.equal(obs.liveDaemons, 0);
    });
  } finally {
    rmSync(tempDir, { recursive: true, force: true });
  }
});

// The win32 case above cannot pin the pipe, so cover the mechanism itself: an
// endpoint nobody listens on must never be reported as answering. The name is
// random, so neither transport can have something bound to it.
test("probeSocketAnswer: an endpoint nobody listens on is never claimed live", async () => {
  const endpoint = `kervan-none-${randomUUID()}.sock`;
  assert.equal(await probeSocketAnswer(endpoint, 50), false);
});

// ── #463: rendezvous metadata is validated, never cast-and-trusted ──

test("validateDaemonMeta accepts a well-formed meta record", () => {
  const meta = validateDaemonMeta({
    pid: 1234,
    cwd: "/w",
    session_id: "s",
    socket: "/run/kervan/kervan.sock",
    started_at: new Date().toISOString(),
  });
  assert.ok(meta);
  assert.equal(meta.pid, 1234);
  assert.equal(meta.socket, "/run/kervan/kervan.sock");
});

test("validateDaemonMeta rejects malformed records", () => {
  const base = {
    pid: 1234,
    cwd: "/w",
    session_id: "s",
    socket: "/run/kervan/kervan.sock",
    started_at: new Date().toISOString(),
  };
  const cases: Array<[string, unknown]> = [
    ["null", null],
    ["non-object", "meta"],
    ["fractional pid", { ...base, pid: 1.5 }],
    ["zero pid", { ...base, pid: 0 }],
    ["negative pid", { ...base, pid: -3 }],
    ["string pid", { ...base, pid: "1234" }],
    ["missing cwd", { ...base, cwd: undefined }],
    ["missing session_id", { ...base, session_id: undefined }],
    ["missing socket", { ...base, socket: undefined }],
    ["relative socket path", { ...base, socket: "relative/kervan.sock" }],
    ["missing started_at", { ...base, started_at: undefined }],
    ["unparseable started_at", { ...base, started_at: "not-a-date" }],
  ];
  for (const [label, value] of cases) {
    assert.equal(
      validateDaemonMeta(value),
      null,
      `meta must be rejected: ${label}`,
    );
  }
});

test("validateDaemonMeta accepts win32 pipe paths as absolute", () => {
  const original = process.platform;
  Object.defineProperty(process, "platform", { value: "win32" });
  try {
    const meta = validateDaemonMeta({
      pid: 1234,
      cwd: "C:\w",
      session_id: "s",
      socket: "\\.\pipe\kervan-kervan.sock",
      started_at: new Date().toISOString(),
    });
    assert.ok(meta, "pipe paths are absolute under the win32 flavor");
  } finally {
    Object.defineProperty(process, "platform", { value: original });
  }
});

unixSocketTest(
  "discoverDaemons: POSIX refuses a socket endpoint that is not a socket",
  () => {
    if (process.platform === "win32") return;
    const tempDir = mkdtempSync(path.join(os.tmpdir(), "kervan-discover-"));
    try {
      // A regular file standing in for the socket: a redirected rendezvous
      // must never be dialed (#463).
      const fake = path.join(tempDir, "kervan.sock");
      writeFileSync(fake, "not a socket");
      writeMeta(tempDir, "a.json", {
        pid: process.pid,
        cwd: "/w",
        session_id: "s",
        socket: fake,
        started_at: new Date().toISOString(),
      });
      assert.deepEqual(
        discoverDaemons(tempDir),
        [],
        "a non-socket endpoint must be rejected",
      );
    } finally {
      restorePlatform();
      rmSync(tempDir, { recursive: true, force: true });
    }
  },
);

unixSocketTest(
  "discoverDaemons: POSIX refuses a socket with group/other access bits",
  async () => {
    if (process.platform === "win32") return;
    const tempDir = mkdtempSync(path.join(os.tmpdir(), "kervan-discover-"));
    const socketPath = path.join(tempDir, "kervan.sock");
    const server = net.createServer(() => {});
    await new Promise<void>((resolve) => server.listen(socketPath, resolve));
    chmodSync(socketPath, 0o600);
    try {
      writeMeta(tempDir, "a.json", {
        pid: process.pid,
        cwd: "/w",
        session_id: "s",
        socket: socketPath,
        started_at: new Date().toISOString(),
      });
      // The daemon creates the socket 0600: discovery must find it.
      assert.equal(discoverDaemons(tempDir).length, 1);
      // Widen it to 0644: a shared-rendezvous tamper marker — refused.
      chmodSync(socketPath, 0o644);
      assert.deepEqual(
        discoverDaemons(tempDir),
        [],
        "group/other-accessible sockets must be rejected",
      );
    } finally {
      await new Promise<void>((resolve) => server.close(() => resolve()));
      restorePlatform();
      rmSync(tempDir, { recursive: true, force: true });
    }
  },
);

unixSocketTest(
  "DaemonConnector.connect times out hung initialize and disconnects the socket (#752)",
  async () => {
    const tempDir = mkdtempSync(path.join(os.tmpdir(), "kervan-daemon-test-"));
    const socketPath = path.join(tempDir, "daemon.sock");
    let serverSocketClosed = false;
    const server = net.createServer((socket) => {
      socket.resume();
      socket.on("close", () => {
        serverSocketClosed = true;
      });
      // Intentionally never respond to initialize.
    });

    try {
      await new Promise<void>((resolve) => server.listen(socketPath, resolve));
      const connector = new DaemonConnector({ initTimeoutMs: 50 });
      const info: DaemonInfo = {
        pid: process.pid,
        cwd: tempDir,
        session_id: "s1",
        socket: socketPath,
        started_at: new Date().toISOString(),
      };
      await assert.rejects(
        connector.connect(info),
        /Request initialize .* timed out after 50ms/,
      );
      await new Promise((r) => setTimeout(r, 30));
      assert.equal(
        serverSocketClosed,
        true,
        "uninitialized socket must be disconnected on timeout",
      );
    } finally {
      await new Promise<void>((resolve) => server.close(() => resolve()));
      rmSync(tempDir, { recursive: true, force: true });
    }
  },
);

// ── #1506: discoverAndConnect must attempt the fixed rendezvous ──
// On win32 there is no stat-able fixed socket file (pipes cannot be
// stat'ed), so the fixed rendezvous is the well-known named pipe
// `resolveDaemonConnectPath()` returns — the daemon always binds it
// there. Gating the attempt on `resolveFixedSocket()` (null on win32)
// meant a daemon whose meta JSON was absent or under another temp root
// was never dialed. The connect/discover seams are stubbed, so the
// cases are hermetic on every host: no real pipe, meta dir, or daemon.

function stubConnectorSeams(connector: DaemonConnector): {
  attemptedSockets: string[];
  discoverCalls: number[];
  setDiscover: (daemons: DaemonInfo[]) => void;
} {
  const attemptedSockets: string[] = [];
  const discoverCalls: number[] = [];
  const seams = connector as unknown as {
    connect: (info: DaemonInfo) => Promise<unknown>;
    discover: () => DaemonInfo[];
    lastClientIdValue: number | null;
  };
  seams.connect = async (info: DaemonInfo) => {
    attemptedSockets.push(info.socket);
    seams.lastClientIdValue = 42;
    return { fakeClient: true };
  };
  seams.discover = () => {
    discoverCalls.push(attemptedSockets.length);
    return [];
  };
  return {
    attemptedSockets,
    discoverCalls,
    setDiscover: (daemons) => {
      seams.discover = () => {
        discoverCalls.push(attemptedSockets.length);
        return daemons;
      };
    },
  };
}

test("discoverAndConnect: win32 attempts the fixed named pipe when discovery finds nothing (#1506)", async () => {
  stubPlatform("win32");
  try {
    const connector = new DaemonConnector();
    const { attemptedSockets } = stubConnectorSeams(connector);
    const result = await connector.discoverAndConnect(1_000, 1);
    assert.deepEqual(attemptedSockets, ["\\\\.\\pipe\\kervan-kervan.sock"]);
    assert.equal(result.info.socket, "\\\\.\\pipe\\kervan-kervan.sock");
    assert.equal(result.clientId, 42);
  } finally {
    restorePlatform();
  }
});

test("discoverAndConnect: win32 absent pipe reads as 'not found', not a connect error (#1506)", async () => {
  stubPlatform("win32");
  try {
    const connector = new DaemonConnector();
    const { attemptedSockets, discoverCalls } = stubConnectorSeams(connector);
    const seams = connector as unknown as {
      connect: (info: DaemonInfo) => Promise<unknown>;
    };
    seams.connect = async (info: DaemonInfo) => {
      attemptedSockets.push(info.socket);
      throw Object.assign(new Error("connect ECONNREFUSED"), {
        code: "ECONNREFUSED",
      });
    };
    await assert.rejects(
      connector.discoverAndConnect(25, 1),
      /No Kervan daemon found after 0\.025s\. Start one with: kervan\.$/,
      "an absent pipe must fall through to the plain not-found timeout, with no stale 'Last error' tail",
    );
    assert.ok(attemptedSockets.length >= 1, "the fixed pipe was attempted");
    assert.ok(
      attemptedSockets.every(
        (socket) => socket === "\\\\.\\pipe\\kervan-kervan.sock",
      ),
    );
    // An absent fixed pipe must fall through to the discovery pass on the
    // same iteration (and sleep before retrying) — not `continue` past
    // both, which would busy-loop and never reach a discoverable daemon.
    assert.equal(
      discoverCalls.length,
      attemptedSockets.length,
      "discovery runs once per failed fixed-pipe attempt",
    );
    assert.deepEqual(
      discoverCalls.slice(0, attemptedSockets.length),
      [...attemptedSockets.keys()].map((i) => i + 1),
    );
  } finally {
    restorePlatform();
  }
});

test("discoverAndConnect: win32 falls back to discovery when the fixed pipe is absent (#1506)", async () => {
  stubPlatform("win32");
  try {
    const connector = new DaemonConnector();
    const { attemptedSockets, setDiscover } = stubConnectorSeams(connector);
    const discovered: DaemonInfo = {
      pid: 7,
      cwd: process.cwd(),
      session_id: "s1",
      socket: "\\\\.\\pipe\\kervan-discovered.sock",
      started_at: new Date().toISOString(),
    };
    setDiscover([discovered]);
    const seams = connector as unknown as {
      connect: (info: DaemonInfo) => Promise<unknown>;
      lastClientIdValue: number | null;
    };
    seams.connect = async (info: DaemonInfo) => {
      attemptedSockets.push(info.socket);
      if (info.socket === discovered.socket) {
        seams.lastClientIdValue = 42;
        return { fakeClient: true };
      }
      throw Object.assign(new Error("connect ECONNREFUSED"), {
        code: "ECONNREFUSED",
      });
    };
    const result = await connector.discoverAndConnect(1_000, 1);
    assert.deepEqual(attemptedSockets, [
      "\\\\.\\pipe\\kervan-kervan.sock",
      discovered.socket,
    ]);
    assert.equal(result.info.socket, discovered.socket);
    assert.equal(result.clientId, 42);
  } finally {
    restorePlatform();
  }
});

test("discoverAndConnect: POSIX still gates the fixed rendezvous on the socket file existing (#1506)", async () => {
  if (process.platform === "win32") return;
  const tempDir = mkdtempSync(path.join(os.tmpdir(), "kervan-discover-"));
  const originalXdg = process.env.XDG_RUNTIME_DIR;
  try {
    stubPlatform("linux");
    process.env.XDG_RUNTIME_DIR = tempDir;
    const connector = new DaemonConnector();
    const { attemptedSockets } = stubConnectorSeams(connector);
    const fixedPath = path.join(tempDir, "kervan.sock");

    // No socket file yet: the fixed rendezvous is not dialed (the stale-
    // socket guard), so an empty discovery times out without a connect.
    await assert.rejects(
      connector.discoverAndConnect(25, 1),
      /No Kervan daemon found/,
    );
    assert.deepEqual(attemptedSockets, []);

    // Socket file present: the fixed rendezvous is attempted first.
    writeFileSync(fixedPath, "");
    const result = await connector.discoverAndConnect(1_000, 1);
    assert.deepEqual(attemptedSockets, [fixedPath]);
    assert.equal(result.info.socket, fixedPath);
  } finally {
    restorePlatform();
    if (originalXdg === undefined) delete process.env.XDG_RUNTIME_DIR;
    else process.env.XDG_RUNTIME_DIR = originalXdg;
    rmSync(tempDir, { recursive: true, force: true });
  }
});

unixSocketTest(
  "DaemonConnector.connect disconnects the socket when initialize returns an error (#752)",
  async () => {
    const tempDir = mkdtempSync(path.join(os.tmpdir(), "kervan-daemon-test-"));
    const socketPath = path.join(tempDir, "daemon.sock");
    let serverSocketClosed = false;
    const server = net.createServer((socket) => {
      socket.on("close", () => {
        serverSocketClosed = true;
      });
      let buffer = "";
      socket.on("data", (chunk) => {
        buffer += chunk.toString();
        const newline = buffer.indexOf("\n");
        if (newline === -1) return;
        const request = JSON.parse(buffer.slice(0, newline));
        socket.write(
          JSON.stringify({
            jsonrpc: "2.0",
            id: request.id,
            error: { code: -32000, message: "init rejected" },
          }) + "\n",
        );
      });
    });

    try {
      await new Promise<void>((resolve) => server.listen(socketPath, resolve));
      const connector = new DaemonConnector({ initTimeoutMs: 500 });
      const info: DaemonInfo = {
        pid: process.pid,
        cwd: tempDir,
        session_id: "s1",
        socket: socketPath,
        started_at: new Date().toISOString(),
      };
      await assert.rejects(connector.connect(info), /init rejected/);
      await new Promise((r) => setTimeout(r, 30));
      assert.equal(
        serverSocketClosed,
        true,
        "uninitialized socket must be disconnected on error",
      );
    } finally {
      await new Promise<void>((resolve) => server.close(() => resolve()));
      rmSync(tempDir, { recursive: true, force: true });
    }
  },
);
