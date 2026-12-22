// Guards the tag-release artifact set — `node --test scripts/release-artifacts.test.mjs`
// A future workflow edit must not silently drop a release binary (#1255).
// The Windows zip is wired through a real tag leg, so its steps are pinned too:
// deleting the packaging or upload step fails here (#1203). Offline text reads.

import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { describe, test } from "node:test";

const CI = fs.readFileSync(
  path.resolve(import.meta.dirname, "../.github/workflows/ci.yml"),
  "utf8",
);
const DESKTOP = fs.readFileSync(
  path.resolve(import.meta.dirname, "../.github/workflows/desktop.yml"),
  "utf8",
);
const CORE = "kervan-core/target/release/kervan-core";
const TEAM = "kervan-core/target/release/kervan-team";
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
  test("the uploaded artifact contains the archive, checksums, binaries, metadata", () => {
    const paths = literalBlock(stepBlock("Upload release artifact"), "path");
    assert.deepEqual(paths, [
      "artifacts/kervan-*-x86_64-linux.tar.gz",
      "artifacts/SHA256SUMS.txt",
      CORE,
      TEAM,
      METADATA,
    ]);
  });

  test("the missing-binary guard checks all three binaries", () => {
    const guard = stepBlock("Verify release binaries");
    assert.match(guard, /for bin in kervan-core kervan-team kervan-web/);
    assert.match(guard, /path="kervan-core\/target\/release\/\$bin"/);
    assert.match(guard, /if \[ ! -f "\$path" \]/);
  });

  test("the GitHub Release attaches the archive, manifest, and both binaries", () => {
    const release = stepBlock("Create or update GitHub Release");
    assert.ok(
      release.includes("x86_64-linux.tar.gz"),
      "release must attach the archive",
    );
    assert.ok(
      release.includes("artifacts/SHA256SUMS.txt"),
      "release must attach the manifest",
    );
    assert.ok(release.includes(CORE), "release must attach the core binary");
    assert.ok(release.includes(TEAM), "release must attach the team binary");
    assert.ok(release.includes(METADATA), "release must attach the metadata");
    assert.match(release, /gh release create/);
    assert.match(release, /gh release upload/);
  });

  test("write permission is scoped to the release jobs, not global", () => {
    const global = CI.match(/^permissions:\s*\n(\s+)contents:\s*(\S+)/m);
    assert.ok(global, "global permissions block is missing");
    assert.equal(global[2], "read");
    for (const job of ["release-build", "release-macos", "release-windows"]) {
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

  test("the Windows leg runs last on tags, after the manifest merges", () => {
    assert.ok(job, "release-windows job is missing from ci.yml");
    assert.match(job, /runs-on:\s*windows-latest/);
    assert.match(job, /needs:\s*\[release-build, release-macos\]/);
    assert.match(job, /if:\s*startsWith\(github\.ref, 'refs\/tags\/v'\)/);
  });

  test("the real packager builds all native binaries and checks the zip", () => {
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
      "web/ui/index.html",
      "skills/",
    ]) {
      assert.ok(verify.includes(member), `zip guard must check ${member}`);
    }
    // The packager itself must stage the web binary, not just the CI guard.
    assert.match(PKG, /kervan-web\.exe/);
    assert.match(PKG, /Copy-Item \$webExe/);
  });

  test("the zip merges into SHA256SUMS.txt and attaches to the Release", () => {
    assert.match(
      stepBlock("Upload Windows release artifact"),
      /dist\/kervan-\*-x86_64-windows\.zip/,
    );
    const sums = stepBlock("Checksum Windows asset");
    assert.match(sums, /Get-FileHash/);
    assert.match(sums, /SHA256SUMS\.txt/);
    assert.doesNotMatch(sums, /SHA256SUMS-windows/);
    const attach = stepBlock("Attach Windows asset to GitHub Release");
    assert.match(attach, /gh release upload/);
    assert.match(attach, /dist\/kervan-\*-x86_64-windows\.zip/);
    assert.match(attach, /dist\/SHA256SUMS\.txt/);
  });
});

describe("server release archives (#1278)", () => {
  const macos = CI.match(/^  release-macos:[\s\S]*?(?=^  [a-z-]+:)/m)?.[0];

  test("the Linux leg stages all binaries plus web/ui into the tarball", () => {
    const stage = stepBlock("Stage release archive");
    for (const bin of ["kervan-core", "kervan-team", "kervan-web"]) {
      assert.ok(stage.includes(bin), `archive staging must copy ${bin}`);
    }
    assert.match(stage, /cp -R ui\/dist "\$stage\/web\/ui"/);
    assert.match(stage, /tar -czf "artifacts\/\$archive"/);
    assert.match(stage, /sha256sum "\$archive" > SHA256SUMS\.txt/);
    assert.match(stage, /sha256sum kervan-core kervan-team >>/);
  });

  test("the macOS leg builds natively and merges its checksum line", () => {
    assert.ok(macos, "release-macos job is missing from ci.yml");
    assert.match(macos, /runs-on:\s*macos-latest/);
    assert.match(macos, /needs:\s*\[release-build\]/);
    assert.match(macos, /cargo build .*--locked -p kervan-core -p kervan-web/);
    assert.match(macos, /shasum -a 256/);
    assert.match(macos, /gh release download .*SHA256SUMS\.txt/);
    assert.match(macos, /gh release upload .*--clobber/);
    assert.match(
      stepBlock("Upload macOS release artifact"),
      /artifacts\/kervan-\*-macos\.tar\.gz/,
    );
  });
});

describe("desktop bundles on the GitHub Release (#1278)", () => {
  const attach = DESKTOP.match(/^  attach-release:[\s\S]*$/m)?.[0];

  test("desktop.yml triggers on version tags", () => {
    assert.match(DESKTOP, /tags:\s*\["v\*.*.*"\]/);
  });

  test("only the attach job holds contents: write", () => {
    assert.ok(attach, "attach-release job is missing from desktop.yml");
    assert.match(attach, /permissions:\s*\n\s+contents:\s*write/);
    assert.match(attach, /if:\s*startsWith\(github\.ref, 'refs\/tags\/v'\)/);
    const build = DESKTOP.slice(0, DESKTOP.indexOf("attach-release:"));
    assert.doesNotMatch(build, /^\s+contents:\s*write/m);
  });

  test("the attach job uploads every bundle family to the Release", () => {
    assert.match(attach, /pattern:\s*kervan-desktop-\*/);
    assert.match(attach, /gh release (upload|create)/);
    for (const ext of [
      "*.deb",
      "*.rpm",
      "*.dmg",
      "*.msi",
      "*.exe",
      "*.app.zip",
    ]) {
      assert.ok(attach.includes(ext), `attach step must collect ${ext}`);
    }
  });
});
