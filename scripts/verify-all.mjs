#!/usr/bin/env node
// Parallel offline gate runner for `npm run verify-all` (#1359).
//
// The old `package.json` script ran every gate in one serial `&&` chain. On
// POSIX this runner executes the static gates (format, lint, typecheck, build,
// ratchets, self-tests) in a bounded parallel pool, then runs the two test
// suites (`npm test`, `cargo test --workspace --locked`) alone and in order.
// The hard phase split is deliberate: the Rust suite has 113 timing-bearing
// spots and CI pins `--test-threads=2`, so npm tests and cargo tests must never
// share the cores with each other or with the static gates.
//
// `build:ui` may run alongside cargo: kervan-web/tests/blackbox_support/mod.rs
// states the suite passes on a bare test run without a prior build:ui (hermetic
// KERVAN_UI_DIST fixture), so there is no ordering dependency.
//
// Windows keeps the original sequential chain: `npm`/`npx` are `.cmd` shims
// there and Node >= 20 refuses to spawn them without `shell: true`, and no CI
// Windows leg runs verify-all. Only fixed-literal command strings go through
// `shell: true`; filenames and user input are never interpolated (#473).

import { spawn } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { recordGreenRun } from "./verify-receipt.mjs";

const ROOT = path.resolve(import.meta.dirname, "..");
const MAX_PARALLEL = 4;

/**
 * Static gates, in their original chain order. `argv` is what POSIX spawns;
 * `command` is the fixed literal win32 uses for the `.cmd` gates (and the form
 * the `--locked` guard scans in this file).
 */
export const STATIC_GATES = [
  {
    name: "prettier",
    argv: ["npx", "prettier", "--check", "."],
    command: `npx prettier --check .`,
  },
  {
    name: "cargo fmt",
    argv: ["cargo", "fmt", "--all", "--", "--check"],
    command: `cargo fmt --all -- --check`,
  },
  {
    name: "check-shell",
    argv: ["node", "scripts/check-shell.mjs"],
    command: `node scripts/check-shell.mjs`,
  },
  {
    name: "self-tests",
    argv: ["node", "--test", "scripts/*.test.mjs"],
    command: `node --test scripts/*.test.mjs`,
  },
  {
    name: "file-length",
    argv: ["node", "scripts/check-file-length.mjs"],
    command: `node scripts/check-file-length.mjs`,
  },
  {
    name: "function-length",
    argv: ["node", "scripts/check-function-length.mjs"],
    command: `node scripts/check-function-length.mjs`,
  },
  {
    name: "lock-poisoning",
    argv: ["node", "scripts/check-lock-poisoning.mjs"],
    command: `node scripts/check-lock-poisoning.mjs`,
  },
  {
    name: "release-sync-version",
    argv: [
      "node",
      "scripts/run-sh.mjs",
      "scripts/release-sync-version.sh",
      "--check",
    ],
    command: `node scripts/run-sh.mjs scripts/release-sync-version.sh --check`,
  },
  {
    name: "lint",
    argv: ["npm", "run", "lint"],
    command: `npm run lint`,
  },
  {
    name: "typecheck",
    argv: ["npm", "run", "typecheck"],
    command: `npm run typecheck`,
  },
  {
    name: "build:ui",
    argv: ["npm", "run", "build:ui"],
    command: `npm run build:ui`,
  },
  {
    name: "check",
    argv: ["npm", "run", "check"],
    command: `npm run check`,
  },
];

/** Test suites: sequential and alone, after every static gate has passed. */
export const TEST_GATES = [
  {
    name: "npm test",
    argv: ["npm", "test"],
    command: `npm test`,
  },
  {
    name: "cargo test",
    argv: ["cargo", "test", "--workspace", "--locked"],
    command: `cargo test --workspace --locked`,
  },
];

/** Sorted `scripts/*.test.mjs` files, matching the shell's glob expansion. */
export function testFiles() {
  return fs
    .readdirSync(path.join(ROOT, "scripts"))
    .filter((name) => name.endsWith(".test.mjs") && !name.startsWith("."))
    .sort()
    .map((name) => `scripts/${name}`);
}

/** Replaces the one glob token with the explicit file list. */
export function expandArgv(gate) {
  return gate.argv.flatMap((token) =>
    token === "scripts/*.test.mjs" ? testFiles() : [token],
  );
}

/**
 * Wave planner. `platform` is injected so the win32 sequential path can be
 * exercised by unit tests on Linux as well (#1359).
 */
export function plan(platform) {
  if (platform === "win32") {
    return [{ gates: [...STATIC_GATES, ...TEST_GATES], parallel: false }];
  }
  return [
    { gates: STATIC_GATES, parallel: true },
    { gates: TEST_GATES, parallel: false },
  ];
}

/** How one gate is spawned: cmd.exe only for npm/npx on win32, argv elsewhere. */
export function gateInvocation(gate, platform) {
  if (platform === "win32" && ["npm", "npx"].includes(gate.argv[0])) {
    return { file: gate.command, args: [], shell: true };
  }
  const [file, ...args] = expandArgv(gate);
  return { file, args, shell: false };
}

/** Shell-style status for a signal-killed child (as run-sh.mjs reports it). */
function exitStatus(code, signal) {
  return code ?? (signal ? 128 + (os.constants.signals[signal] ?? 15) : 1);
}

/** POSIX children lead their own process group so group signals reach descendants. */
export function gateSpawnOptions(gate, platform) {
  const { file, args, shell } = gateInvocation(gate, platform);
  return {
    file,
    args,
    cwd: ROOT,
    stdio: "inherit",
    ...(shell ? { shell: true } : {}),
    ...(platform === "win32" ? {} : { detached: true }),
  };
}

export function defaultSpawnGate(gate, platform, children = null) {
  const { file, args, ...options } = gateSpawnOptions(gate, platform);
  return new Promise((resolve) => {
    const child = spawn(file, args, options);
    children?.add(child);
    const settle = (result) => {
      children?.delete(child);
      resolve(result);
    };
    child.on("error", (error) => {
      console.error(`verify-all: cannot run ${gate.name}: ${error.message}`);
      settle({ code: 1 });
    });
    child.on("close", (code, signal) =>
      settle({ code: exitStatus(code, signal), signal }),
    );
  });
}

/**
 * Signal a child's whole process group on POSIX so npm/npx grandchildren die
 * with their parent; win32 keeps the direct `child.kill` path.
 */
export function signalChild(
  child,
  signal,
  platform = process.platform,
  kill = process.kill.bind(process),
) {
  if (platform !== "win32" && child.pid) {
    try {
      kill(-child.pid, signal);
    } catch (error) {
      if (error.code !== "ESRCH") throw error;
    }
    return;
  }
  child.kill(signal);
}

/** Forward SIGINT/SIGTERM to live children so a killed runner leaves no orphans. */
export function installSignalForwarding(children, platform = process.platform) {
  for (const signal of ["SIGINT", "SIGTERM"]) {
    process.on(signal, () => {
      for (const child of children) signalChild(child, signal, platform);
      process.exit(128 + (os.constants.signals[signal] ?? 15));
    });
  }
}

/** Runs a wave sequentially or with bounded concurrency; returns the first failure. */
async function runWave(gates, parallel, spawnGate, platform, concurrency) {
  if (!parallel) {
    for (const gate of gates) {
      const result = await spawnGate(gate, platform);
      if (result.code !== 0) return { gate, result };
    }
    return null;
  }
  let failure = null;
  let next = 0;
  const worker = async () => {
    while (next < gates.length && !failure) {
      const gate = gates[next++];
      const result = await spawnGate(gate, platform);
      if (result.code !== 0 && !failure) failure = { gate, result };
    }
  };
  await Promise.all(
    Array.from({ length: Math.min(concurrency, gates.length) }, () => worker()),
  );
  return failure;
}

/**
 * Returns 0 when every gate passes, else the first failing gate's exit code.
 *
 * A green run records a receipt for the tree it verified (#1553), which is what
 * lets `.husky/pre-push` skip re-running the same gates on the same bytes.
 * `recordReceipt` is opt-in and passed by the CLI entry — never inferred from
 * `spawnGate`, whose CLI value is a closure over `defaultSpawnGate` (#1554).
 */
export async function runAll({
  platform = process.platform,
  spawnGate = defaultSpawnGate,
  concurrency = MAX_PARALLEL,
  report = console.error,
  recordReceipt = null,
} = {}) {
  for (const wave of plan(platform)) {
    const failure = await runWave(
      wave.gates,
      wave.parallel,
      spawnGate,
      platform,
      concurrency,
    );
    if (failure) {
      const status = failure.result.signal
        ? `signal ${failure.result.signal}`
        : `exit ${failure.result.code}`;
      report(`verify-all: FAILED ${failure.gate.name} (${status})`);
      return failure.result.signal
        ? 128 + (os.constants.signals[failure.result.signal] ?? 15)
        : failure.result.code || 1;
    }
  }
  if (recordReceipt) {
    recordReceipt({ gates: STATIC_GATES.length + TEST_GATES.length, report });
  }
  return 0;
}

const invoked =
  process.argv[1] &&
  path.resolve(process.argv[1]) === fileURLToPath(import.meta.url);
if (invoked) {
  const children = new Set();
  installSignalForwarding(children);
  runAll({
    spawnGate: (gate, platform) => defaultSpawnGate(gate, platform, children),
    // Explicit: see the `runAll` contract. This is the only production caller.
    recordReceipt: recordGreenRun,
  }).then((code) => process.exit(code));
}
