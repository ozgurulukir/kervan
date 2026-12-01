// Self-tests for the host shell probe — `node --test scripts/posix-shell.test.mjs`
//
// The probe decides whether a whole class of gates runs or reports a skip, so
// it is pinned here rather than trusted: with bash the registration must be
// passed through untouched, without it a case must arrive as a skip with the
// reason (never a silent pass, never a failure), and in CI the missing shell
// must be an error (#826).

import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { describe, test } from "node:test";
import {
  NO_SHELL,
  REQUIRE_ENV,
  posixShell,
  skipWithoutShell,
} from "./posix-shell.mjs";

const ABSENT = ["kervan-no-such-shell"];
const moduleUrl = new URL("./posix-shell.mjs", import.meta.url).href;
const fn = () => {};

/** Registrar stand-in that records each call instead of running it. */
function recorder() {
  const calls = [];
  const record =
    (via) =>
    (name, ...rest) =>
      calls.push({ name, via, rest });
  const register = record("test");
  // All three forms exist on node:test's `test`, and the wrapper must not treat
  // them alike: `.only` runs its case, `.skip`/`.todo` never do.
  register.only = record("only");
  register.skip = record("skip");
  register.todo = record("todo");
  return { calls, register };
}

describe("posixShell", () => {
  test("an absent candidate resolves to null instead of throwing", () => {
    assert.equal(posixShell(ABSENT), null);
  });

  test("finds bash on this host (skipped where it is absent)", (t) => {
    // This file is what the other suites ask, so it must not assume bash; on a
    // bash-less host it reports the skip it hands out.
    const shell = posixShell();
    if (!shell) return t.skip(NO_SHELL);
    assert.equal(shell, "bash");
  });

  test("the cache is per candidate list, so a probe cannot poison it", (t) => {
    assert.equal(posixShell(ABSENT), null);
    const shell = posixShell();
    if (!shell) return t.skip(NO_SHELL);
    assert.equal(shell, "bash");
  });

  test("the probe never throws, even when CI demands a shell", () => {
    const previous = process.env[REQUIRE_ENV];
    process.env[REQUIRE_ENV] = "1";
    try {
      assert.equal(posixShell(ABSENT), null);
    } finally {
      if (previous === undefined) delete process.env[REQUIRE_ENV];
      else process.env[REQUIRE_ENV] = previous;
    }
  });
});

describe("skipWithoutShell", () => {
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
    skipWithoutShell(register, null, { strict: false })("skipped", fn);
    assert.deepEqual(calls[0].rest, [{ skip: NO_SHELL }, fn]);
  });

  test("without a shell, other options are kept and the skip is added", () => {
    const { calls, register } = recorder();
    skipWithoutShell(register, null, { strict: false })(
      "concurrent",
      { concurrency: 2 },
      fn,
    );
    assert.deepEqual(calls[0].rest, [{ concurrency: 2, skip: NO_SHELL }, fn]);
  });

  test("a case that is already skipped or todo keeps its own reason", () => {
    const { calls, register } = recorder();
    skipWithoutShell(register, null, { strict: false })(
      "mine",
      { skip: "my reason" },
      fn,
    );
    skipWithoutShell(register, null, { strict: false })(
      "later",
      { todo: "later" },
      fn,
    );
    assert.deepEqual(calls[0].rest, [{ skip: "my reason" }, fn]);
    assert.deepEqual(calls[1].rest, [{ todo: "later" }, fn]);
  });

  test("a caller-supplied shell is exempt from the CI guard", () => {
    // Regression (#832 review): CI sets the strict env var, and this suite
    // hands in `null` on purpose to exercise the skip branch. Reading the env
    // var unconditionally made CI red on the first run of the guard it
    // introduced, so a caller-supplied shell must not consult it.
    const { calls, register } = recorder();
    const previous = process.env[REQUIRE_ENV];
    process.env[REQUIRE_ENV] = "1";
    try {
      skipWithoutShell(register, null, { strict: false })("mine", fn);
      assert.deepEqual(calls[0].rest, [{ skip: NO_SHELL }, fn]);
    } finally {
      if (previous === undefined) delete process.env[REQUIRE_ENV];
      else process.env[REQUIRE_ENV] = previous;
    }
  });

  test("the ambient probe throws in CI when the host has no shell", () => {
    // The throwing branch cannot be reached on a host that has bash, so it is
    // exercised in a child process with a PATH that resolves no shell at all.
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "kervan-noshell-"));
    try {
      const script = [
        `import { skipWithoutShell } from ${JSON.stringify(moduleUrl)};`,
        "const register = () => {};",
        "let threw = false;",
        "try {",
        "  skipWithoutShell(register);",
        "} catch (error) {",
        `  threw = String(error.message).includes(${JSON.stringify(REQUIRE_ENV)});`,
        "}",
        "process.exit(threw ? 0 : 1);",
      ].join("\n");
      const child = spawnSync(
        process.execPath,
        ["--input-type=module", "-e", script],
        {
          encoding: "utf8",
          env: {
            ...process.env,
            PATH: dir,
            [REQUIRE_ENV]: "1",
          },
        },
      );
      assert.equal(child.status, 0, child.stderr);
    } finally {
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  test("`.only` is wrapped too, so a only-ed case cannot run without bash", () => {
    // Forwarding `.only` raw let a `test.only("…")` in a wrapped suite execute
    // its body on a bash-less host — the exact spawnSync ENOENT #826 is about
    // (#832 review).
    const { calls, register } = recorder();
    const wrapped = skipWithoutShell(register, null, { strict: false });
    wrapped.only("only case", fn);
    wrapped.only("only case with options", { concurrency: 1 }, fn);
    assert.equal(calls[0].via, "only");
    assert.deepEqual(calls[0].rest, [{ skip: NO_SHELL }, fn]);
    assert.deepEqual(calls[1].rest, [{ concurrency: 1, skip: NO_SHELL }, fn]);
  });

  test("`.skip` and `.todo` are forwarded untouched", () => {
    // They never run their body, so the author's own reason is the better one.
    const { register } = recorder();
    const wrapped = skipWithoutShell(register, null, { strict: false });
    assert.equal(wrapped.skip, register.skip);
    assert.equal(wrapped.todo, register.todo);
  });

  test("`{ skip: false }` is not a skip, so it still gets the shell reason", () => {
    // `skip: cond && "reason"` is a shape authors write; presence-testing it
    // registered the case unskipped and it ran without bash (#832 review).
    const { calls, register } = recorder();
    skipWithoutShell(register, null, { strict: false })(
      "conditional",
      { skip: false, concurrency: 2 },
      fn,
    );
    assert.deepEqual(calls[0].rest, [{ skip: NO_SHELL, concurrency: 2 }, fn]);
  });
});
