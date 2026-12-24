// Guards that CI's gates cannot pass without running
// — `node --test scripts/ci-gates.test.mjs`
//
// A gate that skips, or that reads a drifted pin, still reports green. These
// tests read the workflow and manifest text offline and fail when the mechanism
// behind a claim is missing (#822, #826, #832).

import assert from "node:assert/strict";
import { execFileSync, spawnSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import { describe, test } from "node:test";
import { REQUIRE_ENV } from "./posix-shell.mjs";
import { STATIC_GATES, TEST_GATES } from "./verify-all.mjs";
import { ROOT, blocks, workflows } from "./workflow-files.mjs";

const FILES = workflows();
const RUNNERS = ["scripts/run-sh.mjs", "scripts/check-shell.mjs"];

/** Drops a trailing `# comment` from a YAML line. */
function stripComments(line) {
  return line.replace(/\s+#.*$/, "").trim();
}

/**
 * Every command a workflow actually runs: `run: <cmd>` lines *and* the body of
 * a `run: |` block, which a line scan cannot see.
 *
 * `files` is injectable so the slicing rules can be self-tested on fixtures
 * rather than only on whatever `ci.yml` happens to contain today.
 */
function runCommands(files = FILES) {
  return files.flatMap((file) => {
    const lines = file.text.split(/\r?\n/);
    return blocks(lines, /^\s*-\s+\S/).flatMap((step) => {
      const body = step.split("\n");
      const consumed = new Set();
      const found = [];
      body.forEach((line, index) => {
        // A `run:`-shaped line inside a scalar body is script text, not a key.
        if (consumed.has(index)) return;
        const match = line.match(/^(\s*)(-\s+)?run:\s*(.*)$/);
        if (!match) return;
        const [, indent, dash, rest] = match;
        // The body hangs off the *key* column, which is not the line indent
        // when the key follows the dash (`- run: |`). Measuring from the line
        // would swallow the step's sibling keys, and a comment saying
        // "--require" would then satisfy the assertions below.
        const keyColumn = indent.length + (dash?.length ?? 0);
        /** The commands a block scalar (or a continuation) starting at `from` holds. */
        const collect = (from) => {
          const script = [];
          let pending = "";
          for (let i = from; i < body.length; i += 1) {
            const next = body[i];
            const width = next.length - next.trimStart().length;
            if (next.trim() !== "" && width <= keyColumn) break;
            consumed.add(i);
            const text = stripComments(next);
            if (!text) continue;
            // A trailing `\` continues the same command onto the next line.
            const continued = text.endsWith("\\");
            const piece = continued ? text.slice(0, -1).trim() : text;
            pending = pending ? `${pending} ${piece}` : piece;
            if (continued) continue;
            script.push(pending);
            pending = "";
          }
          if (pending) script.push(pending);
          return script;
        };
        if (!/^[|>]/.test(rest)) {
          // An inline `run:` can continue onto indented lines the same way.
          let command = stripComments(rest);
          if (command.endsWith("\\")) {
            const tail = collect(index + 1);
            command = [command.slice(0, -1).trim(), ...tail]
              .filter(Boolean)
              .join(" ");
          }
          found.push({ file: file.name, command });
          return;
        }
        found.push({ file: file.name, command: collect(index + 1).join("\n") });
      });
      return found;
    });
  });
}

/**
 * Every invocation of `runner` in `command`, as the tokens that follow it.
 *
 * Commands are split on newlines and shell separators first: two commands in
 * one `run:` block are two invocations, and a flag on the second says nothing
 * about the first — nor may an unrelated command's argument satisfy it.
 */
function invocations(command, runner) {
  return command.split(/[\n;&|]+/).flatMap((segment) => {
    const tokens = segment.split(/\s+/).filter(Boolean);
    return tokens.flatMap((token, index) => {
      if (!token.includes(runner)) return [];
      const argv = [];
      for (const next of tokens.slice(index + 1)) {
        if (RUNNERS.some((other) => next.includes(other))) break;
        argv.push(next);
      }
      return [argv];
    });
  });
}

/**
 * True when the invocation is strict, i.e. the runner would refuse to skip.
 * `run-sh.mjs` only consumes flags before the script path and stops at `--`, so
 * `--require` after the script belongs to the script; `check-shell.mjs` reads
 * `process.argv` and takes no positionals, so it may come anywhere.
 */
function isStrict(runner, argv) {
  if (runner === "scripts/check-shell.mjs") return argv.includes("--require");
  for (const token of argv) {
    if (token === "--") return false;
    if (!token.startsWith("-")) return false;
    if (token === "--require") return true;
  }
  return false;
}

/** The first step block whose text matches `pattern`, or `undefined`. */
function stepMatching(pattern) {
  return FILES.flatMap((file) =>
    blocks(file.text.split(/\r?\n/), /^\s*-\s+\S/).map((block) => ({
      file: file.name,
      block,
    })),
  ).find(({ block }) => pattern.test(block));
}

/** The `with:` mapping of a step block — inputs live there, nowhere else. */
function withBlock(step) {
  const lines = step.split("\n");
  const start = lines.findIndex((line) => /^\s+with:\s*$/.test(line));
  if (start < 0) return null;
  const indent = lines[start].length - lines[start].trimStart().length;
  const body = [lines[start]];
  for (const line of lines.slice(start + 1)) {
    const width = line.length - line.trimStart().length;
    if (line.trim() !== "" && width <= indent) break;
    body.push(line);
  }
  return body.join("\n");
}

/** Steps that install Rust through `dtolnay/rust-toolchain`, with their pin. */
function rustToolchainSteps() {
  return FILES.flatMap((file) =>
    blocks(file.text.split(/\r?\n/), /^\s*-\s+\S/)
      .filter((block) => /uses:\s*dtolnay\/rust-toolchain@/.test(block))
      .map((block) => {
        // Anchored to `with:`: a `toolchain:` moved into `env:` or any other
        // sibling mapping installs a floating compiler and must go red.
        const pinned = withBlock(block)?.match(
          /^\s+toolchain:\s*"?([^"\s#]+)"?/m,
        );
        return { file: file.name, pinned: pinned ? pinned[1] : null };
      }),
  );
}

/** Jobs that invoke `cargo`, whether directly or inside a `run: |` body. */
function jobsRunningCargo(text) {
  return blocks(text.split(/\r?\n/), /^ {2}[A-Za-z_][\w-]*:\s*$/)
    .filter((block) => /^\s{4}steps:\s*$/m.test(block))
    .map((block) => block.replace(/^\s*#.*$/gm, ""))
    .filter((block) => /\bcargo\b/.test(block));
}

/** Every tracked `package.json`, so a workspace script cannot hide. */
function packageJsons() {
  return execFileSync("git", ["ls-files", "*package.json"], {
    cwd: ROOT,
    encoding: "utf8",
  })
    .split("\n")
    .filter((file) => file && !file.includes("node_modules/"))
    .map((file) => ({
      file,
      pkg: JSON.parse(fs.readFileSync(path.join(ROOT, file), "utf8")),
    }));
}

describe("workflow text helpers", () => {
  test("blocks() refuses a stateful regex instead of dropping blocks", () => {
    // A `/g` pattern carries `lastIndex` between `.test` calls, so every other
    // block would silently vanish and the guards above would assert on a
    // truncated set that proves nothing.
    assert.throws(() => blocks(["a", "b"], /^a/g), /global or sticky/);
    assert.throws(() => blocks(["a", "b"], /^a/y), /global or sticky/);
  });

  // Fixtures, because `ci.yml` uses the `name:` + `run:` form everywhere: the
  // dash form and the comment traps below would otherwise never be executed by
  // the repo, leaving the parser untested (#832 review).
  const fixture = (text) => runCommands([{ name: "fixture.yml", text }]);
  const commands = (text) => fixture(text).map(({ command }) => command);
  const strict = (text, runner) =>
    commands(text).every((command) =>
      invocations(command, runner).every((argv) => isStrict(runner, argv)),
    );

  test("runCommands reads a dash-form scalar to the key column, not the line", () => {
    const text = [
      "jobs:",
      "  a:",
      "    steps:",
      "      - run: |",
      "          node scripts/run-sh.mjs scripts/x.sh",
      "          # --require",
      "        name: sneaky --require",
      "",
    ].join("\n");
    assert.deepEqual(commands(text), ["node scripts/run-sh.mjs scripts/x.sh"]);
    assert.equal(strict(text, "scripts/run-sh.mjs"), false);
  });

  test("runCommands drops a trailing comment on an inline command", () => {
    const text = [
      "jobs:",
      "  a:",
      "    steps:",
      "      - run: node scripts/check-shell.mjs  # --require",
      "",
    ].join("\n");
    assert.deepEqual(commands(text), ["node scripts/check-shell.mjs"]);
    assert.equal(strict(text, "scripts/check-shell.mjs"), false);
  });

  test("runCommands keeps a real flag, across a line continuation", () => {
    const text = [
      "jobs:",
      "  a:",
      "    steps:",
      "      - run: |",
      "          node scripts/run-sh.mjs \\",
      "            --require scripts/x.sh",
      "",
    ].join("\n");
    assert.deepEqual(commands(text), [
      "node scripts/run-sh.mjs --require scripts/x.sh",
    ]);
    assert.equal(strict(text, "scripts/run-sh.mjs"), true);
  });

  test("an inline run: joins its backslash continuation too", () => {
    const text = [
      "jobs:",
      "  a:",
      "    steps:",
      "      - run: node scripts/run-sh.mjs --require \\",
      "          scripts/x.sh",
      "        name: version sync",
      "",
    ].join("\n");
    assert.deepEqual(commands(text), [
      "node scripts/run-sh.mjs --require scripts/x.sh",
    ]);
    assert.equal(strict(text, "scripts/run-sh.mjs"), true);
  });

  test("a flag on the second call does not excuse the first", () => {
    const text = [
      "jobs:",
      "  a:",
      "    steps:",
      "      - run: |",
      "          node scripts/run-sh.mjs scripts/x.sh",
      "          node scripts/check-shell.mjs --require",
      "",
    ].join("\n");
    const [command] = commands(text);
    // The first call's slice runs up to the next runner, so it holds no flag.
    const [argv] = invocations(command, "scripts/run-sh.mjs");
    assert.equal(argv[0], "scripts/x.sh");
    assert.equal(strict(text, "scripts/run-sh.mjs"), false);
    assert.equal(strict(text, "scripts/check-shell.mjs"), true);
  });

  test("a run: shaped line inside a scalar body is text, not a second step", () => {
    const text = [
      "jobs:",
      "  a:",
      "    steps:",
      "      - run: |",
      "          node scripts/check-shell.mjs",
      "          run: node scripts/check-shell.mjs --require",
      "",
    ].join("\n");
    assert.equal(fixture(text).length, 1);
    assert.equal(strict(text, "scripts/check-shell.mjs"), false);
  });

  test("only the flag before the script counts, and `--` ends the flags", () => {
    const runner = "scripts/run-sh.mjs";
    assert.equal(isStrict(runner, ["--require", "s.sh"]), true);
    assert.equal(isStrict(runner, ["s.sh", "--require"]), false);
    assert.equal(isStrict(runner, ["--requires", "s.sh"]), false);
    assert.equal(isStrict(runner, ["--", "--require"]), false);
  });
});

describe("the Rust toolchain is one version everywhere", () => {
  const channel = fs
    .readFileSync(path.join(ROOT, "rust-toolchain.toml"), "utf8")
    .match(/^\s*channel\s*=\s*"([^"]+)"/m)?.[1];

  test("rust-toolchain.toml pins an exact channel", () => {
    assert.match(channel ?? "", /^\d+\.\d+\.\d+$/);
  });

  test("every rust-toolchain step installs that exact channel", () => {
    // Without this, CI floats on whatever stable is newest at run time while
    // rustup keeps the local stable: `clippy::needless_bool` reached CI first
    // and turned the pipeline red under a green local `cargo clippy` (#822).
    const steps = rustToolchainSteps();
    assert.ok(steps.length > 0, "no workflow installs a pinned Rust toolchain");
    assert.deepEqual(
      steps
        .filter((step) => step.pinned !== channel)
        .map((step) => `${step.file}: ${step.pinned}`),
      [],
      "a rust-toolchain step must pin `toolchain:` under `with:`",
    );
  });

  test("every job that runs cargo installs the pinned toolchain first", () => {
    // GitHub runners ship their own Rust, so a job that forgets to install the
    // pin silently uses it instead — locally green, CI on a different compiler.
    for (const file of FILES) {
      for (const job of jobsRunningCargo(file.text)) {
        assert.ok(
          /uses:\s*dtolnay\/rust-toolchain@/.exec(job)?.index <
            job.search(/\bcargo\b/),
          `${file.name}: a job runs cargo before installing Rust:\n${job.split("\n")[0]}`,
        );
      }
    }
  });

  test("the local and CI toolchains install the same lint components", () => {
    const toml = fs.readFileSync(
      path.join(ROOT, "rust-toolchain.toml"),
      "utf8",
    );
    const ci = FILES.map((file) => file.text).join("\n");
    for (const component of ["clippy", "rustfmt"]) {
      assert.ok(
        new RegExp(`"${component}"`).test(toml),
        `rust-toolchain.toml must install ${component}`,
      );
      assert.ok(
        new RegExp(`components:[ \\t]*[^\\n]*\\b${component}\\b`).test(ci),
        `ci.yml must install ${component}`,
      );
    }
  });
});

describe("verify-all covers the gates that can run offline", () => {
  const pkg = JSON.parse(
    fs.readFileSync(path.join(ROOT, "package.json"), "utf8"),
  );
  const runner = fs.readFileSync(
    path.join(ROOT, "scripts/verify-all.mjs"),
    "utf8",
  );

  test("package.json delegates to the parallel runner", () => {
    assert.equal(pkg.scripts["verify-all"], "node scripts/verify-all.mjs");
  });

  test("shellcheck and the tooling self-tests are part of it", () => {
    // Both gates went red in CI while `verify-all` stayed green (#822). Read
    // the runner now that the chain moved out of package.json (#1359).
    assert.match(runner, /check-shell\.mjs/);
    assert.match(runner, /node --test scripts\/\*\.test\.mjs/);
    assert.match(runner, /check-file-length\.mjs/);
    assert.match(runner, /check-function-length\.mjs/);
    assert.match(runner, /run-sh\.mjs/);
  });

  test("the runner actually declares and spawns every gate", () => {
    // Expected argv arrays live here, independent of the runner's exports, so
    // deleting a gate from STATIC_GATES/TEST_GATES fails this guard rather
    // than shrinking the expectation with it. The literal check catches a
    // gate moved out of the executed table into dead code.
    const expected = [
      ["npx", "prettier", "--check", "."],
      ["cargo", "fmt", "--all", "--", "--check"],
      ["node", "scripts/check-shell.mjs"],
      ["node", "--test", "scripts/*.test.mjs"],
      ["node", "scripts/check-file-length.mjs"],
      ["node", "scripts/check-function-length.mjs"],
      ["node", "scripts/check-lock-poisoning.mjs"],
      [
        "node",
        "scripts/run-sh.mjs",
        "scripts/release-sync-version.sh",
        "--check",
      ],
      ["npm", "run", "lint"],
      ["npm", "run", "typecheck"],
      ["npm", "run", "build:ui"],
      ["npm", "run", "check"],
      ["npm", "test"],
      ["cargo", "test", "--workspace", "--locked"],
    ];
    assert.deepEqual(
      [...STATIC_GATES, ...TEST_GATES].map((gate) => gate.argv),
      expected,
    );
    const escaped = (token) =>
      JSON.stringify(token).replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
    for (const argv of expected) {
      assert.match(
        runner,
        new RegExp(`\\[\\s*${argv.map(escaped).join(",\\s*")},?\\s*\\]`),
        `the runner does not declare: ${argv.join(" ")}`,
      );
    }
    assert.match(runner, /\bspawn\(/);
    assert.match(
      runner,
      /spawnGate:\s*\(gate, platform\)\s*=>\s*defaultSpawnGate/,
      "the entry point must run real gates, not a stub",
    );
  });

  test("no npm script invokes a shell directly", () => {
    // `bash scripts/x.sh` is a command-not-found on Windows native, where the
    // documented local gate is supposed to work too (#826); `run-sh.mjs` and
    // `check-shell.mjs` skip with a reason there instead. The pattern matches a
    // `bash`/`sh` *command word* — optional path prefix, optional `.exe` — so
    // `env bash …`, `$(bash …)`, `xargs bash …`, `… | bash` and `bash.exe …`
    // all land inside, while `check-shell.mjs` and a `sh` inside a longer word
    // do not. Every tracked manifest counts, not just the root one.
    const shellWord =
      /(?:^|[\s(;&|])(?:[\w.~/-]*\/)?(?:bash|sh)(?:\.exe)?(?=\s|$)/;
    const offenders = packageJsons().flatMap(({ file, pkg: manifest }) =>
      Object.entries(manifest.scripts ?? {})
        .filter(([, command]) => shellWord.test(command))
        .map(([name]) => `${file}: ${name}`),
    );
    assert.deepEqual(offenders, []);
  });

  test("every CI run of a shell runner passes --require", () => {
    // Per *invocation*, not per command: one `run:` block can hold two calls,
    // and a flag on the second says nothing about the first. Comments are
    // stripped first, because `run: node x.mjs  # --require` runs no flag at
    // all (#832 review).
    const commands = runCommands();
    for (const runner of RUNNERS) {
      const calls = commands.flatMap(({ file, command }) =>
        invocations(command, runner).map((argv) => ({ file, command, argv })),
      );
      assert.ok(calls.length > 0, `CI never runs ${runner}`);
      assert.deepEqual(
        calls
          .filter(({ argv }) => !isStrict(runner, argv))
          .map(({ file, command }) => `${file}: ${command}`),
        [],
        `CI must pass --require to ${runner}, or a missing prerequisite passes as a gate that ran nothing`,
      );
    }
  });

  test("CI makes the shell self-tests strict, not skippable", () => {
    // The env var is the whole reason a bash-less CI cannot report its skips as
    // success; deleting it left every other assertion in this file green.
    const step = stepMatching(/node --test scripts\/\*\.test\.mjs/);
    assert.ok(step, "no CI step runs the tooling self-tests");
    assert.match(
      step.block,
      new RegExp(`${REQUIRE_ENV}:\\s*["']?1`),
      `${step.file}: the self-tests must run with ${REQUIRE_ENV}=1`,
    );
  });

  test("CI force-applies the WhatsApp crypto patches (#988)", () => {
    // On healthy runners the postinstall early-exits, so without this step
    // a regenerated patch that no longer applies to the pinned
    // baileys/libsignal versions stays green until it hits an operator
    // machine. Deleting the step must fail here, not pass silently.
    const step = stepMatching(/KERVAN_FORCE_PATCH=1/);
    assert.ok(step, "no CI step force-applies the crypto patches");
    assert.match(
      step.block,
      /apply-crypto-patch\.cjs/,
      `${step.file}: the force-patch step must run apply-crypto-patch.cjs`,
    );
    // The assertions inside the step are the gate, not just its presence:
    // gutting them must fail here. The negative checks are explicit `if`
    // guards — `! grep` under `set -e` never fails (errexit exemption).
    for (const needle of [
      'grep -q "Applying Baileys/libsignal patches" /tmp/crypto-patch.log',
      'if grep -q "already applied"',
      'if grep -qE "[1-9][0-9]* (warning|error)"',
      "test -f node_modules/@whiskeysockets/baileys/lib/Utils/_aes_cbc_shim.js",
      "test -f node_modules/libsignal/dist/cjs/_aes_cbc_shim.js",
      "test -f node_modules/libsignal/dist/esm/_aes_cbc_shim.js",
      'grep -q "_aes_cbc_shim" node_modules/@whiskeysockets/baileys/lib/Utils/crypto.js',
      'grep -q "_aes_cbc_shim" node_modules/libsignal/dist/cjs/crypto.js',
      'grep -q "_aes_cbc_shim" node_modules/libsignal/dist/esm/crypto.js',
    ]) {
      assert.ok(
        step.block.includes(needle),
        `${step.file}: the force-patch step must keep its guard: ${needle}`,
      );
    }
    const patchScript = fs.readFileSync(
      path.join(ROOT, "gateways/whatsapp/scripts/apply-crypto-patch.cjs"),
      "utf8",
    );
    for (const flag of ["--error-on-fail", "--error-on-warn"]) {
      assert.ok(
        patchScript.includes(flag),
        `apply-crypto-patch.cjs must pass ${flag} in force mode (#988)`,
      );
    }
    const roundTrip = stepMatching(/cryptoPatchIntegration\.test\.ts/);
    assert.ok(
      roundTrip,
      "no CI step round-trips the crypto patches on the patched tree",
    );
  });

  const hasShellcheck = !spawnSync("shellcheck", ["--version"]).error;
  test(
    "shellcheck over every tracked script, not just the staged ones",
    {
      skip: hasShellcheck ? false : "shellcheck not installed (CI requires it)",
    },
    () => {
      // Absolute path, so a cwd change cannot make the gate scan nothing.
      const output = execFileSync(
        process.execPath,
        [path.join(ROOT, "scripts/check-shell.mjs")],
        { cwd: ROOT, encoding: "utf8" },
      );
      // A count, not "skipped": that branch is what CI turns into a failure.
      const cleaned = output.match(/^shellcheck: (\d+) scripts clean$/m);
      assert.ok(cleaned, output);
      assert.ok(Number(cleaned[1]) > 0, "the gate scanned no script");
    },
  );
});

describe("Windows-only test suites run where PowerShell exists", () => {
  test("each Windows-only Node suite is invoked by a windows-latest step", () => {
    // `node --test scripts/*.test.mjs` on Ubuntu still collects these files,
    // but findPowerShell() returns null there and every case skips — green
    // without evidence. Require a step on the OS that can actually run them.
    const suites = fs
      .readdirSync(path.join(ROOT, "scripts"))
      .filter((name) =>
        /^(?:windows-[\w-]+|[\w-]+-windows)\.test\.mjs$/.test(name),
      );
    assert.ok(suites.length > 0, "no Windows-only test suites found");
    const windowsSteps = FILES.flatMap((file) =>
      blocks(file.text.split(/\r?\n/), /^\s*-\s+\S/)
        .filter((block) =>
          /^\s+if:\s*matrix\.os\s*==\s*['"]?windows-latest['"]?\s*$/m.test(
            block,
          ),
        )
        .map((block) => `${file.name}: ${block}`),
    );
    for (const suite of suites) {
      assert.ok(
        windowsSteps.some((step) =>
          step.includes(`node --test scripts/${suite}`),
        ),
        `scripts/${suite} never runs on a windows-latest runner`,
      );
    }
  });
});
