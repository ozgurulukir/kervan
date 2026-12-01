// Guards the workflow files themselves — `node --test scripts/ci-workflow.test.mjs`
//
// GitHub refuses to load a workflow whose mapping repeats a key (a step with two
// `with:` blocks, say) and then reports a `failure` run with **zero jobs**: the
// check name falls back to the file path and `gh pr checks` answers "no checks
// reported on this branch" instead of naming the error. Prettier parses YAML
// happily and never sees it, so CI lost its whole signal to a one-line edit
// (#822). These tests read the files as text, so they run offline.
//
// Kept in one file (300 lines, at the hard cap) on purpose: the
// duplicate-key scanner and the assertions pinning its output are one unit, and
// the repo has been bitten before by a test that drifted from the helper it
// exercises. AGENTS.md §4 file-length target; this is the stated exception.

import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import { describe, test } from "node:test";

const ROOT = path.resolve(import.meta.dirname, "..");
const WORKFLOW_DIR = path.join(ROOT, ".github/workflows");

/** Every workflow file, as `{ name, text }`, sorted by file name. */
function workflows() {
  return fs
    .readdirSync(WORKFLOW_DIR)
    .filter((name) => /\.ya?ml$/.test(name))
    .sort()
    .map((name) => ({
      name,
      text: fs.readFileSync(path.join(WORKFLOW_DIR, name), "utf8"),
    }));
}

/** Leading-whitespace width, i.e. the column the first non-space character is at. */
function indentOf(line) {
  return line.length - line.trimStart().length;
}

/**
 * Splits a document into blocks: each block is a line plus its deeper-indented
 * continuation, so a job or a step can be inspected as one string.
 */
function blocks(lines, startPattern) {
  const found = [];
  lines.forEach((line, index) => {
    if (!startPattern.test(line)) return;
    const indent = indentOf(line);
    const body = [line];
    for (let i = index + 1; i < lines.length; i += 1) {
      const next = lines[i];
      if (next.trim() !== "" && indentOf(next) <= indent) break;
      body.push(next);
    }
    found.push(body.join("\n"));
  });
  return found;
}

/** 1-based line numbers of mapping keys repeated inside one YAML mapping. */
function duplicateKeys(text) {
  const duplicates = [];
  const mappings = []; // innermost last: { column, keys: Set }
  let inBlockScalarAt = -1; // key column of the `key: |` line owning the scalar
  text.split(/\r?\n/).forEach((line, index) => {
    const trimmed = line.trimStart();
    const indent = line.length - trimmed.length;
    if (inBlockScalarAt >= 0) {
      // Scalar bodies are always deeper than their key, so the first non-blank
      // line at or above the key column ends the skip.
      if (trimmed === "" || indent > inBlockScalarAt) return;
      inBlockScalarAt = -1;
    }
    if (trimmed === "" || trimmed.startsWith("#")) return;
    if (trimmed === "---" || trimmed === "...") {
      mappings.length = 0; // a new document may legitimately repeat keys
      return;
    }
    const match = line.match(
      /^(\s*(?:-\s+)*)("[^"]*"|'[^']*'|[A-Za-z_][\w.-]*):(\s|$)/,
    );
    if (!match) return;
    const column = match[1].length; // where the key itself starts
    const key = match[2];
    const value = line
      .slice(column + key.length + 1)
      .replace(/\s+#.*$/, "")
      .trim();
    if (/^[|>][-+0-9]*$/.test(value)) inBlockScalarAt = column;
    // A `- item` opens a fresh mapping even at an existing key column.
    const startsItem = match[1].includes("-");
    while (mappings.length > 0) {
      const top = mappings[mappings.length - 1];
      if (top.column > column || (startsItem && top.column === column)) {
        mappings.pop();
      } else {
        break;
      }
    }
    const top = mappings[mappings.length - 1];
    if (top && top.column === column) {
      if (top.keys.has(key)) duplicates.push(index + 1);
      top.keys.add(key);
    } else {
      mappings.push({ column, keys: new Set([key]) });
    }
  });
  return duplicates;
}

/**
 * Steps that install Rust through `dtolnay/rust-toolchain`, with the
 * `toolchain:` input each one declares (or `null` when it omits the pin).
 */
function rustToolchainSteps(text) {
  return blocks(text.split(/\r?\n/), /^\s*-\s+\S/)
    .filter((block) => /uses:\s*dtolnay\/rust-toolchain@/.test(block))
    .map((block) => {
      const pinned = block.match(/^\s+toolchain:\s*"?([^"\s#]+)"?/m);
      return pinned ? pinned[1] : null;
    });
}

/** Jobs whose steps invoke `cargo` (a `steps:` block keeps `on:` sub-blocks out). */
function jobsRunningCargo(text) {
  return blocks(text.split(/\r?\n/), /^ {2}[A-Za-z_][\w-]*:\s*$/)
    .filter((block) => /^\s{4}steps:\s*$/m.test(block))
    .map((block) => block.replace(/^\s*#.*$/gm, ""))
    .filter((block) => /\bcargo\b/.test(block));
}

describe("workflow files are loadable", () => {
  test("no workflow repeats a mapping key", () => {
    const offenders = workflows().flatMap((file) =>
      duplicateKeys(file.text).map((line) => `${file.name}:${line}`),
    );
    assert.deepEqual(offenders, []);
  });

  test("the detector still catches the shape that cost run 46605361262", () => {
    // The real break: `toolchain:` inserted as a second `with:` under a step.
    const broken = [
      "jobs:",
      "  check:",
      "    steps:",
      "      - uses: dtolnay/rust-toolchain@stable",
      "        with:",
      '          toolchain: "1.100.0"',
      "        with:",
      "          components: clippy, rustfmt",
      "",
    ].join("\n");
    assert.deepEqual(duplicateKeys(broken), [7]);
  });

  test("the detector sees a repeat after a `- run: |` script block", () => {
    // The scalar body hangs off a key that starts on the dash line, so the
    // skip must key on the key's column, not the line's indent.
    const scripted = [
      "jobs:",
      "  check:",
      "    steps:",
      "      - run: |",
      "          echo hi",
      "        name: build",
      "        name: build again",
      "",
    ].join("\n");
    assert.deepEqual(duplicateKeys(scripted), [7]);
  });

  test("keys inside a `run: |` body are data, not duplicates", () => {
    const scripted = [
      "jobs:",
      "  check:",
      "    steps:",
      "      - run: |",
      "          name: first",
      "          name: second",
      "",
    ].join("\n");
    assert.deepEqual(duplicateKeys(scripted), []);
  });

  test("quoted keys are compared like bare ones", () => {
    const quoted = ['"jobs":', "  a: 1", "  a: 2", ""].join("\n");
    assert.deepEqual(duplicateKeys(quoted), [3]);
  });

  test("sibling steps and later documents may repeat keys", () => {
    const steps = [
      "jobs:",
      "  check:",
      "    steps:",
      "      - name: one",
      "        run: a",
      "      - name: two",
      "        run: b",
      "---",
      "jobs:",
      "  check:",
      "",
    ].join("\n");
    assert.deepEqual(duplicateKeys(steps), []);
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
    const steps = workflows().flatMap((file) =>
      rustToolchainSteps(file.text).map((pinned) => `${file.name}: ${pinned}`),
    );
    assert.ok(steps.length > 0, "no workflow installs a pinned Rust toolchain");
    assert.deepEqual(
      steps.filter((step) => !step.endsWith(`: ${channel}`)),
      [],
      "a rust-toolchain step must pin the channel from rust-toolchain.toml",
    );
  });

  test("every job that runs cargo installs the pinned toolchain first", () => {
    // GitHub runners ship their own Rust, so a job that forgets to install the
    // pin silently uses it instead — locally green, CI on a different compiler.
    for (const file of workflows()) {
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
    const ci = workflows()
      .map((file) => file.text)
      .join("\n");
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

  test("shellcheck and the tooling self-tests are part of it", () => {
    // Both gates went red in CI while `verify-all` stayed green (#822).
    const scripts = pkg.scripts["verify-all"];
    assert.match(scripts, /check-shell\.mjs/);
    assert.match(scripts, /node --test scripts\/\*\.test\.mjs/);
    assert.match(scripts, /check-file-length\.mjs/);
    assert.match(scripts, /check-function-length\.mjs/);
    assert.match(scripts, /run-sh\.mjs/);
  });

  test("no npm script invokes a shell directly", () => {
    // `bash scripts/x.sh` is a command-not-found on Windows native, where the
    // documented local gate is supposed to work too (#826); `run-sh.mjs` and
    // `check-shell.mjs` skip with a reason there instead.
    const offenders = Object.entries(pkg.scripts)
      .filter(([, command]) => /(^|&&|\|\||;)\s*(bash|sh)\s/.test(command))
      .map(([name]) => name);
    assert.deepEqual(offenders, []);
  });

  test("CI requires the shell gates instead of skipping them", () => {
    const required = workflows().filter((file) =>
      /run: node scripts\/run-sh\.mjs --require/.test(file.text),
    );
    assert.ok(
      required.length > 0,
      "no workflow runs scripts/run-sh.mjs --require, so a missing POSIX " +
        "shell would pass as a gate that silently ran nothing",
    );
  });

  test("CI requires the linter instead of skipping it", () => {
    const required = workflows().filter((file) =>
      /run: node scripts\/check-shell\.mjs --require/.test(file.text),
    );
    assert.ok(
      required.length > 0,
      "no workflow runs scripts/check-shell.mjs --require, so a missing " +
        "shellcheck would pass as a gate that scanned nothing",
    );
  });

  test("shellcheck over every tracked script, not just the staged ones", () => {
    // Absolute path, so a cwd change cannot make the gate scan nothing.
    const output = execFileSync(
      process.execPath,
      [path.join(ROOT, "scripts/check-shell.mjs")],
      { cwd: ROOT, encoding: "utf8" },
    );
    assert.match(output, /^shellcheck: (\d+|skipped)/m);
  });
});
