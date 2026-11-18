import * as assert from "node:assert/strict";
import * as fs from "node:fs";
import * as net from "node:net";
import * as os from "node:os";
import * as path from "node:path";
import { after, describe, test } from "node:test";
import {
  daemonSocketStatus,
  type DaemonSocketLevel,
  type DaemonSocketObservation,
} from "./daemonStatus.js";
import {
  daemonMetaDirs,
  discoverDaemons,
  probeDaemonSocket,
} from "./daemon.js";
import {
  fixedSocketPath,
  isWindows,
  resolveDaemonConnectPath,
} from "./platform.js";

const LEVELS: DaemonSocketLevel[] = ["active", "degraded", "idle"];

function observation(
  overrides: Partial<DaemonSocketObservation> = {},
): DaemonSocketObservation {
  return {
    socketPath: "/run/user/1000/kervan.sock",
    socketFilePresent: false,
    socketAnswers: false,
    liveDaemons: 0,
    ...overrides,
  };
}

// ── temp socket helpers (real net.Server round-trips, no mocks) ──

const tempDirs: string[] = [];

after(() => {
  for (const dir of tempDirs.splice(0)) {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

function makeTempDir(): string {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "kervan-doctor-socket-"));
  tempDirs.push(dir);
  return dir;
}

/** Start a real listening unix socket; resolve the server + socket path. */
async function listenOn(socketPath: string): Promise<net.Server> {
  const server = net.createServer((socket) => socket.resume());
  await new Promise<void>((resolve, reject) => {
    server.once("error", reject);
    server.listen(socketPath, resolve);
  });
  if (process.platform !== "win32") fs.chmodSync(socketPath, 0o600);
  return server;
}

async function closeServer(server: net.Server): Promise<void> {
  await new Promise<void>((resolve) => server.close(() => resolve()));
}

/** Run `fn` with each env var set to its value (or unset), restoring after. */
async function withEnvVars<T>(
  vars: Record<string, string | undefined>,
  fn: () => Promise<T>,
): Promise<T> {
  const originals = new Map<string, string | undefined>();
  for (const [key, value] of Object.entries(vars)) {
    originals.set(key, process.env[key]);
    if (value === undefined) delete process.env[key];
    else process.env[key] = value;
  }
  try {
    return await fn();
  } finally {
    for (const [key, value] of originals) {
      if (value === undefined) delete process.env[key];
      else process.env[key] = value;
    }
  }
}

/**
 * Run `fn` with both socket roots pinned at `dir`: `KERVAN_SOCKET_DIR` (the
 * discovery/meta dir) and — on Linux — `XDG_RUNTIME_DIR`, where the fixed
 * rendezvous socket is rooted *regardless* of the override (mirroring Rust
 * `paths.rs::fixed_socket_path`). Pinning both keeps a test off the host's
 * real runtime dir, which may well hold a live daemon.
 */
async function withSocketDir<T>(dir: string, fn: () => Promise<T>): Promise<T> {
  return withEnvVars(
    {
      KERVAN_SOCKET_DIR: dir,
      ...(process.platform === "linux" ? { XDG_RUNTIME_DIR: dir } : {}),
    },
    fn,
  );
}

function writeMeta(
  dir: string,
  fileName: string,
  meta: { pid: number; socket: string },
): void {
  fs.writeFileSync(
    path.join(dir, fileName),
    JSON.stringify({
      pid: meta.pid,
      cwd: "/w",
      session_id: "s",
      socket: meta.socket,
      started_at: new Date().toISOString(),
    }),
  );
}

describe("daemonStatus: doctor Daemon Socket verdict (#320)", () => {
  test("answering socket + registry hit → active with the measured count", () => {
    const status = daemonSocketStatus(
      observation({ socketAnswers: true, liveDaemons: 2 }),
    );
    assert.equal(status.level, "active");
    assert.equal(status.mark, "✓");
    assert.equal(
      status.text,
      "Active (socket answering; 2 live daemon(s) discovered)",
    );
  });

  test("answering socket + empty registry → active, honest about the registry", () => {
    const status = daemonSocketStatus(
      observation({ socketAnswers: true, liveDaemons: 0 }),
    );
    assert.equal(status.level, "active");
    assert.equal(
      status.text,
      "Active (socket answering; registry empty — rendezvous may live under KERVAN_SOCKET_DIR)",
    );
    // The exact contradiction from the issue: green plus a zero daemon count.
    assert.doesNotMatch(status.text, /found 0/);
  });

  test("socket file present + failed connect + empty registry → degraded, with the path", () => {
    const status = daemonSocketStatus(
      observation({
        socketPath: "/run/user/1000/kervan.sock",
        socketFilePresent: true,
        socketAnswers: false,
        liveDaemons: 0,
      }),
    );
    assert.equal(status.level, "degraded");
    assert.equal(status.mark, "⚠");
    assert.equal(
      status.text,
      "Degraded — stale socket file at /run/user/1000/kervan.sock, no daemon answering",
    );
    assert.doesNotMatch(status.text, /Active/);
  });

  test("nothing present and nothing live → idle with the auto-start hint", () => {
    const status = daemonSocketStatus(observation({ socketPath: null }));
    assert.equal(status.level, "idle");
    assert.equal(status.mark, "○");
    assert.equal(status.text, "Idle (will auto-start when needed)");
  });

  test("registry hit without a socket answer → active, but never claims the socket answered", () => {
    const status = daemonSocketStatus(
      observation({
        socketPath: "/run/user/1000/kervan.sock",
        liveDaemons: 1,
      }),
    );
    assert.equal(status.level, "active");
    assert.equal(
      status.text,
      "Active (1 live daemon(s) discovered; fixed socket at /run/user/1000/kervan.sock not answering)",
    );
    assert.doesNotMatch(status.text, /socket answering/);
  });

  test("regression pin: 'Active' is never printed next to a zero count", () => {
    for (const socketAnswers of [true, false]) {
      for (const socketFilePresent of [true, false]) {
        const status = daemonSocketStatus(
          observation({ socketAnswers, socketFilePresent, liveDaemons: 0 }),
        );
        assert.doesNotMatch(
          status.text,
          /found 0/,
          `answering=${socketAnswers} file=${socketFilePresent} must not print "found 0"`,
        );
        assert.doesNotMatch(status.text, /0 running daemon/);
        assert.ok(
          LEVELS.includes(status.level),
          "level must stay in the declared union",
        );
      }
    }
  });

  test("nonsense counts are clamped, never invented as liveness", () => {
    for (const bogus of [-3, Number.NaN, Number.POSITIVE_INFINITY]) {
      const status = daemonSocketStatus(
        observation({ socketAnswers: false, liveDaemons: bogus }),
      );
      assert.notEqual(status.level, "active", `count ${bogus} is not liveness`);
    }
    // A nonsense count next to an answering socket still clamps to "registry
    // empty" rather than naming a fabricated number.
    const clamped = daemonSocketStatus(
      observation({ socketAnswers: true, liveDaemons: Number.NaN }),
    );
    assert.equal(
      clamped.text,
      "Active (socket answering; registry empty — rendezvous may live under KERVAN_SOCKET_DIR)",
    );
  });
});

describe("probeDaemonSocket: real socket round-trips (#320)", () => {
  test("a socket that answers is never reported stale or idle", async () => {
    if (isWindows()) return; // unix domain socket round-trip
    const dir = makeTempDir();
    const socketPath = path.join(dir, "kervan.sock");
    const server = await listenOn(socketPath);
    try {
      await withSocketDir(dir, async () => {
        const observed = await probeDaemonSocket(dir, {
          discoveryDir: dir,
        });
        assert.equal(observed.socketAnswers, true);
        assert.equal(observed.socketFilePresent, true);

        const status = daemonSocketStatus(observed);
        assert.equal(status.level, "active", "an answering socket is live");
        assert.doesNotMatch(status.text, /stale/);
        assert.doesNotMatch(status.text, /Idle/);
        assert.doesNotMatch(status.text, /Degraded/);
      });
    } finally {
      await closeServer(server);
    }
  });

  test("stale socket file + refused connect is NOT active", async () => {
    if (isWindows()) return;
    const dir = makeTempDir();
    const socketPath = path.join(dir, "kervan.sock");
    // A real listener first, then a plain file left at the same path: exactly
    // the "daemon died without unlinking" shape from the issue.
    const server = await listenOn(socketPath);
    await closeServer(server);
    fs.rmSync(socketPath, { force: true });
    fs.writeFileSync(socketPath, "");

    await withSocketDir(dir, async () => {
      const observed = await probeDaemonSocket(dir, { discoveryDir: dir });
      assert.equal(observed.socketAnswers, false, "a file is not a daemon");
      assert.equal(observed.socketFilePresent, true);

      const status = daemonSocketStatus(observed);
      assert.equal(status.level, "degraded");
      assert.notEqual(status.level, "active");
      assert.match(status.text, /stale socket file/);
      assert.ok(
        status.text.includes(socketPath),
        `degraded hint must carry the socket path, got: ${status.text}`,
      );
    });
  });

  test("fixed socket answers + discovery empty → honest wording, never 'Active … found 0'", async () => {
    if (isWindows()) return;
    const dir = makeTempDir();
    const emptyRegistry = makeTempDir();
    const socketPath = path.join(dir, "kervan.sock");
    const server = await listenOn(socketPath);
    try {
      await withSocketDir(dir, async () => {
        const observed = await probeDaemonSocket(dir, {
          discoveryDir: emptyRegistry,
        });
        assert.equal(observed.liveDaemons, 0, "registry really is empty");
        assert.equal(observed.socketAnswers, true);

        const status = daemonSocketStatus(observed);
        assert.equal(status.level, "active");
        assert.doesNotMatch(status.text, /found 0/);
        assert.match(status.text, /registry empty/);
      });
    } finally {
      await closeServer(server);
    }
  });

  test("KERVAN_SOCKET_DIR → discovery scans the override dir AND the fixed socket dir (AC3)", async () => {
    if (process.platform !== "linux") return; // XDG-rooted fixed socket
    const xdgDir = makeTempDir();
    const overrideDir = makeTempDir();
    const socketPath = path.join(xdgDir, "kervan.sock");
    const server = await listenOn(socketPath);
    try {
      // What the Rust daemon actually does: binds the fixed socket in
      // $XDG_RUNTIME_DIR (the override does not move it) and drops its meta
      // next to it.
      writeMeta(xdgDir, "kervan.json", {
        pid: process.pid,
        socket: socketPath,
      });

      await withEnvVars(
        { KERVAN_SOCKET_DIR: overrideDir, XDG_RUNTIME_DIR: xdgDir },
        async () => {
          assert.equal(
            fixedSocketPath(),
            socketPath,
            "the fixed rendezvous stays $XDG_RUNTIME_DIR-rooted under the override",
          );
          assert.deepEqual(
            daemonMetaDirs(),
            [overrideDir, xdgDir],
            "discovery must scan both roots — the override dir and the fixed socket's dir",
          );

          const discovered = discoverDaemons();
          assert.equal(discovered.length, 1, "the live daemon is found");
          assert.equal(discovered[0].socket, socketPath);
        },
      );
    } finally {
      await closeServer(server);
    }
  });

  test("regression: empty KERVAN_SOCKET_DIR + live daemon on the XDG socket → Active, never Idle", async () => {
    if (process.platform !== "linux") return; // XDG-rooted fixed socket
    const xdgDir = makeTempDir();
    const emptyOverride = makeTempDir(); // the override points at an empty dir
    const socketPath = path.join(xdgDir, "kervan.sock");
    const server = await listenOn(socketPath);
    try {
      writeMeta(xdgDir, "kervan.json", {
        pid: process.pid,
        socket: socketPath,
      });

      await withEnvVars(
        { KERVAN_SOCKET_DIR: emptyOverride, XDG_RUNTIME_DIR: xdgDir },
        async () => {
          assert.equal(
            resolveDaemonConnectPath("/some/cwd"),
            socketPath,
            "clients must still dial the socket the daemon bound",
          );

          const observed = await probeDaemonSocket("/some/cwd");
          assert.equal(observed.socketAnswers, true);
          assert.equal(
            observed.liveDaemons,
            1,
            "the override must not blind discovery to the fixed socket's dir",
          );

          const status = daemonSocketStatus(observed);
          assert.equal(
            status.level,
            "active",
            "a live, answering daemon must never be reported Idle",
          );
          assert.equal(
            status.text,
            "Active (socket answering; 1 live daemon(s) discovered)",
          );
        },
      );
    } finally {
      await closeServer(server);
    }
  });

  test("no socket file and no discovery → idle", async () => {
    if (isWindows()) return;
    const dir = makeTempDir();
    await withSocketDir(dir, async () => {
      const observed = await probeDaemonSocket(dir, { discoveryDir: dir });
      assert.equal(observed.socketAnswers, false);
      assert.equal(observed.socketFilePresent, false);
      assert.equal(observed.liveDaemons, 0);
      assert.equal(daemonSocketStatus(observed).level, "idle");
    });
  });
});
