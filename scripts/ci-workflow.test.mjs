// Guards that the workflow files themselves are loadable
// — `node --test scripts/ci-workflow.test.mjs`
//
// GitHub refuses to load a workflow whose mapping repeats a key (a step with two
// `with:` blocks, say) and then reports a `failure` run with **zero jobs**: the
// check name falls back to the file path and `gh pr checks` answers "no checks
// reported on this branch" instead of naming the error. Prettier parses YAML
// happily and never sees it, so CI lost its whole signal to a one-line edit
// (#822). The scanner and the assertions pinning its output live together here,
// so the two cannot drift.

import assert from "node:assert/strict";
import { describe, test } from "node:test";
import { workflows } from "./workflow-files.mjs";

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
