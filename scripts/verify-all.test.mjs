// Tests for the parallel verify-all runner — `node --test scripts/verify-all.test.mjs`
//
// The runner is pure enough to test offline: the wave planner takes `platform`
// as an argument and `runAll` takes an injectable gate spawner, so Linux can
// prove the win32 sequential path and the failure short-circuit without
// spawning cargo or npm (#1359).

import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { describe, test } from "node:test";
import {
  STATIC_GATES,
  TEST_GATES,
  expandArgv,
  gateInvocation,
  plan,
  runAll,
  testFiles,
} from "./verify-all.mjs";

const ROOT = path.resolve(import.meta.dirname, "..");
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
    for (const gate of STATIC_GATES) {
      assert.ok(Array.isArray(gate.argv) && gate.argv.length > 0, gate.name);
      assert.equal(typeof gate.command, "string", gate.name);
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

  test("win32 uses shell: true only for fixed npm/npx literals", () => {
    const prettier = gateInvocation(STATIC_GATES[0], "win32");
    assert.deepEqual(prettier, {
      file: "npx prettier --check .",
      args: [],
      shell: true,
    });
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
    for (const gate of [...STATIC_GATES, ...TEST_GATES]) {
      assert.ok(
        fs
          .readFileSync(path.join(ROOT, "scripts/verify-all.mjs"), "utf8")
          .includes(`\`${gate.command}\``),
        `the win32 command for ${gate.name} must be a fixed literal`,
      );
    }
  });
});
