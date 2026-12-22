// install-release.ps1 smoke tests (#1278) - `node --test scripts/install-release-windows.test.mjs`
//
// Hermetic: a fixture release zip + SHA256SUMS.txt in a tempdir is served
// through the local-path seam, with KERVAN_HOME / KERVAN_BIN_DIR in tempdirs.
// Functional cases skip without a PowerShell host and run on the Windows
// platform-smoke leg in ci.yml.

import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import crypto from "node:crypto";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { describe, test } from "node:test";

const ROOT = path.resolve(import.meta.dirname, "..");
const PS1_PATH = path.join(ROOT, "scripts/install-release.ps1");
const PS1_TEXT = fs.readFileSync(PS1_PATH, "utf8");
const VERSION = "9.9.9";
const sha256 = (file) =>
  crypto.createHash("sha256").update(fs.readFileSync(file)).digest("hex");

describe("install-release.ps1 static contract (#1278)", () => {
  test("install-release.ps1 verifies checksums with raw .NET SHA-256", () => {
    assert.match(PS1_TEXT, /System\.Security\.Cryptography\.SHA256/);
    assert.doesNotMatch(PS1_TEXT, /\bGet-FileHash\s+-/);
    assert.match(PS1_TEXT, /SHA256SUMS\.txt/);
    assert.match(PS1_TEXT, /checksum mismatch/);
    assert.match(PS1_TEXT, /refusing to install unverified/);
    assert.match(PS1_TEXT, /Expand-Archive/);
    assert.match(PS1_TEXT, /kervan-web\.exe/);
    assert.match(PS1_TEXT, /web\\ui/);
  });
});

function findPowerShell() {
  if (process.platform !== "win32") return null;
  for (const candidate of ["powershell.exe", "pwsh.exe", "pwsh"]) {
    const probe = spawnSync(
      candidate,
      ["-NoProfile", "-NonInteractive", "-Command", "exit 0"],
      { encoding: "utf8" },
    );
    if (!probe.error && probe.status === 0) return candidate;
  }
  return null;
}

const HOST = findPowerShell();
const psq = (p) => `'${p.replace(/'/g, "''")}'`;

/** Windows PowerShell 5.1 cannot autoload System32 modules under pwsh 7's PSModulePath (#931). */
function psEnv(extra) {
  const env = { ...process.env, ...extra };
  if (HOST === "powershell.exe") delete env.PSModulePath;
  return env;
}

/** Fixture Windows release tree; returns null where the host cannot serve. */
function makePsFixture() {
  const arch = { AMD64: "x86_64", ARM64: "aarch64" }[
    process.env.PROCESSOR_ARCHITECTURE
  ];
  if (!arch) return null;
  const root = fs.mkdtempSync(path.join(os.tmpdir(), "kervan-relinst-"));
  const stage = path.join(root, "stage");
  const uiDir = path.join(stage, "web", "ui");
  fs.mkdirSync(uiDir, { recursive: true });
  for (const bin of ["kervan-core.exe", "kervan-team.exe", "kervan-web.exe"]) {
    fs.writeFileSync(path.join(stage, bin), `fake-${bin}\n`);
  }
  fs.writeFileSync(path.join(uiDir, "index.html"), "<html>fake-ui</html>\n");
  const archive = `kervan-${VERSION}-${arch}-windows.zip`;
  const relDir = path.join(root, "releases", "download", `v${VERSION}`);
  fs.mkdirSync(relDir, { recursive: true });
  const archivePath = path.join(relDir, archive);
  const zip = spawnSync(
    HOST,
    [
      "-NoProfile",
      "-NonInteractive",
      "-Command",
      `Compress-Archive -Path ${psq(path.join(stage, "*"))} -DestinationPath ${psq(archivePath)}`,
    ],
    { encoding: "utf8", env: psEnv({}) },
  );
  assert.equal(zip.status, 0, zip.stderr);
  const sumsPath = path.join(relDir, "SHA256SUMS.txt");
  fs.writeFileSync(sumsPath, `${sha256(archivePath)}  ${archive}\n`);
  return {
    root,
    archive,
    sumsPath,
    releases: path.join(root, "releases"),
    kervanHome: path.join(root, "home", ".kervan"),
    binLink: path.join(root, "home", ".local", "bin"),
  };
}

function runPs1(fx) {
  return spawnSync(
    HOST,
    [
      "-NoProfile",
      "-NonInteractive",
      "-ExecutionPolicy",
      "Bypass",
      "-File",
      PS1_PATH,
      "-Version",
      VERSION,
    ],
    {
      encoding: "utf8",
      env: psEnv({
        KERVAN_RELEASE_BASE_URL: fx.releases,
        KERVAN_HOME: fx.kervanHome,
        KERVAN_BIN_DIR: fx.binLink,
      }),
    },
  );
}

/** Runs `fn` against a fresh Windows fixture, always removing the tempdir. */
function withPsFixture(t, fn) {
  if (!HOST) return t.skip("no PowerShell host on this machine");
  const fx = makePsFixture();
  if (!fx) return t.skip("unsupported PROCESSOR_ARCHITECTURE");
  try {
    fn(fx);
  } finally {
    fs.rmSync(fx.root, { recursive: true, force: true });
  }
}

describe("install-release.ps1 (Windows smoke)", () => {
  test("installs a verified zip: binaries, shims, web/ui", (t) => {
    withPsFixture(t, (fx) => {
      const res = runPs1(fx);
      assert.equal(res.status, 0, res.stderr);
      for (const bin of [
        "kervan-core.exe",
        "kervan-team.exe",
        "kervan-web.exe",
      ]) {
        assert.ok(fs.existsSync(path.join(fx.kervanHome, "bin", bin)), bin);
        assert.ok(
          fs.existsSync(path.join(fx.binLink, bin.replace(/\.exe$/, ".cmd"))),
          `${bin} shim`,
        );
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

  test("fails closed on checksum mismatch and installs nothing", (t) => {
    withPsFixture(t, (fx) => {
      fs.writeFileSync(fx.sumsPath, `${"0".repeat(64)}  ${fx.archive}\n`);
      const res = runPs1(fx);
      assert.notEqual(res.status, 0);
      assert.match(res.stderr + res.stdout, /checksum mismatch/);
      assert.ok(
        !fs.existsSync(path.join(fx.kervanHome, "bin", "kervan-core.exe")),
      );
    });
  });
});
