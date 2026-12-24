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
// The fixture pins everything the hook could otherwise inherit from the host: a
// `HOME` holding an installed `cargo-nextest`, a git config with a
// `core.hooksPath`, an ambient `GIT_DIR` from running inside a hook. Without
// that, a machine that follows CONTRIBUTING's `cargo install cargo-nextest`
// advice would turn this suite red, and the example tests would run operator
// hooks (#1356 review).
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
import { skipWithoutShell } from "./posix-shell.mjs";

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
/** Probe line the cargo shim writes: was `cargo-nextest` on PATH at that moment? */
const REACHABLE = "probe nextest=reachable";
const ABSENT = "probe nextest=absent";

const hookTest = skipWithoutShell(test);
const fixtures = [];

after(() => {
  for (const dir of fixtures) fs.rmSync(dir, { recursive: true, force: true });
});

function git(cwd, args, env) {
  const result = spawnSync("git", args, { cwd, encoding: "utf8", env });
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
 * `nextest` selects where cargo-nextest appears, which is exactly what the hook
 * probes: `"path"` (on PATH, the ordinary install), `"home"` (only in
 * `$HOME/.cargo/bin`, the fallback that has to extend PATH so cargo can find the
 * subcommand) and `"absent"` (not installed).
 */
function fixture({ nextest = "absent", fail = [] } = {}) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "pre-push-hook-"));
  fixtures.push(dir);
  const bin = path.join(dir, "shim-bin");
  const home = path.join(dir, "home");
  const gitconfig = path.join(dir, "gitconfig");
  const log = path.join(dir, "shim.log");
  fs.mkdirSync(bin);
  fs.mkdirSync(home);
  // An empty global config of its own, never the operator's.
  fs.writeFileSync(gitconfig, "");

  /** An argv-logging shim, failing when `fail` names it. */
  const shim = (target, name) => {
    fs.writeFileSync(
      target,
      [
        "#!/bin/sh",
        // The cargo shim also records whether cargo-nextest is reachable on PATH
        // *at invocation time* — the only observable proof that the hook's
        // `$HOME/.cargo/bin` fallback really extends PATH.
        name === "cargo"
          ? `if command -v cargo-nextest >/dev/null 2>&1; then printf '%s\\n' "${REACHABLE}" >> '${log}'; else printf '%s\\n' "${ABSENT}" >> '${log}'; fi`
          : null,
        `printf '%s\\n' "${name} $*" >> '${log}'`,
        `exit ${fail.includes(name) ? 1 : 0}`,
        "",
      ]
        .filter(Boolean)
        .join("\n"),
      { mode: 0o755 },
    );
  };
  for (const name of ["node", "npm", "cargo"]) shim(path.join(bin, name), name);
  if (nextest !== "absent") {
    const where = nextest === "path" ? bin : path.join(home, ".cargo", "bin");
    fs.mkdirSync(where, { recursive: true });
    shim(path.join(where, "cargo-nextest"), "cargo-nextest");
  }

  const env = () => {
    // A PATH of our own: the shims first, then the host's entries *minus* any
    // directory that exposes a real `cargo-nextest`. The hook probes PATH, so a
    // developer who followed CONTRIBUTING's install advice would otherwise flip
    // this fixture into the nextest branch and turn the suite red (#1356 review).
    const hostPath = (process.env.PATH ?? "")
      .split(path.delimiter)
      .filter(
        (entry) => entry && !fs.existsSync(path.join(entry, "cargo-nextest")),
      );
    const built = { ...process.env, HOME: home };
    // Every GIT_* variable describes the repo being pushed — GIT_DIR and
    // GIT_COMMON_DIR in a linked worktree, GIT_INDEX_FILE, the GIT_CONFIG_KEY_*
    // env config. The fixture must inherit none of them, or its own commits land
    // in the operator's repository (#1356 review), and it pins its own git
    // config so no host `core.hooksPath` can run a hook inside them.
    for (const name of Object.keys(built)) {
      if (name.startsWith("GIT_")) delete built[name];
    }
    built.PATH = [bin, ...hostPath].join(path.delimiter);
    built.GIT_CONFIG_GLOBAL = gitconfig;
    built.GIT_CONFIG_NOSYSTEM = "1";
    return built;
  };

  const lines = () => {
    if (!fs.existsSync(log)) return [];
    return fs.readFileSync(log, "utf8").split("\n").filter(Boolean);
  };

  git(dir, ["init", "--quiet"], env());

  const repo = {
    dir,
    /** Commits `files` (path -> contents) and returns the new HEAD sha. */
    commit(message, files) {
      for (const [file, contents] of Object.entries(files)) {
        const full = path.join(dir, file);
        fs.mkdirSync(path.dirname(full), { recursive: true });
        fs.writeFileSync(full, contents ?? `${message}\n`);
      }
      return repo.commitAll(message);
    },
    /** Commits whatever the work tree already holds. */
    commitAll(message) {
      const pinned = env();
      git(dir, ["add", "-A"], pinned);
      git(
        dir,
        [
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
        ],
        pinned,
      );
      return git(dir, ["rev-parse", "HEAD"], pinned);
    },
    probes: () => lines().filter((line) => line.startsWith("probe ")),
    invocations: () => lines().filter((line) => !line.startsWith("probe ")),
    nextestReachable: () => lines().includes(REACHABLE),
    /** Feeds one ref update to the hook, as git does, and reports what it did. */
    push(localSha, remoteSha, { skip = false } = {}) {
      const before = lines().length;
      // Husky runs a hook as `sh -e "$hook"` (see the generated `.husky/_/h`), so
      // the fixture runs it the same way rather than through the bash that
      // posix-shell.mjs probes for the `*.sh` gates: a construct that only works
      // in bash has to fail here (#1356 review).
      const result = spawnSync("sh", ["-e", HOOK], {
        cwd: dir,
        encoding: "utf8",
        input: `refs/heads/main ${localSha} refs/heads/main ${remoteSha}\n`,
        env: { ...env(), SKIP_HOOKS: skip ? "1" : "0" },
      });
      return {
        status: result.status,
        stdout: result.stdout ?? "",
        stderr: result.stderr ?? "",
        invocations: lines()
          .slice(before)
          .filter((l) => !l.startsWith("probe ")),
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

/** Sets env vars for the duration of `body`, restoring (or deleting) them after. */
function withEnv(patch, body) {
  const saved = new Map(
    Object.keys(patch).map((key) => [key, process.env[key]]),
  );
  Object.assign(process.env, patch);
  try {
    body();
  } finally {
    for (const [key, value] of saved) {
      if (value === undefined) delete process.env[key];
      else process.env[key] = value;
    }
  }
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
  // `.husky/` matters most — a change to the hook has to run the guard that reads
  // the hook — and a `package.json` rewrite is what moves a gate between npm
  // scripts. The rest are the files the other suites read, which the old
  // unconditional run covered and a `scripts/`-only pattern would not (#1356
  // review).
  for (const file of [
    ".husky/pre-push",
    "scripts/thing.mjs",
    "ui/package.json",
    ".github/workflows/ci.yml",
    "install.sh",
    "install.ps1",
    "start.sh",
    "Makefile",
    "rust-toolchain.toml",
    ".nvmrc",
    "package-lock.json",
    "lint-staged.config.js",
    "deploy/windows/verify-install.ps1",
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
  "a tooling file moved out of scripts/ still runs the self-tests",
  () => {
    // git's rename detection reports only the destination path, so a push that
    // moves a file out of `scripts/` would classify as an unrelated `tools/…`
    // change. The hook asks for `--no-renames`, so both paths are seen (#1356
    // review).
    const { repo } = repoWithBase();
    const withTool = repo.commit("tooling", { "scripts/tool.mjs": "x\n" });
    fs.mkdirSync(path.join(repo.dir, "tools"), { recursive: true });
    fs.renameSync(
      path.join(repo.dir, "scripts/tool.mjs"),
      path.join(repo.dir, "tools/tool.txt"),
    );
    const renamed = repo.commitAll("move the tool out of scripts/");
    const { status, stdout, invocations } = repo.push(renamed, withTool);
    assert.equal(status, 0, stdout);
    assert.match(stdout, /scripts=1/);
    assert.ok(invocations.includes(SELF_TESTS), JSON.stringify(invocations));
  },
);

hookTest(
  "a non-ASCII path is classified, not C-quoted past the patterns",
  () => {
    // `git diff --name-only` prints `"scripts/caf\303\251.mjs"` for
    // `scripts/café.mjs`, which matches neither a prefix nor a `.mjs$` suffix — the
    // listing has to be read NUL-delimited (-z) for these to be seen at all.
    const { repo, base } = repoWithBase();
    const tip = repo.commit("unicode", {
      "scripts/café.mjs": "x\n",
      "kervan-core/src/érror.rs": "fn f() {}\n",
    });
    const { status, stdout, invocations } = repo.push(tip, base);
    assert.equal(status, 0, stdout);
    assert.match(stdout, /rust=1 ts=1 scripts=1/);
    assert.ok(invocations.includes(SELF_TESTS), JSON.stringify(invocations));
    assert.ok(invocations.includes(CARGO_TEST), JSON.stringify(invocations));
  },
);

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

hookTest(
  "cargo-nextest is used from PATH, from $HOME/.cargo/bin, or not at all",
  () => {
    for (const [mode, expected] of [
      ["path", [RATCHET, NEXTEST, CARGO_DOC]],
      ["home", [RATCHET, NEXTEST, CARGO_DOC]],
      ["absent", [RATCHET, CARGO_TEST]],
    ]) {
      const { repo, base } = repoWithBase({ nextest: mode });
      const tip = repo.commit("rust", {
        "kervan-core/src/thing.rs": "fn f() {}\n",
      });
      const { status, stdout, invocations } = repo.push(tip, base);
      assert.equal(status, 0, `${mode}: ${stdout}`);
      assert.deepEqual(invocations, expected, mode);
      // `"home"` also proves the hook extended PATH: cargo could only resolve the
      // subcommand because `$HOME/.cargo/bin` was prepended for the invocation.
      assert.equal(
        repo.nextestReachable(),
        mode !== "absent",
        `${mode}: cargo-nextest reachability`,
      );
      // The `cargo-nextest` shim is never executed: the hook resolves the
      // subcommand through cargo, so "is it installed" and "can cargo run it"
      // cannot disagree.
      assert.ok(
        !invocations.some((line) => line.startsWith("cargo-nextest")),
        mode,
      );
    }
  },
);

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

hookTest("a failed path enumeration checks everything, not nothing", () => {
  // `git diff` failing (here: an object the repo does not have) used to be
  // swallowed by `|| true`, and an empty list reads as a clean push — every gate
  // except the ratchet would be skipped. It now sets unknown=1 (#1356 review).
  const { repo, base } = repoWithBase();
  const missing = "1234567890abcdef1234567890abcdef12345678";
  const { status, stdout, invocations } = repo.push(missing, base);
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
  const { repo, base } = repoWithBase();
  // A normal remote/tip pair, so the path really goes through the classification
  // greps; `.rs` so it also reaches the Rust gate rather than exiting early.
  const hostile = "kervan-core/src/ev;l$(touch PWNED).rs";
  const tip = repo.commit("hostile", { [hostile]: "fn f() {}\n" });
  const { status, stdout, invocations } = repo.push(tip, base);
  assert.equal(status, 0, stdout);
  assert.match(stdout, /rust=1/, stdout);
  // The name is only ever compared, so it reaches no command line and no shell.
  assert.deepEqual(
    invocations.filter((line) => line.includes("PWNED")),
    [],
  );
  assert.equal(fs.existsSync(path.join(repo.dir, "PWNED")), false);
  // The space in the name survived the NUL/lines round-trip as one path.
  assert.deepEqual(invocations, [RATCHET, CARGO_TEST]);
});

hookTest("the fixture ignores the host's HOME and git config", () => {
  // The pinning is the property: an installed cargo-nextest under the host HOME
  // must not flip the fixture into the nextest path, and a host `core.hooksPath`
  // must not run operator hooks inside the fixture's own commits (#1356 review).
  const hostile = fs.mkdtempSync(path.join(os.tmpdir(), "pre-push-hostile-"));
  fixtures.push(hostile);
  const hooks = path.join(hostile, "hooks");
  const marker = path.join(hostile, "PWNED");
  fs.mkdirSync(hooks);
  fs.writeFileSync(
    path.join(hooks, "pre-commit"),
    `#!/bin/sh\ntouch '${marker}'\n`,
    {
      mode: 0o755,
    },
  );
  const hostConfig = path.join(hostile, "gitconfig");
  fs.writeFileSync(hostConfig, `[core]\n\thooksPath = ${hooks}\n`);
  const cargoBin = path.join(hostile, "home", ".cargo", "bin");
  fs.mkdirSync(cargoBin, { recursive: true });
  const executable = (target) =>
    fs.writeFileSync(target, "#!/bin/sh\nexit 0\n", { mode: 0o755 });
  executable(path.join(cargoBin, "cargo-nextest"));
  // …and one on the host PATH: the other way cargo-nextest can be present, and
  // the one a filtered PATH has to drop (#1356 review).
  const onPath = path.join(hostile, "nextest-on-path");
  fs.mkdirSync(onPath);
  executable(path.join(onPath, "cargo-nextest"));

  withEnv(
    {
      HOME: path.join(hostile, "home"),
      GIT_CONFIG_GLOBAL: hostConfig,
      PATH: `${onPath}${path.delimiter}${process.env.PATH ?? ""}`,
    },
    () => {
      const { repo, base } = repoWithBase();
      const tip = repo.commit("rust", {
        "kervan-core/src/thing.rs": "fn f() {}\n",
      });
      const { status, stdout, invocations } = repo.push(tip, base);
      assert.equal(status, 0, stdout);
      assert.deepEqual(invocations, [RATCHET, CARGO_TEST]);
      assert.equal(repo.nextestReachable(), false);
      assert.equal(
        fs.existsSync(marker),
        false,
        "a host git hook ran in the fixture",
      );
    },
  );
});

hookTest("a failing gate fails the push", () => {
  // Every shim exits 0 by default, so without these cases a hook whose
  // `|| exit 1` guards were downgraded to `|| true` would still pass the whole
  // suite — and a gate that cannot block a push is not a gate (#1356 review).
  const ratchet = (() => {
    const { repo, base } = repoWithBase({ fail: ["node"] });
    const tip = repo.commit("docs", { "docs/guide.md": "docs\n" });
    return repo.push(tip, base);
  })();
  assert.notEqual(ratchet.status, 0, "a failed ratchet must fail the push");
  // Nothing runs after it: the ratchet is the gate that decides whether a push
  // may grow the tree.
  assert.deepEqual(ratchet.invocations, [RATCHET]);

  const rust = (() => {
    const { repo, base } = repoWithBase({ fail: ["cargo"] });
    const tip = repo.commit("rust", {
      "kervan-core/src/thing.rs": "fn f() {}\n",
    });
    return repo.push(tip, base);
  })();
  assert.notEqual(rust.status, 0, "a failed Rust suite must fail the push");
  assert.deepEqual(rust.invocations, [RATCHET, CARGO_TEST]);
});

hookTest("an inherited GIT_DIR cannot commit into another repository", () => {
  // git exports GIT_DIR to a hook when the push comes from a linked worktree. The
  // fixture's own `git init/add/commit` used to inherit it, so a real push could
  // commit the fixture's files into the operator's branch and leave the shared
  // config `bare` (#1356 review).
  const decoy = fs.mkdtempSync(path.join(os.tmpdir(), "pre-push-decoy-"));
  fixtures.push(decoy);
  assert.equal(spawnSync("git", ["init", "--quiet", decoy]).status, 0);
  const decoyCommits = () =>
    spawnSync("git", ["-C", decoy, "rev-list", "--all", "--count"], {
      encoding: "utf8",
    }).stdout.trim();

  assert.equal(decoyCommits(), "0");
  withEnv({ GIT_DIR: path.join(decoy, ".git") }, () => {
    const { repo, base } = repoWithBase();
    const tip = repo.commit("docs", { "docs/guide.md": "docs\n" });
    const { status, invocations } = repo.push(tip, base);
    assert.equal(status, 0);
    assert.deepEqual(invocations, [RATCHET]);
  });
  assert.equal(
    decoyCommits(),
    "0",
    "the fixture committed into the decoy repo",
  );
});
