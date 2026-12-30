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

/** The real path of `name` on the host PATH, or null. */
function onHostPath(name) {
  for (const dir of (process.env.PATH ?? "").split(path.delimiter)) {
    if (!dir) continue;
    const candidate = path.join(dir, name);
    try {
      if (fs.statSync(candidate).isFile()) {
        fs.accessSync(candidate, fs.constants.X_OK);
        return candidate;
      }
    } catch {
      // Not this directory; keep looking.
    }
  }
  return null;
}

/** POSIX single-quoting for a path that ends up in a generated wrapper script. */
function quote(value) {
  return `'${value.replaceAll("'", "'\\''")}'`;
}

/** Tools the hook — and git itself — need inside the fixture's own bin. */
const NEEDED_TOOLS = [
  "sh",
  "bash",
  "git",
  "date",
  "mktemp",
  "tr",
  "grep",
  "rm",
  "cat",
  "dirname",
  "basename",
  "env",
  "sed",
  "awk",
];

/**
 * The parent environment with every `GIT_*` variable removed.
 *
 * Those variables describe the repository being pushed: `GIT_DIR` and
 * `GIT_COMMON_DIR` in a linked worktree, `GIT_INDEX_FILE`, and the
 * `GIT_CONFIG_COUNT`/`GIT_CONFIG_KEY_*` env config. A hook inherits them, so a
 * fixture that does the same commits into the operator's repository: the round-one
 * review reproduced a real push that added the fixture's files to the branch and
 * left the shared config `bare`. Every git call here goes through this, including
 * the ones a test makes to set itself up (#1356 review).
 */
function sanitizedEnv(extra = {}) {
  const built = { ...process.env, ...extra };
  for (const name of Object.keys(built)) {
    if (name.startsWith("GIT_")) delete built[name];
  }
  return built;
}

/**
 * A throwaway repo plus the shims that stand in for the real gates.
 *
 * `nextest` selects where cargo-nextest appears, which is exactly what the hook
 * probes: `"path"` (on PATH, the ordinary install), `"home"` (only in
 * `$HOME/.cargo/bin`, the fallback that has to extend PATH so cargo can find the
 * subcommand) and `"absent"` (not installed).
 *
 * The hook runs with `PATH` set to the fixture's own bin directory and nothing
 * else, so no host directory is searched at all: a `cargo-nextest` installed
 * anywhere on the operator's PATH cannot flip this fixture into the nextest
 * branch. The tools the hook needs are linked into that directory by real path.
 * Filtering the host PATH instead — dropping each directory that holds a
 * `cargo-nextest` — both missed nextest where several tools share a directory and
 * could drop the directory holding `git`/`sh`, which broke the fixture with
 * ENOENT (#1356 review).
 */
function fixture({
  nextest = "absent",
  fail = [],
  gitInitOnCargo = false,
} = {}) {
  // `fail` is a list of `[tool, argvSubstring]` pairs — see the shim below.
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

  /**
   * An argv-logging shim. A `fail` rule `[tool, substring]` makes the shim exit 1
   * when its arguments contain that substring — matching on the arguments and not
   * only on the tool name, because `node` serves both the ratchet and the
   * self-tests and `cargo` serves the fallback, nextest and the `--doc` step.
   * Without that, `|| exit 1` could be dropped from any of those four gates with
   * the suite still green (#1356 review).
   */
  const shim = (target, name) => {
    const guards = fail
      .filter(([tool]) => tool === name)
      .map(([, match]) => `case "$*" in *${quote(match)}*) exit 1 ;; esac`);
    fs.writeFileSync(
      target,
      [
        "#!/bin/sh",
        // The cargo shim also records whether cargo-nextest is reachable on PATH
        // *at invocation time* — the only observable proof that the hook's
        // `$HOME/.cargo/bin` fallback really extends PATH.
        name === "cargo"
          ? `if command -v cargo-nextest >/dev/null 2>&1; then printf '%s\\n' "${REACHABLE}" >> ${quote(log)}; else printf '%s\\n' "${ABSENT}" >> ${quote(log)}; fi`
          : null,
        // #1552: the Rust suite's fixtures create throwaway repos with `git init`.
        // With a git context inherited from the hook those inits land in the
        // shared gitdir instead and flip `core.bare` on the real checkout.
        gitInitOnCargo && name === "cargo"
          ? `d=$(mktemp -d) && git init -q "$d" >/dev/null 2>&1 || true`
          : null,
        `printf '%s\\n' "${name} $*" >> ${quote(log)}`,
        ...guards,
        "exit 0",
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

  // The hook's whole world: its own bin directory, holding the argv-logging
  // shims for node/npm/cargo plus a real-path link to every tool the hook and
  // git need (see NEEDED_TOOLS). `git` is a wrapper rather than a symlink,
  // because git derives its exec-path from its own binary.
  for (const tool of NEEDED_TOOLS) {
    const real = onHostPath(tool);
    if (!real) continue;
    const target = path.join(bin, tool);
    if (tool === "git") {
      fs.writeFileSync(target, `#!/bin/sh\nexec ${quote(real)} "$@"\n`, {
        mode: 0o755,
      });
    } else {
      fs.symlinkSync(real, target);
    }
  }

  const env = () =>
    sanitizedEnv({
      HOME: home,
      // git reads `$XDG_CONFIG_HOME/git/ignore` even with GIT_CONFIG_GLOBAL set,
      // so an ignore file holding `*.mjs`/`.nvmrc` would hide files from the
      // suites' own scans (#1356 review).
      XDG_CONFIG_HOME: path.join(home, ".config"),
      PATH: bin,
      GIT_CONFIG_GLOBAL: gitconfig,
      GIT_CONFIG_NOSYSTEM: "1",
    });

  const lines = () => {
    if (!fs.existsSync(log)) return [];
    return fs.readFileSync(log, "utf8").split("\n").filter(Boolean);
  };

  git(dir, ["init", "--quiet"], env());

  const repo = {
    dir,
    /** Runs git in the fixture's sanitized environment. */
    git: (args, cwd = dir) => git(cwd, args, env()),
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
    /**
     * Writes a `verify-all` receipt for `tree` into the fixture's checkout, as
     * `npm run verify-all` does (#1553). `ok: null` omits the `ok` line, which is
     * what a hand-edited or half-written file looks like.
     */
    receipt({
      tree,
      expires = Math.floor(Date.now() / 1000) + 3600,
      ok = 1,
      gates = 14,
    }) {
      const file = path.join(dir, ".kervan/verify-receipt");
      fs.mkdirSync(path.dirname(file), { recursive: true });
      fs.writeFileSync(
        file,
        `tree ${tree}\nexpires ${expires}\n${ok === null ? "" : `ok ${ok}\n`}gates ${gates}\n`,
      );
    },
    /** The fixture's sanitized environment, for git calls the test makes itself. */
    env: () => env(),
    probes: () => lines().filter((line) => line.startsWith("probe ")),
    invocations: () => lines().filter((line) => !line.startsWith("probe ")),
    nextestReachable: () => lines().includes(REACHABLE),
    /**
     * Feeds one ref update to the hook, as git does, and reports what it did.
     * `cwd`/`env` reproduce the context git hands a hook from a linked worktree
     * (`GIT_DIR` pointing into the shared gitdir, #1552).
     */
    push(
      localSha,
      remoteSha,
      { skip = false, cwd = dir, env: extra = {} } = {},
    ) {
      const before = lines().length;
      // Husky runs a hook as `sh -e "$hook"` (see the generated `.husky/_/h`), so
      // the fixture runs it the same way rather than through the bash that
      // posix-shell.mjs probes for the `*.sh` gates: a construct that only works
      // in bash has to fail here (#1356 review).
      const result = spawnSync("sh", ["-e", HOOK], {
        cwd,
        encoding: "utf8",
        input: `refs/heads/main ${localSha} refs/heads/main ${remoteSha}\n`,
        env: { ...env(), ...extra, SKIP_HOOKS: skip ? "1" : "0" },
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
    "CONTRIBUTING.md",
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

hookTest("the whole-tree scanner suites' inputs are covered", () => {
  // Four suites assert on inputs outside the named roots: check-shell.mjs lints
  // every tracked `*.sh`, check-lock-poisoning.mjs scans `kervan-core/src/**/*.rs`,
  // ui-case-collision.test.mjs walks `ui/src/**`, and ci-gates.test.mjs reads the
  // WhatsApp crypto patch helper. A `scripts/`-only pattern skipped all of them
  // (#1356 review).
  for (const file of [
    "ui/src/component.tsx",
    "kervan-core/src/thing.rs",
    "tools/extra.sh",
    "gateways/whatsapp/scripts/apply-crypto-patch.cjs",
    "deploy/windows/install.ps1",
  ]) {
    const { repo, base } = repoWithBase();
    const tip = repo.commit("source", { [file]: "x\n" });
    const { status, stdout, invocations } = repo.push(tip, base);
    assert.equal(status, 0, `${file}: ${stdout}`);
    assert.match(stdout, /scripts=1/, file);
    assert.ok(
      invocations.includes(SELF_TESTS),
      `${file} must run the tooling self-tests, got ${JSON.stringify(invocations)}`,
    );
  }
});

hookTest(
  "a push that changes neither the tooling nor Rust skips the self-tests",
  () => {
    const { repo, base } = repoWithBase();
    const tip = repo.commit("docs", { "docs/guide.md": "docs\n" });
    const { status, stdout, invocations } = repo.push(tip, base);
    assert.equal(status, 0, stdout);
    assert.deepEqual(invocations, [RATCHET]);
    assert.match(stdout, /scripts=0/);
    // …while a `ui/src` change does pull both in: the case-collision suite walks
    // that tree, and `.tsx` is TS/JS for the shared IPC suite. Only a docs-shaped
    // push is free.
    const ui = repoWithBase();
    const uiTip = ui.repo.commit("ui", { "ui/src/app.tsx": "x\n" });
    assert.deepEqual(ui.repo.push(uiTip, ui.base).invocations, [
      RATCHET,
      SELF_TESTS,
      IPC,
    ]);
  },
);

hookTest(
  "cargo-nextest is used from PATH, from $HOME/.cargo/bin, or not at all",
  () => {
    for (const [mode, expected] of [
      ["path", [RATCHET, SELF_TESTS, NEXTEST, CARGO_DOC]],
      ["home", [RATCHET, SELF_TESTS, NEXTEST, CARGO_DOC]],
      ["absent", [RATCHET, SELF_TESTS, CARGO_TEST]],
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
  assert.deepEqual(invocations, [RATCHET, SELF_TESTS, CARGO_TEST]);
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
  // …and one on the host PATH: the other way cargo-nextest can be present. The
  // hook must see neither, because the fixture gives it a PATH of its own.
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
      assert.deepEqual(invocations, [RATCHET, SELF_TESTS, CARGO_TEST]);
      assert.equal(repo.nextestReachable(), false);
      assert.equal(
        fs.existsSync(marker),
        false,
        "a host git hook ran in the fixture",
      );
    },
  );
});

hookTest("every gate fails the push when it fails", () => {
  // Every shim exits 0 by default, so without these cases a hook whose
  // `|| exit 1` guards were downgraded to `|| true` would still pass the whole
  // suite — and a gate that cannot block a push is not a gate. One case per gate,
  // including the ones a name-only shim cannot separate: `node` serves the ratchet
  // and the self-tests, `cargo` serves the fallback, nextest and `--doc`
  // (#1356 review).
  for (const { name, nextest, fail, file, expect } of [
    {
      name: "ratchet",
      fail: [["node", "check-file-length"]],
      file: "docs/guide.md",
      expect: [RATCHET],
    },
    {
      name: "self-tests",
      fail: [["node", "--test"]],
      file: "scripts/thing.mjs",
      expect: [RATCHET, SELF_TESTS],
    },
    {
      name: "kervan-ipc",
      fail: [["npm", "-w kervan-ipc"]],
      file: "ui/src/app.tsx",
      expect: [RATCHET, SELF_TESTS, IPC],
    },
    {
      name: "cargo test fallback",
      fail: [["cargo", "test --workspace --locked --no-fail-fast"]],
      file: "kervan-core/src/thing.rs",
      expect: [RATCHET, SELF_TESTS, CARGO_TEST],
    },
    {
      name: "cargo nextest",
      nextest: "path",
      fail: [["cargo", "nextest run"]],
      file: "kervan-core/src/thing.rs",
      expect: [RATCHET, SELF_TESTS, NEXTEST],
    },
    {
      name: "the --doc step",
      nextest: "path",
      fail: [["cargo", "--doc"]],
      file: "kervan-core/src/thing.rs",
      expect: [RATCHET, SELF_TESTS, NEXTEST, CARGO_DOC],
    },
  ]) {
    const { repo, base } = repoWithBase({ nextest, fail });
    const tip = repo.commit("change", { [file]: "x\n" });
    const { status, invocations } = repo.push(tip, base);
    assert.notEqual(status, 0, `${name} must fail the push`);
    // Nothing runs after a failed gate: the hook exits there.
    assert.deepEqual(invocations, expect, name);
  }
});

hookTest("an inherited GIT_DIR cannot commit into another repository", () => {
  // git exports GIT_DIR to a hook when the push comes from a linked worktree. The
  // fixture's own `git init/add/commit` used to inherit it, so a real push could
  // commit the fixture's files into the operator's branch and leave the shared
  // config `bare` (#1356 review). The decoy is set up through the same sanitized
  // environment as everything else — a raw `git` call in the test would leak the
  // ambient GIT_DIR back in, which is how this case could pass while writing
  // outside the fixture.
  const { repo, base } = repoWithBase();
  // Outside the fixture's work tree: a nested repository would make the fixture's
  // own `git add -A` fail on the gitlink.
  const decoy = fs.mkdtempSync(path.join(os.tmpdir(), "pre-push-decoy-"));
  fixtures.push(decoy);
  repo.git(["init", "--quiet"], decoy);
  const decoyCommits = () =>
    repo.git(["-C", decoy, "rev-list", "--all", "--count"]);

  assert.equal(decoyCommits(), "0");
  withEnv({ GIT_DIR: path.join(decoy, ".git") }, () => {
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
  // A commit count cannot see the damage this case is about: a bare git call with
  // `GIT_DIR` set flips `core.bare` in that git dir, which is what left the shared
  // config unusable in the round-two repro (#1356 review).
  assert.equal(
    repo.git(["-C", decoy, "config", "--get", "core.bare"]).trim(),
    "false",
    "the ambient GIT_DIR was written through",
  );
});

hookTest("a TMPDIR containing a quote does not break the shim fixture", () => {
  // The generated shims redirect to the argv log through a POSIX single-quoted
  // path; an unescaped `'` in TMPDIR used to break the fixture (#1358 review).
  const root = fs.mkdtempSync(path.join(os.tmpdir(), "pre-push-quote-"));
  fixtures.push(root);
  const quotedTmp = path.join(root, "it's here");
  fs.mkdirSync(quotedTmp);
  withEnv({ TMPDIR: quotedTmp }, () => {
    const { repo, base } = repoWithBase();
    const tip = repo.commit("rust", {
      "kervan-core/src/thing.rs": "fn f() {}\n",
    });
    const { status, stdout, invocations } = repo.push(tip, base);
    assert.equal(status, 0, stdout);
    assert.deepEqual(invocations, [RATCHET, SELF_TESTS, CARGO_TEST]);
  });
});

hookTest(
  "a verify-all receipt for the pushed tree skips the duplicate suites",
  () => {
    // #1553: `npm run verify-all` ran every gate in this hook on these exact bytes
    // before the push. Re-running the same suites is what cost a chain step
    // minutes; the ratchet stays because it is a second of work and it is the gate
    // that decides whether a push may grow the tree.
    const { repo, base } = repoWithBase();
    const tip = repo.commit("rust change", {
      "kervan-core/src/thing.rs": "fn f() {}\n",
    });
    repo.receipt({ tree: repo.git(["rev-parse", `${tip}^{tree}`]) });
    const { status, stdout, invocations } = repo.push(tip, base);
    assert.equal(status, 0, stdout);
    assert.deepEqual(invocations, [RATCHET]);
    assert.match(stdout, /verify-all receipt covers tree [0-9a-f]{40}/);
  },
);

hookTest("a receipt for another tree leaves the full gate running", () => {
  const { repo, base } = repoWithBase();
  const tip = repo.commit("rust change", {
    "kervan-core/src/thing.rs": "fn f() {}\n",
  });
  // The receipt names the base commit's tree: a green run on other bytes.
  repo.receipt({ tree: repo.git(["rev-parse", `${base}^{tree}`]) });
  const { status, stdout, invocations } = repo.push(tip, base);
  assert.equal(status, 0, stdout);
  assert.deepEqual(invocations, [RATCHET, SELF_TESTS, CARGO_TEST]);
  assert.doesNotMatch(stdout, /receipt covers/);
});

hookTest("an expired receipt leaves the full gate running", () => {
  const { repo, base } = repoWithBase();
  const tip = repo.commit("rust change", {
    "kervan-core/src/thing.rs": "fn f() {}\n",
  });
  repo.receipt({
    tree: repo.git(["rev-parse", `${tip}^{tree}`]),
    expires: Math.floor(Date.now() / 1000) - 60,
  });
  const { status, stdout, invocations } = repo.push(tip, base);
  assert.equal(status, 0, stdout);
  assert.deepEqual(invocations, [RATCHET, SELF_TESTS, CARGO_TEST]);
});

hookTest(
  "a receipt without ok does not skip, and a multi-commit push is covered by its tip",
  () => {
    const { repo, base } = repoWithBase();
    const mid = repo.commit("first", { "kervan-core/src/a.rs": "fn a() {}\n" });
    const tip = repo.commit("second", {
      "kervan-core/src/b.rs": "fn b() {}\n",
    });
    const tipTree = repo.git(["rev-parse", `${tip}^{tree}`]);
    // `ok` is what a green run writes; without it the file proves nothing.
    repo.receipt({ tree: tipTree, ok: null });
    let run = repo.push(tip, base);
    assert.equal(run.status, 0, run.stdout);
    assert.deepEqual(run.invocations, [RATCHET, SELF_TESTS, CARGO_TEST]);
    // A multi-commit push is verified by its tip's content: the suites run against
    // the checkout the push ends at, which is the tree the receipt names.
    repo.receipt({ tree: tipTree });
    run = repo.push(tip, mid);
    assert.equal(run.status, 0, run.stdout);
    assert.deepEqual(run.invocations, [RATCHET]);
  },
);

hookTest("the receipt never short-circuits a failing ratchet", () => {
  const repo = fixture({ fail: [["node", "scripts/check-file-length.mjs"]] });
  const base = repo.commit("base", { "docs/base.md": "base\n" });
  const tip = repo.commit("rust change", {
    "kervan-core/src/thing.rs": "fn f() {}\n",
  });
  repo.receipt({ tree: repo.git(["rev-parse", `${tip}^{tree}`]) });
  const { status, invocations } = repo.push(tip, base);
  assert.notEqual(status, 0);
  assert.deepEqual(invocations, [RATCHET]);
});

hookTest(
  "a push from a linked worktree cannot flip core.bare on the shared checkout",
  () => {
    // #1552: git exports an absolute GIT_DIR into the hook from a linked
    // worktree, and the Rust suite's `git init` fixtures then write into the
    // shared gitdir and set `core.bare = true` on the real checkout — which left
    // the next chain step dead 0.02 s in. The hook drops the context variables,
    // so the fixtures init in their own temp dir and the gate still classifies
    // the push.
    const { repo } = repoWithBase({ gitInitOnCargo: true });
    const wt = `${repo.dir}-wt`;
    fixtures.push(wt);
    repo.git(["worktree", "add", "--quiet", wt, "-b", "wt-branch"]);
    fs.mkdirSync(path.join(wt, "kervan-core", "src"), { recursive: true });
    fs.writeFileSync(
      path.join(wt, "kervan-core", "src", "thing.rs"),
      "fn f() {}\n",
    );
    const env = repo.env();
    git(wt, ["add", "-A"], env);
    git(
      wt,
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
        "rust change",
      ],
      env,
    );
    const tip = git(wt, ["rev-parse", "HEAD"], env);
    const base = git(wt, ["rev-parse", "HEAD~1"], env);
    const gitDir = git(wt, ["rev-parse", "--absolute-git-dir"], env);
    const { status, stdout, invocations } = repo.push(tip, base, {
      cwd: wt,
      env: { GIT_DIR: gitDir },
    });
    assert.equal(status, 0, stdout);
    assert.ok(invocations.includes(CARGO_TEST), JSON.stringify(invocations));
    assert.equal(
      repo.git(["config", "--get", "core.bare"]).trim() || "false",
      "false",
      "the inherited GIT_DIR wrote through into the shared git config",
    );
  },
);

hookTest("a receipt whose tree is not a 40-hex sha cannot skip", () => {
  // The hook reads the receipt with awk, so it re-checks the shape the writer
  // guarantees: `tree unknown` would otherwise match the fallback the hook emits
  // when `git rev-parse <sha>^{tree}` fails (#1554 review).
  const { repo, base } = repoWithBase();
  const tip = repo.commit("rust change", {
    "kervan-core/src/thing.rs": "fn f() {}\n",
  });
  repo.receipt({ tree: "unknown" });
  const { status, stdout, invocations } = repo.push(tip, base);
  assert.equal(status, 0, stdout);
  assert.deepEqual(invocations, [RATCHET, SELF_TESTS, CARGO_TEST]);
});
