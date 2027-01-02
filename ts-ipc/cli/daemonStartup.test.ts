import { strict as assert } from "node:assert";
import { chmodSync, copyFileSync, mkdtempSync, rmSync } from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import test from "node:test";
import { startNewDaemon } from "./daemonStartup.js";
import { stopSpinner } from "./spinner.js";

/** Count spinner frames written to stderr while `fn` runs (#1515). */
function captureSpinnerFrames(): {
  frames: () => number;
  restore: () => void;
} {
  const original = process.stderr.write.bind(process.stderr);
  let count = 0;
  process.stderr.write = ((chunk: unknown, ...rest: unknown[]) => {
    if (
      typeof chunk === "string" &&
      chunk.includes("Starting Kervan engine...")
    ) {
      count++;
    }
    return (original as (...args: unknown[]) => boolean)(chunk, ...rest);
  }) as typeof process.stderr.write;
  return {
    frames: () => count,
    restore: () => {
      process.stderr.write = original;
    },
  };
}

const delay = (ms: number) => new Promise((r) => setTimeout(r, ms));

test("startNewDaemon stops its spinner when binary verification fails", async () => {
  // verifyCoreBinary throws synchronously for a missing binary, before any
  // spawn. The rejection must not leave the ref'd spinner interval running:
  // it would keep the process alive and flood stderr every 80ms (#1515).
  const capture = captureSpinnerFrames();
  try {
    await assert.rejects(
      startNewDaemon("/nonexistent/kervan-core-binary"),
      /Core binary not found/,
    );
    const framesAtRejection = capture.frames();
    await delay(250);
    assert.equal(
      capture.frames(),
      framesAtRejection,
      "spinner interval leaked after verifyCoreBinary threw",
    );
  } finally {
    capture.restore();
    stopSpinner();
  }
});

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
  const capture = captureSpinnerFrames();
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
    const framesAtRejection = capture.frames();
    await delay(250);
    assert.equal(
      capture.frames(),
      framesAtRejection,
      "spinner interval leaked after the engine exited early",
    );
  } finally {
    capture.restore();
    stopSpinner();
    rmSync(tempDir, { recursive: true, force: true });
  }
  assert.ok(
    Date.now() - started < 30_000,
    "must reject well before the 60s startup timer",
  );
});
