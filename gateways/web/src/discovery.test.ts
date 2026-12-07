import { strict as assert } from "node:assert";
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import { after, describe, test } from "node:test";
import { discoverDaemons } from "../src/discovery.js";
import type { DaemonInfo } from "kervan-ipc";

// ── process.platform stub seam (trustCard-style mock) ──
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

function metaWith(overrides: Partial<DaemonInfo>): DaemonInfo {
  return {
    pid: process.pid,
    cwd: "/w",
    session_id: "s",
    socket: "placeholder",
    started_at: new Date().toISOString(),
    ...overrides,
  };
}

describe("web discovery: win32 named-pipe branch", () => {
  test("degrades to the meta-directory scan — no existsSync on meta.socket", () => {
    const tempDir = mkdtempSync(path.join(os.tmpdir(), "kervan-webdisc-"));
    try {
      stubPlatform("win32");
      const PIPE = "\\\\.\\pipe\\kervan-kervan.sock";
      writeFileSync(
        path.join(tempDir, "pipe.json"),
        JSON.stringify(metaWith({ socket: PIPE })),
      );
      writeFileSync(
        path.join(tempDir, "dead.json"),
        JSON.stringify(metaWith({ pid: 999_999_999, socket: PIPE })),
      );
      const found = discoverDaemons(tempDir);
      assert.equal(found.length, 1, "liveness only — no filesystem probe");
      assert.equal(found[0].socket, PIPE);
    } finally {
      restorePlatform();
      rmSync(tempDir, { recursive: true, force: true });
    }
  });
});

describe("web discovery: POSIX fixed-socket meta branch (regression)", () => {
  if (process.platform === "win32") return;

  const tempDir = mkdtempSync(path.join(os.tmpdir(), "kervan-webdisc-"));
  const fixed = path.join(tempDir, "kervan.sock");
  const prevXdg = process.env.XDG_RUNTIME_DIR;

  after(() => {
    if (prevXdg === undefined) delete process.env.XDG_RUNTIME_DIR;
    else process.env.XDG_RUNTIME_DIR = prevXdg;
    rmSync(tempDir, { recursive: true, force: true });
  });

  test("fixed socket + live meta returns the real pid/cwd", () => {
    process.env.XDG_RUNTIME_DIR = tempDir;
    mkdirSync(fixed, { mode: 0o600 }); // unix socket file stand-in
    writeFileSync(
      fixed.replace(/\.sock$/, ".json"),
      JSON.stringify(
        metaWith({
          socket: fixed,
          pid: process.pid,
          cwd: "/live",
        }),
      ),
    );
    const found = discoverDaemons();
    assert.equal(found.length, 1);
    assert.equal(found[0].pid, process.pid);
    assert.equal(found[0].cwd, "/live");
  });

  test("fixed socket + stale meta falls back to the synthesized entry", () => {
    process.env.XDG_RUNTIME_DIR = tempDir;
    // Remove the meta file → socket itself is the source of truth.
    rmSync(fixed.replace(/\.sock$/, ".json"));
    const found = discoverDaemons();
    assert.equal(found.length, 1);
    assert.equal(found[0].pid, -1, "synthesized (display only)");
    assert.equal(found[0].socket, fixed);
  });

  test("dead pid + leftover socket file serves the synthesized entry (#917)", () => {
    process.env.XDG_RUNTIME_DIR = tempDir;
    // A crash leaves the socket file behind (no unwind, no drop): meta
    // parses, the socket target exists, but the recorded pid is gone. The
    // dead daemon's real meta must NOT be served as alive — the probe's
    // answer is load-bearing.
    writeFileSync(
      fixed.replace(/\.sock$/, ".json"),
      JSON.stringify(
        metaWith({ pid: 999_999_999, socket: fixed, cwd: "/dead" }),
      ),
    );
    const found = discoverDaemons();
    assert.equal(found.length, 1);
    assert.equal(found[0].pid, -1, "dead pid must not surface its real meta");
    assert.equal(found[0].socket, fixed);
    assert.equal(found[0].cwd, "", "synthesized entries carry no real cwd");
  });

  test("live pid + missing socket target serves the synthesized entry", () => {
    process.env.XDG_RUNTIME_DIR = tempDir;
    // The "stale meta" throw path: meta parses and the pid is alive, but
    // the recorded socket target is gone — synthesized, not a crash.
    writeFileSync(
      fixed.replace(/\.sock$/, ".json"),
      JSON.stringify(
        metaWith({
          pid: process.pid,
          socket: path.join(tempDir, "gone.sock"),
        }),
      ),
    );
    const found = discoverDaemons();
    assert.equal(found.length, 1);
    assert.equal(found[0].pid, -1);
    assert.equal(found[0].socket, fixed);
  });

  test("malformed meta is schema-guarded, not served (#928)", () => {
    process.env.XDG_RUNTIME_DIR = tempDir;
    // The load-bearing regression for the #928 fix: this meta would pass
    // every check the old unvalidated cast performed — live pid, real
    // existing socket target — and reach the UI with wrong-typed fields.
    // validateDaemonMeta rejects the non-string cwd/session_id/started_at,
    // so the branch must fall to the synthesized entry instead.
    writeFileSync(
      fixed.replace(/\.sock$/, ".json"),
      JSON.stringify({
        pid: process.pid,
        socket: fixed,
        cwd: 123,
        session_id: 456,
        started_at: 0,
      }),
    );
    const found = discoverDaemons();
    assert.equal(found.length, 1);
    assert.equal(found[0].pid, -1, "malformed meta must not be served");
    assert.equal(found[0].socket, fixed);
    assert.equal(found[0].cwd, "");
  });

  test("invalid JSON meta serves the synthesized entry", () => {
    process.env.XDG_RUNTIME_DIR = tempDir;
    // Pins the parse-throw path: a truncated/garbage meta file behaves the
    // same as a missing one.
    writeFileSync(fixed.replace(/\.sock$/, ".json"), "{ not json");
    const found = discoverDaemons();
    assert.equal(found.length, 1);
    assert.equal(found[0].pid, -1);
    assert.equal(found[0].socket, fixed);
  });
});
