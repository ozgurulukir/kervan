// Guards the tag-release artifact set — `node --test scripts/release-artifacts.test.mjs`
//
// A future workflow edit must not silently drop one half of the release unit.
// These tests read the workflow text rather than executing it, so they run
// offline and need no tag, token or build.

import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { describe, test } from "node:test";

const CI = fs.readFileSync(
  path.resolve(import.meta.dirname, "../.github/workflows/ci.yml"),
  "utf8",
);
const CORE = "kervan-core/target/release/kervan-core";
const TEAM = "kervan-core/target/release/kervan-team";
const METADATA = "artifacts/release-metadata.txt";

/** Returns the body of the step whose `- name:` matches `name`. */
function stepBlock(name) {
  const lines = CI.split(/\r?\n/);
  const start = lines.findIndex(
    (line) => /^\s*-\s+name:\s*/.test(line) && line.includes(`name: ${name}`),
  );
  assert.notEqual(start, -1, `step "${name}" is missing from ci.yml`);
  const indent = lines[start].match(/^(\s*)-/)[1].length;
  const body = [];
  for (let i = start + 1; i < lines.length; i++) {
    const match = lines[i].match(/^(\s*)\S/);
    if (match && match[1].length <= indent) break;
    body.push(lines[i]);
  }
  return body.join("\n");
}

/** Returns the non-empty entries of a YAML literal block (`key: |`). */
function literalBlock(block, key) {
  const lines = block.split(/\r?\n/);
  const start = lines.findIndex((line) =>
    new RegExp(`^\\s+${key}:\\s*\\|\\s*$`).test(line),
  );
  assert.notEqual(start, -1, `"${key}: |" block is missing`);
  const indent = lines[start].match(/^(\s*)/)[1].length;
  const entries = [];
  for (let i = start + 1; i < lines.length; i++) {
    const match = lines[i].match(/^(\s*)\S/);
    if (match && match[1].length <= indent) break;
    if (lines[i].trim()) entries.push(lines[i].trim());
  }
  return entries;
}

describe("tag release artifact set", () => {
  test("the uploaded artifact contains both binaries, checksums, and metadata", () => {
    const paths = literalBlock(stepBlock("Upload release artifact"), "path");
    assert.deepEqual(paths, [CORE, TEAM, "artifacts/SHA256SUMS", METADATA]);
  });

  test("the missing-binary guard checks both binaries", () => {
    const guard = stepBlock("Verify release binaries");
    assert.match(guard, /for bin in kervan-core kervan-team/);
    assert.match(guard, /path="kervan-core\/target\/release\/\$bin"/);
    assert.match(guard, /if \[ ! -f "\$path" \]/);
  });

  test("the GitHub Release attaches both binaries", () => {
    const release = stepBlock("Create or update GitHub Release");
    assert.ok(release.includes(CORE), "release must attach the core binary");
    assert.ok(release.includes(TEAM), "release must attach the team binary");
    assert.ok(release.includes(METADATA), "release must attach the metadata");
    assert.match(release, /gh release create/);
    assert.match(release, /gh release upload/);
  });

  test("write permission is scoped to the release job, not global", () => {
    const global = CI.match(/^permissions:\s*\n(\s+)contents:\s*(\S+)/m);
    assert.ok(global, "global permissions block is missing");
    assert.equal(global[2], "read");
    const releaseJob = CI.match(/^  release-build:[\s\S]*?(?=^  [a-z-]+:)/m);
    assert.ok(releaseJob, "release-build job is missing");
    assert.match(releaseJob[0], /permissions:\s*\n\s+contents:\s*write/);
  });
});
