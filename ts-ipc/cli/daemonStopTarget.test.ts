/** Hermetic regression tests for the validated daemon-stop target (#1192). */
import * as assert from "node:assert/strict";
import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import { describe, it } from "node:test";
import type { DaemonStopProbeOptions } from "./daemonStopTarget.js";
import { daemonCmdlineVerified, stopPidForSocket } from "./daemonStopTarget.js";

const SOCKET = "/isolated/kervan.sock";
const FAKE_PID = 424242;
const UID = 1000;

function meta(overrides: Record<string, unknown> = {}): string {
  return JSON.stringify({
    pid: FAKE_PID,
    cwd: "/workspace",
    session_id: "session-1",
    socket: SOCKET,
    started_at: "2026-01-01T00:00:00.000Z",
    ...overrides,
  });
}

/** Planted meta file in a tempdir plus an injected fake-uid lstat seam. */
function planted(
  dir: string,
  body: string,
  uid: number = process.getuid?.() ?? UID,
): DaemonStopProbeOptions {
  const metaPath = path.join(dir, "planted.json");
  fs.writeFileSync(metaPath, body);
  const procDir = path.join(dir, "proc", String(FAKE_PID));
  fs.mkdirSync(procDir, { recursive: true });
  return {
    socketDir: dir,
    platform: "linux",
    procRoot: path.join(dir, "proc"),
    lstat: () =>
      ({
        isFile: () => true,
        isSymbolicLink: () => false,
        uid,
        mode: 0o644,
      }) as fs.Stats,
  };
}

describe("daemon stop target validation (#1192)", () => {
  it("accepts a planted, owned meta whose cmdline names the daemon", () => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "kervan-stop-target-"));
    try {
      const opts = planted(dir, meta());
      fs.writeFileSync(
        path.join(dir, "proc", String(FAKE_PID), "cmdline"),
        "/opt/kervan/bin/kervan-core\0--daemon\0",
      );
      assert.equal(stopPidForSocket(SOCKET, opts), FAKE_PID);
    } finally {
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  it("refuses a foreign-uid meta even with a convincing pid", () => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "kervan-stop-target-"));
    try {
      const opts = planted(dir, meta(), UID + 1);
      fs.writeFileSync(
        path.join(dir, "proc", String(FAKE_PID), "cmdline"),
        "kervan-core --daemon",
      );
      assert.equal(stopPidForSocket(SOCKET, opts), null);
    } finally {
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  it("refuses a string pid, a traversal socket mismatch, and wrong cmdline", () => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "kervan-stop-target-"));
    try {
      const stringPid = planted(dir, meta({ pid: String(FAKE_PID) }));
      assert.equal(stopPidForSocket(SOCKET, stringPid), null);
      fs.writeFileSync(
        path.join(dir, "planted.json"),
        meta({ socket: "/elsewhere/kervan.sock" }),
      );
      assert.equal(
        stopPidForSocket(
          SOCKET,
          planted(dir, meta({ socket: "/elsewhere/kervan.sock" })),
        ),
        null,
      );
      const wrongCmd = planted(dir, meta());
      fs.writeFileSync(
        path.join(dir, "proc", String(FAKE_PID), "cmdline"),
        "unrelated-process",
      );
      assert.equal(stopPidForSocket(SOCKET, wrongCmd), null);
      assert.equal(stringPid.platform, "linux");
    } finally {
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  it("fails closed on non-Linux hosts and missing cmdline", () => {
    assert.equal(
      daemonCmdlineVerified(FAKE_PID, {
        platform: "win32",
        readFile: () => "kervan-core --daemon",
      }),
      false,
    );
    assert.equal(
      daemonCmdlineVerified(FAKE_PID, {
        platform: "linux",
        readFile: () => {
          throw new Error("ENOENT");
        },
      }),
      false,
    );
  });
});
