// Self-tests for the `*.sh` runner — `node --test scripts/run-sh.test.mjs`
//
// `run-sh.mjs` is the entry point CI uses for the version-drift gate, so its
// exit codes are the gate's verdict: a mutation that made it exit 0 would turn
// a real drift green while every other suite stayed green too (#832 review).

import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { after, describe, test } from "node:test";
import { NO_SHELL, REQUIRE_ENV, skipWithoutShell } from "./posix-shell.mjs";

const ROOT = path.resolve(import.meta.dirname, "..");
const RUN_SH = path.join(ROOT, "scripts/run-sh.mjs");
const tmpDirs = [];

after(() => {
  for (const dir of tmpDirs) fs.rmSync(dir, { recursive: true, force: true });
});

/** A throwaway bash script with the given body; returns its path. */
function script(body) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "kervan-run-sh-"));
  tmpDirs.push(dir);
  const file = path.join(dir, "probe.sh");
  fs.writeFileSync(file, `#!/usr/bin/env bash\n${body}\n`, { mode: 0o755 });
  return file;
}

/** Runs `run-sh.mjs` itself, optionally with a PATH that has no shell. */
function runSh(args, { path: pathOverride, env = {} } = {}) {
  const result = spawnSync(process.execPath, [RUN_SH, ...args], {
    encoding: "utf8",
    env: {
      ...process.env,
      ...env,
      ...(pathOverride ? { PATH: pathOverride } : {}),
    },
  });
  return {
    status: result.status,
    stdout: result.stdout,
    stderr: result.stderr,
  };
}

/** A PATH that resolves neither bash nor sh: an empty directory. */
function shelllessPath() {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "kervan-noshell-"));
  tmpDirs.push(dir);
  return dir;
}

describe("run-sh", () => {
  // Cases that hand a script to the host's bash cannot run without one; the
  // argument parsing and the shell-less paths below run everywhere. Without
  // this, a Windows-native `verify-all` reported 4 failures for a missing
  // prerequisite instead of skipping with the reason (#826).
  const shellTest = skipWithoutShell(test);

  shellTest("propagates the wrapped script's exit code", () => {
    assert.equal(runSh([script("exit 7")]).status, 7);
    assert.equal(runSh([script("exit 0")]).status, 0);
  });

  shellTest("forwards the script's own arguments", () => {
    const result = runSh([script('printf "%s\\n" "$@"'), "one", "two"]);
    assert.match(result.stdout, /^one\ntwo$/m);
  });

  shellTest("`--require` after the script belongs to the script", () => {
    const result = runSh([script('printf "%s" "$1"'), "--require"]);
    assert.match(result.stdout, /--require/);
  });

  test("a missing script argument prints usage and exits 2", () => {
    const result = runSh([]);
    assert.equal(result.status, 2);
    assert.match(result.stderr, /usage: node scripts\/run-sh\.mjs/);
  });

  test("without bash it skips with the reason, and fails under --require", () => {
    const shellless = shelllessPath();
    // Clear any inherited CI strictness: this case asserts the *lenient* path,
    // and CI exports the env var for the whole self-test step.
    const env = { [REQUIRE_ENV]: "" };
    const skipped = runSh([script("exit 1")], { path: shellless, env });
    assert.equal(skipped.status, 0);
    assert.ok(skipped.stdout.includes(NO_SHELL), skipped.stdout);
    const required = runSh(["--require", script("exit 1")], {
      path: shellless,
      env,
    });
    assert.equal(required.status, 1);
    assert.match(required.stderr, /--require was passed/);
  });

  test("the CI env var makes a missing bash an error, without any flag", () => {
    // `--require` only covers the invocation that spells it; a second
    // `run-sh.mjs` call added to CI must not skip silently (#832 review).
    const shellless = shelllessPath();
    const required = runSh([script("exit 1")], {
      path: shellless,
      env: { [REQUIRE_ENV]: "1" },
    });
    assert.equal(required.status, 1);
    assert.match(required.stderr, new RegExp(`${REQUIRE_ENV}=1`));
  });

  shellTest(
    "a killed checker is not reported as a clean or drifted exit",
    () => {
      // Two signals, so a hardcoded 143 (or a wrong lookup) cannot pass.
      assert.equal(runSh([script("kill -TERM $$")]).status, 143);
      assert.equal(runSh([script("kill -KILL $$")]).status, 137);
    },
  );
});
