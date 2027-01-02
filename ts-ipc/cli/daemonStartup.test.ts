import { strict as assert } from "node:assert";
import {
  chmodSync,
  copyFileSync,
  mkdtempSync,
  rmSync,
  writeFileSync,
} from "node:fs";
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

// The spinner frame lands every 80 ms; 250 ms at rejection already shows
// ~3 leaked frames if stopSpinner never ran (falsified pre-fix). Waiting
// 3 intervals makes the leak a deterministic frame count, not a race.
const LEAK_WINDOW_MS = 300;

async function assertSpinnerStopped(
  capture: ReturnType<typeof captureSpinnerFrames>,
  context: string,
): Promise<void> {
  const framesAtRejection = capture.frames();
  await delay(LEAK_WINDOW_MS);
  assert.equal(capture.frames(), framesAtRejection, context);
}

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
    await assertSpinnerStopped(
      capture,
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
    await assertSpinnerStopped(
      capture,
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

test(
  "startNewDaemon stops its spinner when spawn emits an error",
  {
    skip:
      process.platform === "win32"
        ? "a non-executable file via spawn raises EACCES as an `error` event only on POSIX; win32 spawn of such a file fails differently"
        : false,
  },
  async () => {
    // A regular, owner-owned, non-group-writable file passes
    // verifyCoreBinary but is not executable: spawn emits `error`
    // (EACCES) instead of `exit`. That reject path must also stop the
    // spinner (#1515).
    const tempDir = mkdtempSync(
      path.join(os.tmpdir(), "kervan-daemon-startup-"),
    );
    const notExecutable = path.join(tempDir, "engine");
    writeFileSync(notExecutable, "not a binary\n");
    chmodSync(notExecutable, 0o644);

    const capture = captureSpinnerFrames();
    try {
      await assert.rejects(startNewDaemon(notExecutable), (err: Error) => {
        assert.match(err.message, /EACCES|permission denied/i);
        return true;
      });
      await assertSpinnerStopped(
        capture,
        "spinner interval leaked after the spawn error",
      );
    } finally {
      capture.restore();
      stopSpinner();
      rmSync(tempDir, { recursive: true, force: true });
    }
  },
);

test(
  "startNewDaemon stops its spinner when the startup timeout fires",
  {
    skip:
      process.platform === "win32"
        ? "shebang sleeper scripts are POSIX-only; win32 has no shebang exec"
        : false,
  },
  async () => {
    // A child that stays alive without printing SOCKET: must be killed by
    // the startup timer, and that rejection must stop the spinner too
    // (#1515). The sleeper is an executable node script via shebang; the
    // short startupTimeoutMs seam keeps the 60s production ceiling from
    // dominating the suite.
    const tempDir = mkdtempSync(
      path.join(os.tmpdir(), "kervan-daemon-startup-"),
    );
    const sleeper = path.join(tempDir, "engine");
    writeFileSync(
      sleeper,
      `#!${process.execPath}\nsetTimeout(() => {}, 30000);\n`,
    );
    chmodSync(sleeper, 0o755);

    const capture = captureSpinnerFrames();
    try {
      await assert.rejects(
        startNewDaemon(sleeper, undefined, { startupTimeoutMs: 300 }),
        /Timeout waiting for engine startup/,
      );
      await assertSpinnerStopped(
        capture,
        "spinner interval leaked after the startup timeout",
      );
    } finally {
      capture.restore();
      stopSpinner();
      rmSync(tempDir, { recursive: true, force: true });
    }
  },
);
