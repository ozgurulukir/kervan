// Tests for the parallel verify-all runner — `node --test scripts/verify-all.test.mjs`
//
// The runner is pure enough to test offline: the wave planner takes `platform`
// as an argument and `runAll` takes an injectable gate spawner, so Linux can
// prove the win32 sequential path and the failure short-circuit without
// spawning cargo or npm (#1359).

import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { after, describe, test } from "node:test";
import { pathToFileURL } from "node:url";
import {
  STATIC_GATES,
  TEST_GATES,
  defaultSpawnGate,
  expandArgv,
  gateInvocation,
  gateSpawnOptions,
  plan,
  runAll,
  signalChild,
  testFiles,
} from "./verify-all.mjs";

const ROOT = path.resolve(import.meta.dirname, "..");
const tmpDirs = [];
const STATIC_NAMES = [
  "prettier",
  "cargo fmt",
  "check-shell",
  "self-tests",
  "file-length",
  "function-length",
  "lock-poisoning",
  "release-sync-version",
  "lint",
  "typecheck",
  "build:ui",
  "check",
];
const TEST_NAMES = ["npm test", "cargo test"];

/** Fake spawner that records gate names and returns a scripted exit code. */
function fakeSpawn(outcomes = {}) {
  const calls = [];
  return {
    calls,
    spawnGate: async (gate) => {
      calls.push(gate.name);
      const outcome = outcomes[gate.name] ?? { code: 0 };
      return typeof outcome === "number" ? { code: outcome } : outcome;
    },
  };
}

describe("gate composition and wave plan", () => {
  test("the static wave covers every offline static gate", () => {
    assert.deepEqual(
      STATIC_GATES.map((gate) => gate.name),
      STATIC_NAMES,
    );
    for (const gate of [...STATIC_GATES, ...TEST_GATES]) {
      assert.ok(Array.isArray(gate.argv) && gate.argv.length > 0, gate.name);
      // One source of truth per gate: the win32 literal is the argv joined.
      assert.equal(gate.command, gate.argv.join(" "), gate.name);
    }
  });

  test("the test tail is npm test then cargo test", () => {
    assert.deepEqual(
      TEST_GATES.map((gate) => gate.name),
      TEST_NAMES,
    );
    assert.deepEqual(TEST_GATES[1].argv, [
      "cargo",
      "test",
      "--workspace",
      "--locked",
    ]);
  });

  test("POSIX parallelizes only the static wave", () => {
    for (const platform of ["linux", "darwin"]) {
      const waves = plan(platform);
      assert.deepEqual(
        waves.map((wave) => wave.parallel),
        [true, false],
      );
      assert.deepEqual(waves[0].gates, STATIC_GATES);
      assert.deepEqual(waves[1].gates, TEST_GATES);
    }
  });

  test("win32 is one sequential wave in the original chain order", () => {
    const waves = plan("win32");
    assert.equal(waves.length, 1);
    assert.equal(waves[0].parallel, false);
    assert.deepEqual(
      waves[0].gates.map((gate) => gate.name),
      [...STATIC_NAMES, ...TEST_NAMES],
    );
  });

  test("test gates never run concurrently with a static gate on any platform", () => {
    for (const platform of ["linux", "darwin", "win32"]) {
      for (const wave of plan(platform)) {
        const names = new Set(wave.gates.map((gate) => gate.name));
        const hasStatic = STATIC_NAMES.some((name) => names.has(name));
        const hasTest = TEST_NAMES.some((name) => names.has(name));
        if (wave.parallel) {
          assert.ok(!(hasStatic && hasTest), `${platform}: overlapping waves`);
        }
        // Even on win32's single flat wave, the runner executes in order.
        if (hasTest) assert.equal(wave.parallel, false, `${platform}`);
      }
    }
  });

  test("the self-test glob expands to the scripts/*.test.mjs suite", () => {
    const gate = STATIC_GATES.find((item) => item.name === "self-tests");
    const files = testFiles();
    assert.ok(files.length >= 20, "the glob must collect the whole suite");
    assert.ok(files.includes("scripts/ci-gates.test.mjs"));
    assert.ok(files.includes("scripts/verify-all.test.mjs"));
    assert.deepEqual(expandArgv(gate), ["node", "--test", ...files]);
    assert.deepEqual(files, [...files].sort());
  });
});

describe("execution", () => {
  test("a failing static gate short-circuits before the test tail and names itself", async () => {
    const fake = fakeSpawn({ typecheck: 2 });
    const lines = [];
    const code = await runAll({
      platform: "linux",
      spawnGate: fake.spawnGate,
      report: (line) => lines.push(line),
    });
    assert.equal(code, 2);
    assert.ok(
      lines.some((line) => line.includes("FAILED typecheck")),
      lines,
    );
    assert.ok(!fake.calls.includes("npm test"));
    assert.ok(!fake.calls.includes("cargo test"));
  });

  test("a failing test gate propagates its exit code and names itself", async () => {
    const fake = fakeSpawn({ "cargo test": { code: 101 } });
    const lines = [];
    const code = await runAll({
      platform: "linux",
      spawnGate: fake.spawnGate,
      report: (line) => lines.push(line),
    });
    assert.equal(code, 101);
    assert.ok(
      lines.some((line) => line.includes("FAILED cargo test")),
      lines,
    );
    assert.deepEqual(fake.calls.slice(-2), ["npm test", "cargo test"]);
  });

  test("a signal-killed gate reports a signal-style exit status", async () => {
    const fake = fakeSpawn({ prettier: { code: null, signal: "SIGKILL" } });
    const lines = [];
    const code = await runAll({
      platform: "linux",
      spawnGate: fake.spawnGate,
      report: (line) => lines.push(line),
    });
    assert.equal(code, 128 + os.constants.signals.SIGKILL);
    assert.ok(
      lines.some((line) => line.includes("FAILED prettier")),
      lines,
    );
    assert.ok(!fake.calls.includes("npm test"));
  });

  test("the real spawner propagates a child's non-zero exit code", async () => {
    const gate = {
      name: "failing probe",
      argv: [process.execPath, "-e", "process.exit(7)"],
      command: `${process.execPath} -e process.exit(7)`,
    };
    const result = await defaultSpawnGate(gate, "linux");
    assert.equal(result.code, 7);
  });

  test("the real spawner reports a signal-killed child as 128+signal", async () => {
    const gate = {
      name: "killed probe",
      argv: [process.execPath, "-e", "process.kill(process.pid, 'SIGKILL')"],
      command: "",
    };
    const result = await defaultSpawnGate(gate, "linux");
    assert.equal(result.signal, "SIGKILL");
    assert.equal(result.code, 128 + os.constants.signals.SIGKILL);
  });

  test("win32 runs sequentially with no two gates in flight", async () => {
    let active = 0;
    let maxActive = 0;
    const calls = [];
    const code = await runAll({
      platform: "win32",
      spawnGate: async (gate) => {
        calls.push(gate.name);
        active += 1;
        maxActive = Math.max(maxActive, active);
        await new Promise((resolve) => setImmediate(resolve));
        active -= 1;
        return { code: 0 };
      },
    });
    assert.equal(code, 0);
    assert.equal(maxActive, 1);
    assert.deepEqual(calls, [...STATIC_NAMES, ...TEST_NAMES]);
  });

  test("POSIX static gates are bounded but more than one runs at a time", async () => {
    let active = 0;
    let maxActive = 0;
    const calls = [];
    const code = await runAll({
      platform: "linux",
      concurrency: 3,
      spawnGate: async (gate) => {
        calls.push(gate.name);
        active += 1;
        maxActive = Math.max(maxActive, active);
        await new Promise((resolve) => setImmediate(resolve));
        active -= 1;
        return { code: 0 };
      },
    });
    assert.equal(code, 0);
    assert.equal(maxActive, 3);
    assert.deepEqual(calls.slice(-2), ["npm test", "cargo test"]);
  });

  test("POSIX spawns argv directly, without a shell", () => {
    const gate = STATIC_GATES.find((item) => item.name === "self-tests");
    assert.deepEqual(gateInvocation(gate, "linux"), {
      file: "node",
      args: ["--test", ...testFiles()],
      shell: false,
    });
    assert.equal(
      gateInvocation(STATIC_GATES[0], "darwin").shell,
      false,
      "npx resolves as a binary on POSIX",
    );
  });

  test("win32 uses shell: true only for fixed npm/npx literals", () => {
    const prettier = gateInvocation(STATIC_GATES[0], "win32");
    assert.deepEqual(prettier, {
      file: "npx prettier --check .",
      args: [],
      shell: true,
    });
    const npmGates = [...STATIC_GATES, ...TEST_GATES].filter((gate) =>
      ["npm", "npx"].includes(gate.argv[0]),
    );
    assert.equal(npmGates.length, 6, "all npm/npx gates must be covered");
    for (const gate of npmGates) {
      assert.deepEqual(
        gateInvocation(gate, "win32"),
        { file: gate.command, args: [], shell: true },
        `${gate.name} needs cmd.exe for its .cmd shim`,
      );
    }
    const cargo = gateInvocation(TEST_GATES[1], "win32");
    assert.deepEqual(cargo, {
      file: "cargo",
      args: ["test", "--workspace", "--locked"],
      shell: false,
    });
    // cmd.exe does not expand globs: the self-tests expand in Node on win32 too.
    const selftests = gateInvocation(
      STATIC_GATES.find((gate) => gate.name === "self-tests"),
      "win32",
    );
    assert.equal(selftests.file, "node");
    assert.equal(selftests.shell, false);
    assert.deepEqual(selftests.args, ["--test", ...testFiles()]);
    // Every shell command in the plan is a fixed literal from the gate table.
    const runner = fs.readFileSync(
      path.join(ROOT, "scripts/verify-all.mjs"),
      "utf8",
    );
    for (const gate of [...STATIC_GATES, ...TEST_GATES]) {
      assert.ok(
        runner.includes(`\`${gate.command}\``),
        `the win32 command for ${gate.name} must be a fixed literal`,
      );
    }
  });
});

after(() => {
  for (const dir of tmpDirs) fs.rmSync(dir, { recursive: true, force: true });
});

/** Poll until predicate() holds or timeoutMs elapses. */
async function waitFor(predicate, timeoutMs = 5000) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    if (predicate()) return true;
    await new Promise((resolve) => setTimeout(resolve, 25));
  }
  return predicate();
}

/** True when a PID is no longer alive on this host (unreaped zombies count as dead). */
function isDead(
  pid,
  readStat = (id) => fs.readFileSync(`/proc/${id}/stat`, "utf8"),
) {
  if (process.platform === "linux") {
    let stat;
    try {
      stat = readStat(pid);
    } catch {
      return true; // /proc entry gone, so the process was reaped.
    }
    if (stat.slice(stat.lastIndexOf(")") + 2).startsWith("Z")) return true;
  }
  try {
    process.kill(pid, 0);
    return false;
  } catch (error) {
    return error.code === "ESRCH";
  }
}

// One hermetic fixture plays runner -> child -> grandchild. The runner uses the
// real signal forwarding; the child spawns a grandchild in the same process
// group (detached: false), so a PID-only child.kill would leave it alive.
const SIGNAL_FIXTURE = `
import { spawn } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const dir = path.dirname(fileURLToPath(import.meta.url));
const mode = process.argv[2];
if (mode === "runner") {
  const { defaultSpawnGate, installSignalForwarding } = await import(process.argv[3]);
  const children = new Set();
  installSignalForwarding(children);
  await defaultSpawnGate(
    { name: "fixture", argv: [process.execPath, fileURLToPath(import.meta.url), "child"], command: "" },
    process.platform,
    children,
  );
} else if (mode === "child") {
  spawn(process.execPath, [fileURLToPath(import.meta.url), "grandchild"], { stdio: "ignore" });
  fs.writeFileSync(path.join(dir, "child.pid"), String(process.pid));
  setInterval(() => {}, 1000);
} else {
  fs.writeFileSync(path.join(dir, "grandchild.pid"), String(process.pid));
  setInterval(() => fs.appendFileSync(path.join(dir, "heartbeat"), "x"), 50);
}
`;

describe("signal forwarding", () => {
  test("POSIX gates lead their own process group; win32 keeps the shell path", () => {
    for (const gate of [...STATIC_GATES, ...TEST_GATES]) {
      const posix = gateSpawnOptions(gate, "linux");
      assert.equal(posix.detached, true, gate.name);
      assert.equal(posix.shell, undefined, gate.name);
      const win32 = gateSpawnOptions(gate, "win32");
      assert.equal(win32.detached, undefined, gate.name);
      assert.equal(
        win32.shell ?? false,
        ["npm", "npx"].includes(gate.argv[0]),
        gate.name,
      );
    }
  });

  test("signalChild targets the group on POSIX and the PID on win32", () => {
    const calls = [];
    const child = {
      pid: 4242,
      kill: (signal) => calls.push(["child.kill", signal]),
    };
    const kill = (pid, signal) => calls.push(["kill", pid, signal]);
    signalChild(child, "SIGTERM", "linux", kill);
    signalChild(child, "SIGINT", "win32", kill);
    assert.deepEqual(calls, [
      ["kill", -4242, "SIGTERM"],
      ["child.kill", "SIGINT"],
    ]);
  });

  test("signalChild ignores an already-exited process group", () => {
    const kill = () => {
      throw Object.assign(new Error("no such process"), { code: "ESRCH" });
    };
    assert.doesNotThrow(() =>
      signalChild(
        { pid: 4242, kill: () => assert.fail("unexpected child.kill") },
        "SIGTERM",
        "linux",
        kill,
      ),
    );
  });

  test(
    "isDead treats unreaped zombies as dead on Linux",
    { skip: process.platform !== "linux" },
    () => {
      // process.kill(pid, 0) succeeds on zombies, so /proc state is the reliable signal.
      assert.equal(
        isDead(process.pid, () => "42 (fixture) Z 1 2 3"),
        true,
      );
      assert.equal(
        isDead(process.pid, () => "42 (fixture) S 1 2 3"),
        false,
      );
    },
  );

  test(
    "SIGTERM to only the runner PID kills children and their descendants",
    { skip: process.platform === "win32" },
    async () => {
      const dir = fs.mkdtempSync(path.join(os.tmpdir(), "kervan-verify-all-"));
      tmpDirs.push(dir);
      const fixture = path.join(dir, "fixture.mjs");
      fs.writeFileSync(fixture, SIGNAL_FIXTURE);
      const childPidFile = path.join(dir, "child.pid");
      const gcPidFile = path.join(dir, "grandchild.pid");
      const beatFile = path.join(dir, "heartbeat");
      const runner = spawn(
        process.execPath,
        [
          fixture,
          "runner",
          pathToFileURL(path.join(ROOT, "scripts/verify-all.mjs")).href,
        ],
        { stdio: "ignore" },
      );
      const runnerExit = new Promise((resolve) =>
        runner.once("exit", (code, signal) => resolve({ code, signal })),
      );
      const cleanup = () => {
        for (const file of [childPidFile, gcPidFile]) {
          if (!fs.existsSync(file)) continue;
          const pid = Number(fs.readFileSync(file, "utf8"));
          if (Number.isInteger(pid) && pid > 0 && !isDead(pid)) {
            try {
              process.kill(pid, "SIGKILL");
            } catch {
              // Already exited.
            }
          }
        }
        if (runner.exitCode === null && runner.signalCode === null) {
          runner.kill("SIGKILL");
        }
      };
      try {
        assert.ok(
          await waitFor(
            () => fs.existsSync(childPidFile) && fs.existsSync(gcPidFile),
          ),
          "fixture child and grandchild started",
        );
        const childPid = Number(fs.readFileSync(childPidFile, "utf8"));
        const gcPid = Number(fs.readFileSync(gcPidFile, "utf8"));
        // Signal only the runner PID, not its process group.
        process.kill(runner.pid, "SIGTERM");
        const exit = await runnerExit;
        assert.equal(exit.code, 128 + os.constants.signals.SIGTERM);
        assert.ok(
          await waitFor(() => isDead(childPid) && isDead(gcPid), 3000),
          `surviving processes: child=${childPid}, grandchild=${gcPid}`,
        );
        const before = fs.existsSync(beatFile) ? fs.statSync(beatFile).size : 0;
        await new Promise((resolve) => setTimeout(resolve, 200));
        const after = fs.existsSync(beatFile) ? fs.statSync(beatFile).size : 0;
        assert.equal(after, before, "grandchild heartbeat stopped");
      } finally {
        cleanup();
      }
    },
  );
});

describe("verify-all receipt (#1553)", () => {
  test("a green run records one receipt carrying the gate count", async () => {
    const fake = fakeSpawn({});
    const recorded = [];
    const code = await runAll({
      platform: "linux",
      spawnGate: fake.spawnGate,
      report: () => {},
      recordReceipt: (args) => {
        recorded.push(args);
        return { tree: "a".repeat(40), expires: 1 };
      },
    });
    assert.equal(code, 0);
    assert.equal(recorded.length, 1);
    assert.equal(recorded[0].gates, STATIC_GATES.length + TEST_GATES.length);
  });

  test("the CLI entry passes recordReceipt, so a real run records one", () => {
    // #1554 review: the default used to be inferred from
    // `spawnGate === defaultSpawnGate`, which is false through the CLI's wrapper
    // closure — so `npm run verify-all` never wrote a receipt and the whole
    // feature was inert. A spawned end-to-end run costs the full gate suite, so
    // the wiring itself is pinned here.
    const source = fs.readFileSync(
      path.join(ROOT, "scripts/verify-all.mjs"),
      "utf8",
    );
    const entry = source.slice(source.indexOf("if (invoked)"));
    assert.match(entry, /recordReceipt:\s*recordGreenRun/);
  });

  test("a failing run records nothing", async () => {
    const fake = fakeSpawn({ "cargo test": 101 });
    let calls = 0;
    const code = await runAll({
      platform: "linux",
      spawnGate: fake.spawnGate,
      report: () => {},
      recordReceipt: () => {
        calls += 1;
        return null;
      },
    });
    assert.equal(code, 101);
    assert.equal(calls, 0);
  });
});
