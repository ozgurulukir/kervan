// End-to-end test of the pre-push hook's decision (#1356).
//
//   node --test scripts/pre-push-hook.test.mjs
//
// The hook is POSIX shell inside git's hook path, so nothing else exercises it: a
// change that drops the tooling self-tests from a `scripts/` push, or that stops
// checking everything when the merge-base is unknown, leaves every other suite
// green. This runs the real `.husky/pre-push` in a throwaway git repo with
// argv-logging `node`, `npm`, `cargo` (and optional `cargo-nextest`) shims first
// on PATH, so the gate decisions are observable without running a real gate — a
// real `cargo test` is minutes and a real `cargo nextest` may not be installed.
//
// The hook's own `sh` is a prerequisite: on a host without a POSIX shell every
// case reports a skip with the reason, the same policy as the other shell suites
// (#826). CI installs bash and stays the authority.

import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { after, test } from "node:test";
import { posixShell, skipWithoutShell } from "./posix-shell.mjs";

const ROOT = path.resolve(import.meta.dirname, "..");
const HOOK = path.join(ROOT, ".husky/pre-push");
const ZERO = "0".repeat(40);

/** Whole invocations, exactly as the shims log them. */
const RATCHET = "node scripts/check-file-length.mjs";
const SELF_TESTS = "node --test scripts/*.test.mjs";
const IPC = "npm test -w kervan-ipc";
const CARGO_TEST = "cargo test --workspace --locked --no-fail-fast";
const CARGO_DOC = "cargo test --workspace --locked --doc";
const NEXTEST = "cargo nextest run --workspace --locked --no-fail-fast";

const hookTest = skipWithoutShell(test);
const fixtures = [];

after(() => {
  for (const dir of fixtures) fs.rmSync(dir, { recursive: true, force: true });
});

function git(cwd, ...args) {
  const result = spawnSync("git", args, { cwd, encoding: "utf8" });
  assert.equal(
    result.status,
    0,
    `git ${args.join(" ")} failed: ${result.stderr}`,
  );
  return result.stdout.trim();
}

/**
 * A throwaway repo plus the shims that stand in for the real gates.
 *
 * `git commit` is pinned against the host's global config (identity and signing)
 * so the fixture behaves the same on a machine with `commit.gpgsign=true`, and
 * no remote is configured — which is exactly what makes the "new remote branch,
 * merge-base unknown" branch reachable.
 */
function fixture({ nextest = false } = {}) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "pre-push-hook-"));
  fixtures.push(dir);
  const bin = path.join(dir, "shim-bin");
  const log = path.join(dir, "shim.log");
  fs.mkdirSync(bin);
  for (const name of [
    "node",
    "npm",
    "cargo",
    ...(nextest ? ["cargo-nextest"] : []),
  ]) {
    // Each shim records "<name> <argv…>" and succeeds, so a case asserts on the
    // gate invocation itself. The log path is single-quoted: a mkdtemp path
    // holds no quote or `$`.
    fs.writeFileSync(
      path.join(bin, name),
      `#!/bin/sh\nprintf '%s\\n' "${name} $*" >> '${log}'\nexit 0\n`,
      { mode: 0o755 },
    );
  }
  git(dir, "init", "--quiet");
  const repo = {
    dir,
    /** Commits `files` (path -> contents) and returns the new HEAD sha. */
    commit(message, files) {
      for (const [file, contents] of Object.entries(files)) {
        const full = path.join(dir, file);
        fs.mkdirSync(path.dirname(full), { recursive: true });
        fs.writeFileSync(full, contents ?? `${message}\n`);
      }
      git(dir, "add", "-A");
      git(
        dir,
        "-c",
        "user.email=test@example.com",
        "-c",
        "user.name=test",
        "-c",
        "commit.gpgsign=false",
        "commit",
        "--quiet",
        "-m",
        message,
      );
      return git(dir, "rev-parse", "HEAD");
    },
    invocations() {
      if (!fs.existsSync(log)) return [];
      return fs.readFileSync(log, "utf8").split("\n").filter(Boolean);
    },
    /** Feeds one ref update to the hook, as git does, and reports what it did. */
    push(localSha, remoteSha, { skip = false } = {}) {
      const before = repo.invocations().length;
      const result = spawnSync(posixShell() ?? "sh", [HOOK], {
        cwd: dir,
        encoding: "utf8",
        input: `refs/heads/main ${localSha} refs/heads/main ${remoteSha}\n`,
        env: {
          ...process.env,
          PATH: `${bin}${path.delimiter}${process.env.PATH ?? ""}`,
          SKIP_HOOKS: skip ? "1" : "0",
        },
      });
      return {
        status: result.status,
        stdout: result.stdout ?? "",
        stderr: result.stderr ?? "",
        invocations: repo.invocations().slice(before),
      };
    },
  };
  return repo;
}

/** A repo whose base commit is a docs-only commit, as every real history starts. */
function repoWithBase(options) {
  const repo = fixture(options);
  const base = repo.commit("base", { "docs/base.md": "base\n" });
  return { repo, base };
}

hookTest("a docs-only push runs the ratchet and nothing else", () => {
  const { repo, base } = repoWithBase();
  const tip = repo.commit("docs", { "docs/guide.md": "docs\n" });
  const { status, stdout, invocations } = repo.push(tip, base);
  assert.equal(status, 0, stdout);
  // The ratchet is unconditional — it decides whether a push may grow the tree.
  assert.deepEqual(invocations, [RATCHET]);
  assert.match(stdout, /rust=0 ts=0 scripts=0/);
  assert.match(stdout, /no Rust changes in this push/);
});

hookTest("a push touching the tooling surface runs the self-tests", () => {
  // `.husky/` is the important one: a change to the hook has to run the guard
  // that reads the hook (scripts/cargo-locked.test.mjs), and a package.json
  // rewrite is what moves a gate between npm scripts (#1356).
  for (const file of [
    ".husky/pre-push",
    "scripts/thing.mjs",
    "ui/package.json",
    ".github/workflows/ci.yml",
  ]) {
    const { repo, base } = repoWithBase();
    const tip = repo.commit("tooling", { [file]: "x\n" });
    const { status, stdout, invocations } = repo.push(tip, base);
    assert.equal(status, 0, `${file}: ${stdout}`);
    assert.ok(
      invocations.includes(SELF_TESTS),
      `${file} must run the tooling self-tests, got ${JSON.stringify(invocations)}`,
    );
    // Rust is untouched, so the expensive suite stays out of a tooling push.
    assert.deepEqual(
      invocations.filter((line) => line.startsWith("cargo")),
      [],
      file,
    );
    assert.match(stdout, /scripts=1/, file);
  }
});

hookTest(
  "a push that changes neither the tooling nor Rust skips the self-tests",
  () => {
    for (const file of ["docs/guide.md", "ui/src/app.tsx"]) {
      const { repo, base } = repoWithBase();
      const tip = repo.commit("front-end", { [file]: "x\n" });
      const { status, stdout, invocations } = repo.push(tip, base);
      assert.equal(status, 0, `${file}: ${stdout}`);
      assert.deepEqual(invocations.includes(SELF_TESTS), false, file);
      assert.match(stdout, /scripts=0/, file);
    }
    // …while a TS/JS change does pull in the shared IPC suite (pre-existing
    // behaviour: the ts pattern covers .mjs too), and only a tooling change pulls
    // in the self-tests.
    const { repo, base } = repoWithBase();
    const tip = repo.commit("ui", { "ui/src/app.tsx": "x\n" });
    assert.deepEqual(repo.push(tip, base).invocations, [RATCHET, IPC]);
  },
);

hookTest("a Rust push runs nextest and the doctests it cannot run", () => {
  const { repo, base } = repoWithBase({ nextest: true });
  const tip = repo.commit("rust", {
    "kervan-core/src/thing.rs": "fn f() {}\n",
  });
  const { status, stdout, invocations } = repo.push(tip, base);
  assert.equal(status, 0, stdout);
  assert.deepEqual(invocations, [RATCHET, NEXTEST, CARGO_DOC]);
  // The `cargo-nextest` shim is never executed: the hook resolves the subcommand
  // through cargo, so "is it installed" and "can cargo run it" cannot disagree.
  assert.ok(!invocations.some((line) => line.startsWith("cargo-nextest")));
});

hookTest("without cargo-nextest the serial cargo test runs instead", () => {
  const { repo, base } = repoWithBase();
  const tip = repo.commit("rust", {
    "kervan-core/src/thing.rs": "fn f() {}\n",
  });
  const { status, stdout, invocations } = repo.push(tip, base);
  assert.equal(status, 0, stdout);
  // No separate --doc step here: `cargo test` already runs doctests.
  assert.deepEqual(invocations, [RATCHET, CARGO_TEST]);
});

hookTest("an unknown merge-base checks everything, not nothing", () => {
  // The branch that cannot be reached by a normal push: `git merge-base` cannot
  // answer, so every flag has to be set — including the tooling one, or a
  // docs-shaped push would silently skip the guards (#1356).
  const { repo } = repoWithBase();
  const tip = repo.commit("docs", { "docs/guide.md": "docs\n" });
  const { status, stdout, invocations } = repo.push(tip, ZERO);
  assert.equal(status, 0, stdout);
  assert.match(stdout, /rust=1 ts=1 scripts=1/);
  assert.deepEqual(invocations, [RATCHET, SELF_TESTS, IPC, CARGO_TEST]);
});

hookTest("SKIP_HOOKS=1 exits before any gate", () => {
  const { repo } = repoWithBase();
  const tip = repo.commit("docs", { "docs/guide.md": "docs\n" });
  const { status, stdout, invocations } = repo.push(tip, ZERO, { skip: true });
  assert.equal(status, 0, stdout);
  assert.deepEqual(invocations, []);
  assert.match(stdout, /skipped \(SKIP_HOOKS=1\)/);
});

hookTest("a pushed path with shell metacharacters stays data (#473)", () => {
  const { repo } = repoWithBase();
  const hostile = "docs/evil$(touch PWNED).md";
  const tip = repo.commit("hostile", { [hostile]: "x\n" });
  const { status, invocations } = repo.push(tip, ZERO);
  assert.equal(status, 0);
  // The name is only ever compared, so it reaches no command line and no shell.
  assert.deepEqual(
    invocations.filter((line) => line.includes("PWNED")),
    [],
  );
  assert.equal(fs.existsSync(path.join(repo.dir, "PWNED")), false);
});
