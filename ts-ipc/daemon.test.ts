import { strict as assert } from "node:assert";
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import * as net from "node:net";
import * as os from "node:os";
import * as path from "node:path";
import test from "node:test";
import { unixSocketTest } from "./socketTestSupport.js";
import { DaemonConnector, discoverDaemons, type DaemonInfo } from "./daemon.js";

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

test("probeDaemonSocket: returns observation with socketAnswers=false when no daemon listens", async () => {
  const tempDir = mkdtempSync(path.join(os.tmpdir(), "kervan-probe-"));
  const origRuntime = process.env.XDG_RUNTIME_DIR;
  process.env.XDG_RUNTIME_DIR = tempDir;
  try {
    const { probeDaemonSocket } = await import("./daemon.js");
    const obs = await probeDaemonSocket(tempDir, {
      probeTimeoutMs: 50,
      discoveryDir: tempDir,
    });
    assert.equal(obs.socketAnswers, false);
    assert.equal(obs.liveDaemons, 0);
  } finally {
    if (origRuntime === undefined) delete process.env.XDG_RUNTIME_DIR;
    else process.env.XDG_RUNTIME_DIR = origRuntime;
    rmSync(tempDir, { recursive: true, force: true });
  }
});
