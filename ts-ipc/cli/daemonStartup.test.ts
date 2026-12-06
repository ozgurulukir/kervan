import { strict as assert } from "node:assert";
import { chmodSync, copyFileSync, mkdtempSync, rmSync } from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import test from "node:test";
import { startNewDaemon } from "./daemonStartup.js";
import { stopSpinner } from "./spinner.js";

test("startNewDaemon fails fast when the engine exits before its SOCKET line", async () => {
  // A real child that dies before printing SOCKET:: node rejects the
  // unknown --daemon flag and exits nonzero within milliseconds. Before the
  // #915 fix this awaited the full 60s startup timer instead, leaving the
  // operator on a hung "Starting Kervan engine..." spinner.
  const tempDir = mkdtempSync(path.join(os.tmpdir(), "kervan-daemon-startup-"));
  // Spawn needs an executable name: keep the .exe suffix on Windows.
  const fakeDaemon = path.join(
    tempDir,
    process.platform === "win32" ? "engine.exe" : "engine",
  );
  copyFileSync(process.execPath, fakeDaemon);
  if (process.platform !== "win32") chmodSync(fakeDaemon, 0o755);

  const started = Date.now();
  try {
    await assert.rejects(
      startNewDaemon(fakeDaemon),
      (err: Error) => {
        assert.match(err.message, /exited before reporting its socket/);
        assert.match(err.message, /exit code/);
        return true;
      },
      "an engine that dies before SOCKET: must reject, not wait the timer",
    );
  } finally {
    stopSpinner();
    rmSync(tempDir, { recursive: true, force: true });
  }
  assert.ok(
    Date.now() - started < 30_000,
    "must reject well before the 60s startup timer",
  );
});
