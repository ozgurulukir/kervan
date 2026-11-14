import * as assert from "node:assert/strict";
import * as fs from "node:fs";
import * as net from "node:net";
import * as os from "node:os";
import * as path from "node:path";
import { describe, test } from "node:test";
import {
  connectUntilClosed,
  cwdHashSocketName,
  fixedSocketPath,
  fsProbeSupported,
  getSocketDir,
  isDaemonAbsentError,
  isWindows,
  pipeSuffix,
  resolveConnectPath,
  resolveDaemonConnectPath,
  toConnectPath,
} from "./platform.js";
import { IpcClient } from "./client.js";

// ── process.platform stub seam ──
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

const FIXTURE_PATH = path.join(import.meta.dirname, "test-vectors.json");
interface Vector {
  name: string;
  pipe: string;
}
interface Fixture {
  vectors: Vector[];
}

describe("platform: shared pipe-name fixture parity", () => {
  test("win32 derivation matches ts-ipc/test-vectors.json (Rust-mirrored)", () => {
    const fixture: Fixture = JSON.parse(fs.readFileSync(FIXTURE_PATH, "utf-8"));
    assert.ok(fixture.vectors.length > 0, "fixture must carry vectors");
    stubPlatform("win32");
    try {
      for (const v of fixture.vectors) {
        assert.equal(pipeSuffix(v.name), `kervan-${v.name}`);
        assert.equal(resolveConnectPath(v.name), v.pipe);
        assert.equal(
          toConnectPath(
            `C:\\Users\\x\\AppData\\Local\\Temp\\kervan-sockets\\${v.name}`,
          ),
          v.pipe,
          "meta.socket-style paths map onto the pipe by file name",
        );
        assert.equal(toConnectPath(v.pipe), v.pipe, "pipe paths pass through");
      }
    } finally {
      restorePlatform();
    }
  });
});

describe("platform: POSIX derivation (byte-for-byte historical)", () => {
  test("socket dir is <temp>/kervan-sockets", () => {
    if (isWindows()) return; // POSIX-pinned suite
    assert.equal(getSocketDir(), path.join(os.tmpdir(), "kervan-sockets"));
  });

  test("resolveConnectPath joins the socket dir (no pipe on posix)", () => {
    if (isWindows()) return;
    assert.equal(pipeSuffix("kervan.sock"), null);
    assert.equal(
      resolveConnectPath("kervan.sock"),
      path.join(os.tmpdir(), "kervan-sockets", "kervan.sock"),
    );
    assert.equal(
      toConnectPath("/run/user/1000/kervan.sock"),
      "/run/user/1000/kervan.sock",
      "POSIX paths pass through untouched",
    );
  });

  test("cwdHashSocketName pins the kervan-cwd-<hash>.sock naming", () => {
    const name = cwdHashSocketName("/some/cwd");
    assert.match(name, /^kervan-cwd-[0-9a-f]{16}\.sock$/);
  });

  test("fixedSocketPath: XDG on linux, socket dir elsewhere, null on win32", () => {
    if (isWindows()) return;
    stubPlatform("win32");
    try {
      assert.equal(fixedSocketPath(), null, "win32 has no fixed socket file");
      assert.equal(fsProbeSupported(), false, "pipes cannot be stat'ed");
    } finally {
      restorePlatform();
    }
    const fixed = fixedSocketPath();
    if (process.platform === "linux") {
      const runtimeDir = process.env.XDG_RUNTIME_DIR;
      const expected =
        runtimeDir && fs.existsSync(runtimeDir)
          ? path.join(runtimeDir, "kervan.sock")
          : null;
      assert.equal(fixed, expected);
    } else {
      assert.equal(fixed, path.join(getSocketDir(), "kervan.sock"));
    }
    assert.equal(fsProbeSupported(), true);
  });
});

describe("platform: KERVAN_SOCKET_DIR override", () => {
  test("non-blank override wins on every platform; blank falls through", () => {
    const original = process.env.KERVAN_SOCKET_DIR;
    try {
      process.env.KERVAN_SOCKET_DIR = "/pinned/rendezvous";
      assert.equal(
        getSocketDir(),
        "/pinned/rendezvous",
        "KERVAN_SOCKET_DIR must win over the tmpdir default",
      );
      process.env.KERVAN_SOCKET_DIR = "   ";
      assert.equal(
        getSocketDir(),
        path.join(os.tmpdir(), "kervan-sockets"),
        "blank override must behave like unset",
      );
    } finally {
      if (original === undefined) delete process.env.KERVAN_SOCKET_DIR;
      else process.env.KERVAN_SOCKET_DIR = original;
    }
  });

  test("override pins the fixed rendezvous socket too (#320 AC3)", () => {
    if (isWindows()) return; // win32 has no stat-able fixed socket
    const original = process.env.KERVAN_SOCKET_DIR;
    try {
      process.env.KERVAN_SOCKET_DIR = "/pinned/rendezvous";
      assert.equal(
        fixedSocketPath(),
        "/pinned/rendezvous/kervan.sock",
        "rendezvous must live where discovery scans, even with XDG_RUNTIME_DIR set",
      );
      assert.equal(
        path.dirname(fixedSocketPath() ?? ""),
        getSocketDir(),
        "fixed socket dir and socket dir must be the same under the override",
      );
    } finally {
      if (original === undefined) delete process.env.KERVAN_SOCKET_DIR;
      else process.env.KERVAN_SOCKET_DIR = original;
    }
  });
});

describe("platform: resolveDaemonConnectPath (fixed-first, Rust-mirrored)", () => {
  test("win32 attempts the fixed pipe directly (absence surfaces from connect)", () => {
    stubPlatform("win32");
    try {
      assert.equal(
        resolveDaemonConnectPath("C:\\some\\cwd"),
        "\\\\.\\pipe\\kervan-kervan.sock",
        "daemon always binds the fixed socket on win32 — the client must dial it",
      );
    } finally {
      restorePlatform();
    }
  });

  test("posix: fixed socket file wins when present, cwd-hash fallback otherwise", () => {
    if (isWindows()) return;
    const tempDir = fs.mkdtempSync(path.join(os.tmpdir(), "kervan-resolve-"));
    const original = process.env.KERVAN_SOCKET_DIR;
    process.env.KERVAN_SOCKET_DIR = tempDir;
    try {
      const fixed = path.join(tempDir, "kervan.sock");
      assert.equal(
        resolveDaemonConnectPath("/some/cwd"),
        path.join(tempDir, cwdHashSocketName("/some/cwd")),
        "no fixed socket file yet → per-cwd fallback",
      );
      fs.writeFileSync(fixed, "");
      assert.equal(
        resolveDaemonConnectPath("/some/cwd"),
        fixed,
        "existing fixed socket file wins (stale-socket guard)",
      );
    } finally {
      if (original === undefined) delete process.env.KERVAN_SOCKET_DIR;
      else process.env.KERVAN_SOCKET_DIR = original;
      fs.rmSync(tempDir, { recursive: true, force: true });
    }
  });
});

describe("platform: connectUntilClosed / absence classification", () => {
  test("ENOENT and ECONNREFUSED mean the daemon is absent", () => {
    const enoent = Object.assign(new Error("missing"), { code: "ENOENT" });
    const refused = Object.assign(new Error("refused"), {
      code: "ECONNREFUSED",
    });
    const real = Object.assign(new Error("denied"), { code: "EACCES" });
    assert.equal(isDaemonAbsentError(enoent), true);
    assert.equal(isDaemonAbsentError(refused), true);
    assert.equal(isDaemonAbsentError(real), false);
    assert.equal(isDaemonAbsentError(new Error("plain")), false);
    assert.equal(isDaemonAbsentError(null), false);
  });

  test("connectUntilClosed maps a dead socket to false without existsSync", async () => {
    if (isWindows()) return; // unix UDS test; win32 needs a real pipe host
    const tempDir = fs.mkdtempSync(path.join(os.tmpdir(), "kervan-platform-"));
    const socketPath = path.join(tempDir, "dead.sock");
    try {
      const client = new IpcClient({ requestTimeoutMs: 1_000 });
      assert.equal(await connectUntilClosed(client, socketPath), false);
    } finally {
      fs.rmSync(tempDir, { recursive: true, force: true });
    }
  });

  test("connectUntilClosed resolves true on a live socket", async () => {
    if (isWindows()) return;
    const tempDir = fs.mkdtempSync(path.join(os.tmpdir(), "kervan-platform-"));
    const socketPath = path.join(tempDir, "live.sock");
    const server = net.createServer((socket) => socket.resume());
    await new Promise<void>((resolve) => server.listen(socketPath, resolve));
    try {
      const client = new IpcClient({ requestTimeoutMs: 1_000 });
      assert.equal(await connectUntilClosed(client, socketPath), true);
      client.disconnect();
    } finally {
      await new Promise<void>((resolve) => server.close(() => resolve()));
      fs.rmSync(tempDir, { recursive: true, force: true });
    }
  });
});
