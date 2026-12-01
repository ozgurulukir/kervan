// Self-tests for the host shell probe — `node --test scripts/posix-shell.test.mjs`
//
// The probe decides whether a whole class of gates runs or reports a skip, so
// it is pinned here rather than trusted: the wrapper must hand a real
// registrar the untouched call, and an absent shell must reach it as a skip
// with a reason (never as a silent pass, never as a failure) (#826).

import assert from "node:assert/strict";
import { describe, test } from "node:test";
import { NO_SHELL, posixShell, skipWithoutShell } from "./posix-shell.mjs";

/** Registrar stand-in that records each call instead of running it. */
function recorder() {
  const calls = [];
  return {
    calls,
    register: (name, ...rest) => calls.push({ name, rest }),
  };
}

describe("posixShell", () => {
  test("an unknown candidate resolves to null instead of throwing", () => {
    assert.equal(posixShell(["kervan-no-such-shell"]), null);
  });

  test("finds a shell on this host (skipped where the host has none)", (t) => {
    // This file is the one place that must not assume a shell: it is what the
    // other suites ask. On a shell-less host it reports the skip it hands out.
    const shell = posixShell();
    if (!shell) return t.skip(NO_SHELL);
    assert.match(shell, /^(bash|sh)$/);
  });

  test("the cache is per candidate list, so a probe cannot poison it", (t) => {
    assert.equal(posixShell(["kervan-no-such-shell"]), null);
    const shell = posixShell();
    if (!shell) return t.skip(NO_SHELL);
    assert.match(shell, /^(bash|sh)$/);
  });
});

describe("skipWithoutShell", () => {
  const fn = () => {};

  test("with a shell, the registration is passed through untouched", () => {
    const { calls, register } = recorder();
    skipWithoutShell(register, "bash")("runs", fn);
    skipWithoutShell(register, "bash")(
      "runs with options",
      { concurrency: 1 },
      fn,
    );
    assert.deepEqual(calls[0].rest, [fn]);
    assert.deepEqual(calls[1].rest, [{ concurrency: 1 }, fn]);
  });

  test("without a shell, a two-argument test becomes a skip with the reason", () => {
    const { calls, register } = recorder();
    skipWithoutShell(register, null)("skipped", fn);
    assert.deepEqual(calls[0].rest, [{ skip: NO_SHELL }, fn]);
  });

  test("without a shell, existing options are kept and the skip is added", () => {
    const { calls, register } = recorder();
    skipWithoutShell(register, null)("todo stays todo", { todo: "later" }, fn);
    assert.deepEqual(calls[0].rest, [{ todo: "later", skip: NO_SHELL }, fn]);
  });
});
