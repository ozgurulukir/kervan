// Guards the tag-release artifact set — `node --test scripts/release-artifacts.test.mjs`
//
// A future workflow edit must not silently drop a release binary (#1255).
// The Windows zip is wired through a real tag leg, so its steps are pinned too:
// deleting the packaging or upload step fails here (#1203). These tests read
// the workflow text rather than executing it, so they run offline and need no
// tag, token or build.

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
const WEB = "kervan-core/target/release/kervan-web";
const PKG = fs.readFileSync(
  path.resolve(import.meta.dirname, "package-windows.ps1"),
  "utf8",
);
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
  test("the uploaded artifact contains all three binaries, checksums, and metadata", () => {
    const paths = literalBlock(stepBlock("Upload release artifact"), "path");
    assert.deepEqual(paths, [
      CORE,
      TEAM,
      WEB,
      "artifacts/SHA256SUMS",
      METADATA,
    ]);
  });

  test("the missing-binary guard checks all three binaries and checksums them", () => {
    const guard = stepBlock("Verify release binaries");
    assert.match(guard, /for bin in kervan-core kervan-team kervan-web/);
    assert.match(guard, /path="kervan-core\/target\/release\/\$bin"/);
    assert.match(guard, /if \[ ! -f "\$path" \]/);
    assert.match(guard, /sha256sum kervan-core kervan-team kervan-web/);
  });

  test("the GitHub Release attaches all three binaries", () => {
    const release = stepBlock("Create or update GitHub Release");
    assert.ok(release.includes(CORE), "release must attach the core binary");
    assert.ok(release.includes(TEAM), "release must attach the team binary");
    assert.ok(release.includes(WEB), "release must attach the web binary");
    assert.ok(release.includes(METADATA), "release must attach the metadata");
    assert.match(release, /gh release create/);
    assert.match(release, /gh release upload/);
  });

  test("write permission is scoped to the release jobs, not global", () => {
    const global = CI.match(/^permissions:\s*\n(\s+)contents:\s*(\S+)/m);
    assert.ok(global, "global permissions block is missing");
    assert.equal(global[2], "read");
    for (const job of ["release-build", "release-windows"]) {
      const block = CI.match(
        new RegExp(`^  ${job}:[\\s\\S]*?(?=^  [a-z-]+:)`, "m"),
      );
      assert.ok(block, `${job} job is missing`);
      assert.match(block[0], /permissions:\s*\n\s+contents:\s*write/);
    }
  });
});

describe("Windows tag release asset", () => {
  const job = CI.match(/^  release-windows:[\s\S]*?(?=^  [a-z-]+:)/m)?.[0];

  test("the Windows leg runs on tags after the Linux release exists", () => {
    assert.ok(job, "release-windows job is missing from ci.yml");
    assert.match(job, /runs-on:\s*windows-latest/);
    assert.match(job, /needs:\s*\[release-build\]/);
    assert.match(job, /if:\s*startsWith\(github\.ref, 'refs\/tags\/v'\)/);
  });

  test("the real packager builds all three native binaries and checks the zip", () => {
    assert.match(
      stepBlock("Build Windows release binaries"),
      /cargo build .*--locked -p kervan-core -p kervan-web/,
    );
    assert.match(
      stepBlock("Verify Windows release binaries"),
      /kervan-web\.exe/,
    );
    assert.match(
      stepBlock("Package Windows asset"),
      /scripts\/package-windows\.ps1/,
    );
    const verify = stepBlock("Verify Windows zip layout");
    for (const member of [
      "kervan-core.exe",
      "kervan-team.exe",
      "kervan-web.exe",
      "kervan.mjs",
      "INSTALL.txt",
      "skills/",
    ]) {
      assert.ok(verify.includes(member), `zip guard must check ${member}`);
    }
    // The packager itself must stage the web binary, not just the CI guard.
    assert.match(PKG, /kervan-web\.exe/);
    assert.match(PKG, /Copy-Item \$webExe/);
  });

  test("the zip is uploaded and attached to the GitHub Release", () => {
    assert.match(
      stepBlock("Upload Windows release artifact"),
      /dist\/kervan-\*-x86_64-windows\.zip/,
    );
    const attach = stepBlock("Attach Windows asset to GitHub Release");
    assert.match(attach, /gh release upload/);
    assert.match(attach, /dist\/kervan-\*-x86_64-windows\.zip/);
  });
});
