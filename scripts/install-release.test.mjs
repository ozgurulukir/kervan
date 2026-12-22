// install-release.sh / .ps1 smoke tests (#1278) — `node --test scripts/install-release.test.mjs`
//
// Hermetic: a fixture release tree (archive + SHA256SUMS.txt + API JSON) in a
// tempdir is served through the installers' file:// / local-path seams, and
// KERVAN_HOME / KERVAN_BIN_DIR / HOME all point at tempdirs, so a real
// ~/.kervan is never touched. The .sh cases skip on win32 (uname there is
// MSYS, not a release target); install-release-windows.test.mjs covers .ps1.

import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import crypto from "node:crypto";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { describe, test } from "node:test";

const ROOT = path.resolve(import.meta.dirname, "..");
const SH_PATH = path.join(ROOT, "scripts/install-release.sh");
const PS1_PATH = path.join(ROOT, "scripts/install-release.ps1");
const SH_TEXT = fs.readFileSync(SH_PATH, "utf8");
const VERSION = "9.9.9";
const sha256 = (file) =>
  crypto.createHash("sha256").update(fs.readFileSync(file)).digest("hex");

function unameTarget() {
  const osName = spawnSync("uname", ["-s"], {
    encoding: "utf8",
  }).stdout?.trim();
  const archName = spawnSync("uname", ["-m"], {
    encoding: "utf8",
  }).stdout?.trim();
  const osMap = { Linux: "linux", Darwin: "macos" };
  const archMap = {
    x86_64: "x86_64",
    amd64: "x86_64",
    arm64: "aarch64",
    aarch64: "aarch64",
  };
  if (!osMap[osName] || !archMap[archName]) return null;
  return `${archMap[archName]}-${osMap[osName]}`;
}

/** Builds the fixture release tree + empty install home under one tempdir. */
function makeShFixture(target) {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), "kervan-relinst-"));
  const stage = path.join(root, "stage");
  const uiDir = path.join(stage, "web", "ui");
  fs.mkdirSync(uiDir, { recursive: true });
  for (const bin of ["kervan-core", "kervan-team", "kervan-web"]) {
    const binPath = path.join(stage, bin);
    fs.writeFileSync(binPath, `#!/bin/sh\necho fake-${bin}\n`);
    fs.chmodSync(binPath, 0o755);
  }
  fs.writeFileSync(path.join(uiDir, "index.html"), "<html>fake-ui</html>\n");
  const archive = `kervan-${VERSION}-${target}.tar.gz`;
  const relDir = path.join(root, "releases", "download", `v${VERSION}`);
  fs.mkdirSync(relDir, { recursive: true });
  const archivePath = path.join(relDir, archive);
  const tar = spawnSync("tar", ["-czf", archivePath, "-C", stage, "."], {
    encoding: "utf8",
  });
  assert.equal(tar.status, 0, tar.stderr);
  const sumsPath = path.join(relDir, "SHA256SUMS.txt");
  fs.writeFileSync(sumsPath, `${sha256(archivePath)}  ${archive}\n`);
  const apiFile = path.join(root, "latest.json");
  fs.writeFileSync(apiFile, JSON.stringify({ tag_name: `v${VERSION}` }));
  const home = path.join(root, "home");
  return {
    root,
    archive,
    sumsPath,
    apiFile,
    releases: path.join(root, "releases"),
    kervanHome: path.join(home, ".kervan"),
    binLink: path.join(home, ".local", "bin"),
  };
}

function runSh(fx, args) {
  return spawnSync("bash", [SH_PATH, ...args], {
    encoding: "utf8",
    env: {
      ...process.env,
      HOME: path.join(fx.root, "home"),
      KERVAN_HOME: fx.kervanHome,
      KERVAN_BIN_DIR: fx.binLink,
      KERVAN_RELEASE_BASE_URL: `file://${fx.releases}`,
      KERVAN_RELEASE_API_URL: `file://${fx.apiFile}`,
    },
  });
}

function posixFixture(t) {
  if (process.platform === "win32")
    return (t.skip("POSIX installer needs a POSIX uname host"), null);
  const target = unameTarget();
  if (!target)
    return (t.skip("unsupported uname target for a release archive"), null);
  return makeShFixture(target);
}

/** Runs `fn` against a fresh POSIX fixture, always removing the tempdir. */
function withShFixture(t, fn) {
  const fx = posixFixture(t);
  if (!fx) return;
  try {
    fn(fx);
  } finally {
    fs.rmSync(fx.root, { recursive: true, force: true });
  }
}

describe("install-release.sh (POSIX smoke)", () => {
  test("installs a verified archive: 0755 binaries, symlinks, web/ui", (t) => {
    withShFixture(t, (fx) => {
      const res = runSh(fx, ["--version", VERSION]);
      assert.equal(res.status, 0, res.stderr);
      for (const bin of ["kervan-core", "kervan-team", "kervan-web"]) {
        const dest = path.join(fx.kervanHome, "bin", bin);
        assert.equal(fs.statSync(dest).mode & 0o777, 0o755, `${bin} mode`);
        assert.equal(fs.readlinkSync(path.join(fx.binLink, bin)), dest);
      }
      assert.equal(
        fs.readFileSync(
          path.join(fx.kervanHome, "web", "ui", "index.html"),
          "utf8",
        ),
        "<html>fake-ui</html>\n",
      );
    });
  });

  test("resolves the latest release through the API seam without --version", (t) => {
    withShFixture(t, (fx) => {
      const res = runSh(fx, []);
      assert.equal(res.status, 0, res.stderr);
      assert.ok(fs.existsSync(path.join(fx.kervanHome, "bin", "kervan-web")));
    });
  });

  test("fails closed on checksum mismatch and installs nothing", (t) => {
    withShFixture(t, (fx) => {
      fs.writeFileSync(fx.sumsPath, `${"0".repeat(64)}  ${fx.archive}\n`);
      const res = runSh(fx, ["--version", VERSION]);
      assert.notEqual(res.status, 0);
      assert.match(res.stderr, /checksum mismatch/);
      assert.ok(!fs.existsSync(path.join(fx.kervanHome, "bin", "kervan-core")));
    });
  });

  test("fails closed when SHA256SUMS.txt has no entry for the archive", (t) => {
    withShFixture(t, (fx) => {
      fs.writeFileSync(
        fx.sumsPath,
        `${"a".repeat(64)}  kervan-0.0.0-elsewhere.tar.gz\n`,
      );
      const res = runSh(fx, ["--version", VERSION]);
      assert.notEqual(res.status, 0);
      assert.match(res.stderr, /no entry for/);
      assert.ok(!fs.existsSync(path.join(fx.kervanHome, "bin", "kervan-core")));
    });
  });

  test("fails closed on a missing archive and backs up on reinstall", (t) => {
    withShFixture(t, (fx) => {
      const missing = runSh(fx, ["--version", "0.0.0"]);
      assert.notEqual(missing.status, 0);
      assert.match(missing.stderr, /download failed/);
      assert.equal(runSh(fx, ["--version", VERSION]).status, 0);
      assert.equal(runSh(fx, ["--version", VERSION]).status, 0);
      const prev = path.join(fx.kervanHome, "bin", "kervan-core.prev");
      assert.ok(fs.existsSync(prev), "reinstall must keep a .prev backup");
      assert.equal(fs.statSync(prev).mode & 0o777, 0o755);
    });
  });
});

describe("installer static contracts (#1278)", () => {
  test("install-release.sh verifies checksums and never builds from source", () => {
    assert.match(SH_TEXT, /SHA256SUMS\.txt/);
    assert.match(SH_TEXT, /checksum mismatch/);
    assert.match(SH_TEXT, /chmod 0755/);
    assert.doesNotMatch(SH_TEXT, /cargo build --release/);
    assert.doesNotMatch(SH_TEXT, /npm run build/);
  });
});
