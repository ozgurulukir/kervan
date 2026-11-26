// Hermetic install.sh tests — `node --test scripts/install-launchers.test.mjs`
//
// Runs the real installer against a throwaway repo tree with stubbed cargo and
// isolated HOME/KERVAN_HOME/KERVAN_BIN_DIR. No build, no npm, no real home.

import assert from "node:assert/strict";
import { execFileSync, spawnSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { after, describe, test } from "node:test";

const REAL_ROOT = path.resolve(import.meta.dirname, "..");
const INSTALLER = path.join(REAL_ROOT, "install.sh");
const tmpDirs = [];

after(() => {
  for (const dir of tmpDirs) fs.rmSync(dir, { recursive: true, force: true });
});

function snapshot(dir) {
  const out = {};
  const walk = (current, rel) => {
    for (const entry of fs
      .readdirSync(current, { withFileTypes: true })
      .sort((a, b) => a.name.localeCompare(b.name))) {
      const abs = path.join(current, entry.name);
      const key = rel ? `${rel}/${entry.name}` : entry.name;
      if (entry.isDirectory()) walk(abs, key);
      else out[key] = fs.readFileSync(abs, "utf8");
    }
  };
  walk(dir, "");
  return out;
}

function makeEnv({ installDir, binDir, home, stubs }) {
  const env = { ...process.env };
  delete env.KERVAN_HOME;
  delete env.KERVAN_BIN_DIR;
  return {
    ...env,
    HOME: home,
    KERVAN_HOME: installDir,
    KERVAN_BIN_DIR: binDir,
    PATH: `${stubs}:${env.PATH}`,
  };
}

/** Builds the minimal fake repo the installer needs, plus isolated dirs. */
function makeFixture({ unitExecStart = null } = {}) {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), "kervan-install-"));
  tmpDirs.push(root);
  const repo = path.join(root, "repo");
  const home = path.join(root, "home");
  const installDir = path.join(root, "install");
  const binDir = path.join(root, "bin");
  const stubs = path.join(root, "stubs");

  fs.mkdirSync(path.join(repo, "kervan-core/target/release"), {
    recursive: true,
  });
  fs.mkdirSync(path.join(repo, "node_modules"), { recursive: true });
  fs.copyFileSync(INSTALLER, path.join(repo, "install.sh"));
  // install.sh delegates the binary copy to this script (#712), so the fixture
  // repo needs it too — otherwise the installer cannot install its binaries.
  fs.mkdirSync(path.join(repo, "scripts"), { recursive: true });
  fs.copyFileSync(
    path.join(REAL_ROOT, "scripts", "install-binary.sh"),
    path.join(repo, "scripts", "install-binary.sh"),
  );
  for (const bin of ["kervan-core", "kervan-team"]) {
    fs.writeFileSync(
      path.join(repo, `kervan-core/target/release/${bin}`),
      `fake ${bin}\n`,
    );
  }
  fs.writeFileSync(
    path.join(repo, "package.json"),
    `${JSON.stringify({ version: "1.2.3" })}\n`,
  );
  const lock = `${JSON.stringify({ name: "fake", version: "1.2.3", lockfileVersion: 3, packages: {} })}\n`;
  fs.writeFileSync(path.join(repo, "package-lock.json"), lock);

  // Pre-populate the destination so the installer skips its npm/copy path.
  fs.mkdirSync(path.join(installDir, "node_modules"), { recursive: true });
  fs.writeFileSync(path.join(installDir, "package-lock.json"), lock);

  fs.mkdirSync(stubs, { recursive: true });
  fs.writeFileSync(path.join(stubs, "cargo"), "#!/bin/sh\nexit 0\n", {
    mode: 0o755,
  });

  const unit = path.join(home, ".config/systemd/user/kervan.service");
  fs.mkdirSync(path.dirname(unit), { recursive: true });
  const execStart = unitExecStart ?? "/somewhere/else/bin/kervan-core --daemon";
  fs.writeFileSync(
    unit,
    `[Service]\nExecStartPre=/usr/bin/false mcp-servers\nExecStart=${execStart}\n`,
  );

  return { root, repo, home, installDir, binDir, stubs, unit };
}

function runInstaller(fixture, { umask = null } = {}) {
  const installer = path.join(fixture.repo, "install.sh");
  // `umask` reproduces the desktop default that exposed the 0775 install (#712).
  const [command, args] = umask
    ? ["bash", ["-c", `umask ${umask}; exec bash "$0"`, installer]]
    : ["bash", [installer]];
  const result = spawnSync(command, args, {
    encoding: "utf8",
    env: makeEnv(fixture),
  });
  assert.equal(
    result.status,
    0,
    `installer failed:\n${result.stdout}\n${result.stderr}`,
  );
  return result;
}

/** Evaluates the launcher's default KERVAN_HOME in a clean environment. */
function resolvedHome(launcher, override = null) {
  const line = fs
    .readFileSync(launcher, "utf8")
    .split(/\r?\n/)
    .find((l) => l.startsWith("export KERVAN_HOME="));
  assert.ok(line, `no KERVAN_HOME default in ${launcher}`);
  const env = { ...process.env };
  delete env.KERVAN_HOME;
  if (override) env.KERVAN_HOME = override;
  return execFileSync("bash", ["-c", `${line}; printf '%s' "$KERVAN_HOME"`], {
    encoding: "utf8",
    env,
  });
}

describe("install.sh launchers and systemd guard", () => {
  test("launchers default to the resolved install directory, not $HOME/.kervan", () => {
    const fixture = makeFixture();
    const homeBefore = snapshot(fixture.home);
    runInstaller(fixture);

    for (const name of [
      "kervan",
      "kervan-web",
      "kervan-telegram",
      "kervan-tui",
    ]) {
      const launcher = path.join(fixture.binDir, name);
      assert.equal(
        resolvedHome(launcher),
        fixture.installDir,
        `${name} default KERVAN_HOME`,
      );
      assert.equal(
        resolvedHome(launcher, "/runtime/override"),
        "/runtime/override",
        `${name} runtime override`,
      );
      assert.ok(
        !fs.readFileSync(launcher, "utf8").includes("$HOME/.kervan"),
        `${name} still hardcodes $HOME/.kervan`,
      );
    }

    assert.deepEqual(
      snapshot(fixture.home),
      homeBefore,
      "the installer changed a file under HOME",
    );
  });

  test("the legacy systemd rewrite skips a unit whose ExecStart is elsewhere", () => {
    const fixture = makeFixture();
    runInstaller(fixture);
    const unit = fs.readFileSync(fixture.unit, "utf8");
    assert.match(
      unit,
      /ExecStartPre=.*mcp-servers/,
      "a foreign unit's ExecStartPre was removed",
    );
  });

  test("the legacy systemd rewrite cleans the install directory's own unit", () => {
    const fixture = makeFixture();
    fs.writeFileSync(
      fixture.unit,
      `[Service]\nExecStartPre=/usr/bin/false mcp-servers\nExecStart=${fixture.installDir}/bin/kervan-core --daemon\n`,
    );
    runInstaller(fixture);
    const unit = fs.readFileSync(fixture.unit, "utf8");
    assert.doesNotMatch(
      unit,
      /ExecStartPre=.*mcp-servers/,
      "the install unit's ExecStartPre was kept",
    );
  });
});

test("installs both Rust binaries 0755 even under umask 002 (#712)", () => {
  const fixture = makeFixture();
  runInstaller(fixture, { umask: "002" });

  for (const bin of ["kervan-core", "kervan-team"]) {
    const installed = path.join(fixture.installDir, "bin", bin);
    const mode = fs.statSync(installed).mode & 0o777;
    // verifyCoreBinary refuses group/other-writable binaries, so a 0775
    // install is one its own CLI will not run.
    assert.equal(
      mode & 0o022,
      0,
      `${bin} landed group/other-writable (0${mode.toString(8)})`,
    );
    assert.ok(mode & 0o100, `${bin} is not owner-executable`);
  }

  // The same `chmod +x` trap sat on the launchers and the bin directory
  // (install.sh), where a group-writable executable runs with the operator's
  // privileges and a group-writable bin dir can swap the binary.
  const groupWritable = [];
  for (const rel of [
    "bin",
    "../bin/kervan",
    "../bin/kervan-web",
    "../bin/kervan-team",
  ]) {
    const target = path.resolve(fixture.installDir, rel);
    if (!fs.existsSync(target)) continue;
    const mode = fs.statSync(target).mode & 0o777;
    if (mode & 0o022) groupWritable.push(`${rel} (0${mode.toString(8)})`);
  }
  assert.deepEqual(groupWritable, []);
});
