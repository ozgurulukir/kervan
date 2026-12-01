// Guards the workflow files themselves — `node --test scripts/ci-workflow.test.mjs`
//
// GitHub refuses to load a workflow whose mapping repeats a key (a step with two
// `with:` blocks, say) and then reports a `failure` run with **zero jobs**: the
// check name falls back to the file path and `gh pr checks` answers "no checks
// reported on this branch" instead of naming the error. Prettier parses YAML
// happily and never sees it, so CI lost its whole signal to a one-line edit
// (#822). These tests read the files as text, so they run offline.

import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { describe, test } from "node:test";

const ROOT = path.resolve(import.meta.dirname, "..");
const CI = path.join(ROOT, ".github/workflows/ci.yml");
const WORKFLOWS = path.join(ROOT, ".github/workflows");

/** Every workflow file, sorted by name. */
function workflowFiles() {
  return fs
    .readdirSync(WORKFLOWS)
    .filter((name) => /\.ya?ml$/.test(name))
    .sort()
    .map((name) => path.join(WORKFLOWS, name));
}

/**
 * 1-based line numbers of mapping keys repeated inside one YAML mapping.
 *
 * Deliberately narrow: block mappings only, with block scalars (`run: |`)
 * skipped because their bodies are data, not keys. That covers the shape these
 * workflows are written in without taking on a YAML dependency; the self-tests
 * below pin that it still catches a repeat and stays quiet inside a script.
 */
function duplicateKeys(text) {
  const duplicates = [];
  const mappings = []; // innermost last: { column, keys: Set }
  let inBlockScalarAt = -1; // indent of the `key: |` line owning the scalar
  text.split(/\r?\n/).forEach((line, index) => {
    const trimmed = line.trimStart();
    const indent = line.length - trimmed.length;
    if (inBlockScalarAt >= 0) {
      // Scalar bodies are always deeper than their key; a blank line may be
      // anywhere, so only a non-blank dedent ends the skip.
      if (trimmed === "" || indent > inBlockScalarAt) return;
      inBlockScalarAt = -1;
    }
    if (trimmed === "" || trimmed.startsWith("#")) return;
    const match = line.match(/^(\s*(?:-\s+)*)([A-Za-z_][\w.-]*):(\s|$)/);
    if (!match) return;
    const column = match[1].length; // where the key itself starts
    const key = match[2];
    const value = line
      .slice(column + key.length + 1)
      .replace(/\s+#.*$/, "")
      .trim();
    if (/^[|>][-+0-9]*$/.test(value)) inBlockScalarAt = indent;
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

describe("workflow files are loadable", () => {
  test("no workflow repeats a mapping key", () => {
    const offenders = workflowFiles().flatMap((file) =>
      duplicateKeys(fs.readFileSync(file, "utf8")).map(
        (line) => `${path.basename(file)}:${line}`,
      ),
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

  test("sibling steps may repeat the same keys", () => {
    const steps = [
      "jobs:",
      "  check:",
      "    steps:",
      "      - name: one",
      "        run: a",
      "      - name: two",
      "        run: b",
      "",
    ].join("\n");
    assert.deepEqual(duplicateKeys(steps), []);
  });
});

describe("the Rust toolchain is one version everywhere", () => {
  const toml = fs.readFileSync(path.join(ROOT, "rust-toolchain.toml"), "utf8");
  const ci = fs.readFileSync(CI, "utf8");

  test("rust-toolchain.toml pins a channel", () => {
    assert.match(toml, /^\s*channel\s*=\s*"\d+\.\d+\.\d+"/m);
  });

  test("every rust-toolchain step installs the pinned version", () => {
    // Without this, CI floats on whatever stable is newest at run time while
    // rustup keeps the local stable: `clippy::needless_bool` reached CI first
    // and turned the pipeline red under a green local `cargo clippy` (#822).
    const channel = toml.match(/^\s*channel\s*=\s*"([^"]+)"/m)[1];
    const steps = ci.match(/uses:\s*dtolnay\/rust-toolchain@/g) ?? [];
    const pinned = ci.match(/^\s+toolchain:\s*"([^"]+)"/gm) ?? [];
    assert.ok(steps.length > 0, "ci.yml must install Rust somewhere");
    assert.equal(
      pinned.length,
      steps.length,
      "every dtolnay/rust-toolchain step needs an explicit `toolchain:` input",
    );
    assert.deepEqual(
      [...new Set(pinned.map((line) => line.match(/"([^"]+)"/)[1]))],
      [channel],
    );
  });

  test("the local and CI toolchains install the same lint components", () => {
    // shellcheck, clippy and rustfmt are the gates this pin exists to align;
    // a component declared on one side only makes one of them skip silently.
    for (const component of ["clippy", "rustfmt"]) {
      assert.ok(
        new RegExp(`"${component}"`).test(toml),
        `rust-toolchain.toml must install ${component}`,
      );
      assert.ok(
        new RegExp(`components:\\s*[^\\n]*\\b${component}\\b`).test(ci),
        `ci.yml must install ${component}`,
      );
    }
  });
});
