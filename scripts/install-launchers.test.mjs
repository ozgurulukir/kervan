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
  // install.sh delegates the binary copy to this script (#712) and the
  // dependency install to install-ts-deps.sh / check-installed-imports.mjs
  // (#743), so the fixture repo needs them too.
  fs.mkdirSync(path.join(repo, "scripts"), { recursive: true });
  for (const helper of [
    "install-binary.sh",
    "install-ts-deps.sh",
    "install-workspace-pkg.sh",
    "check-installed-imports.mjs",
  ]) {
    fs.copyFileSync(
      path.join(REAL_ROOT, "scripts", helper),
      path.join(repo, "scripts", helper),
    );
  }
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

  // Launcher entries, and the TUI's own dependency tree (#743). npm does not
  // hoist react/ink — the lockfile pins them under ts-ipc/node_modules — so a
  // destination that only mirrors the root tree cannot run the TUI.
  const entries = {
    "ts-ipc/cli.ts": 'import fs from "node:fs";\nexport default fs;\n',
    "ts-ipc/tui/index.tsx":
      'import React from "react";\nexport const App = () => React;\n',
    "gateways/web/src/server.ts": "export const port = 0;\n",
    "gateways/telegram/src/gateway.ts": "export const bot = 0;\n",
    "gateways/feishu/src/gateway.ts": "export const bot = 0;\n",
    "gateways/whatsapp/src/gateway.ts": "export const bot = 0;\n",
  };
  for (const [rel, body] of Object.entries(entries)) {
    fs.mkdirSync(path.dirname(path.join(repo, rel)), { recursive: true });
    fs.writeFileSync(path.join(repo, rel), body);
  }
  const nestedReact = path.join(repo, "ts-ipc/node_modules/react");
  fs.mkdirSync(nestedReact, { recursive: true });
  fs.writeFileSync(
    path.join(nestedReact, "package.json"),
    `${JSON.stringify({ name: "react", version: "19.3.1", main: "index.js" })}\n`,
  );
  fs.writeFileSync(
    path.join(nestedReact, "index.js"),
    "module.exports = {};\n",
  );
  fs.mkdirSync(path.join(repo, "gateways/whatsapp/scripts"), {
    recursive: true,
  });
  fs.writeFileSync(
    path.join(repo, "gateways/whatsapp/scripts/apply-crypto-patch.cjs"),
    "process.exit(0);\n",
  );

  // Pre-populate the destination so the installer skips its npm/copy path.
  fs.mkdirSync(path.join(installDir, "node_modules"), { recursive: true });
  fs.writeFileSync(path.join(installDir, "package-lock.json"), lock);

  fs.mkdirSync(stubs, { recursive: true });
  fs.writeFileSync(path.join(stubs, "cargo"), "#!/bin/sh\nexit 0\n", {
    mode: 0o755,
  });
  // The fixture repo carries a ts-ipc workspace, so install.sh would run the
  // real esbuild bundle (`npm run build -w kervan-ipc`). Stub npm: no network,
  // no build, no lockfile drift.
  fs.writeFileSync(path.join(stubs, "npm"), "#!/bin/sh\nexit 0\n", {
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

function runInstaller(fixture, { umask = null, expectFailure = false } = {}) {
  const installer = path.join(fixture.repo, "install.sh");
  // `umask` reproduces the desktop default that exposed the 0775 install (#712).
  const [command, args] = umask
    ? ["bash", ["-c", `umask ${umask}; exec bash "$0"`, installer]]
    : ["bash", [installer]];
  const result = spawnSync(command, args, {
    encoding: "utf8",
    env: makeEnv(fixture),
  });
  if (expectFailure) {
    assert.notEqual(
      result.status,
      0,
      `installer should have refused:\n${result.stdout}\n${result.stderr}`,
    );
    return result;
  }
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

test("mirrors a workspace's own node_modules into the destination (#743)", () => {
  const fixture = makeFixture();
  runInstaller(fixture);

  // `import React from "react"` resolves only through ts-ipc/node_modules;
  // the hoisted root tree has no react at all, which is why kervan-tui died
  // with ERR_MODULE_NOT_FOUND after a fresh install.
  const installedReact = path.join(
    fixture.installDir,
    "ts-ipc/node_modules/react/index.js",
  );
  assert.ok(
    fs.existsSync(installedReact),
    "the TUI's nested dependency tree was not installed",
  );
  assert.equal(
    fs.readFileSync(installedReact, "utf8"),
    fs.readFileSync(
      path.join(fixture.repo, "ts-ipc/node_modules/react/index.js"),
      "utf8",
    ),
  );
});

test("refuses to finish when a launcher entry cannot resolve its imports (#743)", () => {
  const fixture = makeFixture();
  // The repo npm would hand the TUI its react tree; the destination must not
  // be reported as successfully installed without it.
  fs.rmSync(path.join(fixture.repo, "ts-ipc/node_modules"), {
    recursive: true,
    force: true,
  });
  const result = runInstaller(fixture, { expectFailure: true });

  assert.match(
    result.stderr,
    /ts-ipc\/tui\/index\.tsx: cannot resolve 'react'/,
    `the failure did not name the entry and package:\n${result.stderr}`,
  );
  assert.match(result.stderr, /ERR_MODULE_NOT_FOUND/);
});

test("refreshes destination node_modules when package-lock.json changes (#743)", () => {
  const fixture = makeFixture();
  fs.writeFileSync(
    path.join(fixture.installDir, "node_modules/.stale-marker"),
    "old\n",
  );
  fs.writeFileSync(
    path.join(fixture.repo, "node_modules/.fresh-marker"),
    "new\n",
  );
  fs.writeFileSync(
    path.join(fixture.repo, "package-lock.json"),
    `${JSON.stringify({ name: "fake", version: "1.2.4", lockfileVersion: 3, packages: {} })}\n`,
  );

  runInstaller(fixture);

  assert.ok(
    !fs.existsSync(path.join(fixture.installDir, "node_modules/.stale-marker")),
    "stale root node_modules was not replaced after package-lock.json changed",
  );
  assert.ok(
    fs.existsSync(path.join(fixture.installDir, "node_modules/.fresh-marker")),
    "fresh root node_modules was not copied after package-lock.json changed",
  );
  assert.equal(
    fs.readFileSync(path.join(fixture.installDir, "package-lock.json"), "utf8"),
    fs.readFileSync(path.join(fixture.repo, "package-lock.json"), "utf8"),
    "destination package-lock.json was not updated",
  );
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

test("prunes a workspace file deleted upstream, and says which one (#773)", () => {
  const fixture = makeFixture();
  const orphan = "ts-ipc/gateway/orphan.ts";
  const asset = "gateways/web/public/app.js";
  for (const [rel, body] of [
    [orphan, "export const orphan = 1;\n"],
    [asset, "window.KervanApp = {};\n"],
    // Package metadata is copied from the workspace root, so it has to be in
    // the install set too: pruning a deployed package.json would break the
    // mini-workspace resolution the launchers depend on.
    ["gateways/web/package.json", '{"name":"kervan-web","version":"0.0.0"}\n'],
    ["gateways/web/tsconfig.json", '{"extends":"../../tsconfig.base.json"}\n'],
  ]) {
    fs.mkdirSync(path.dirname(path.join(fixture.repo, rel)), {
      recursive: true,
    });
    fs.writeFileSync(path.join(fixture.repo, rel), body);
  }

  runInstaller(fixture);
  for (const rel of [orphan, asset]) {
    assert.ok(
      fs.existsSync(path.join(fixture.installDir, rel)),
      `${rel} was not installed in the first place`,
    );
  }

  // Upstream deletes both files. `cp -r`/`cp` alone would leave the deployed
  // copies behind forever, and a stale module left in place can satisfy an
  // import the repo no longer ships.
  for (const rel of [orphan, asset]) fs.rmSync(path.join(fixture.repo, rel));
  const result = runInstaller(fixture);

  for (const rel of [orphan, asset]) {
    assert.ok(
      !fs.existsSync(path.join(fixture.installDir, rel)),
      `${rel} survived a reinstall after upstream deleted it`,
    );
    assert.match(
      result.stdout,
      new RegExp(`pruned stale ${rel.replace(/[.*+?^${}()|[\]\\]/g, "\\$&")}`),
      `the prune of ${rel} was not reported:\n${result.stdout}`,
    );
  }
  // The prune must not touch what is still in the install set: one source
  // file from the TS walk, one from an install subtree.
  for (const rel of [
    "ts-ipc/cli.ts",
    "gateways/whatsapp/scripts/apply-crypto-patch.cjs",
    "gateways/web/package.json",
    "gateways/web/tsconfig.json",
  ]) {
    assert.ok(
      fs.existsSync(path.join(fixture.installDir, rel)),
      `${rel} was pruned even though the repo still ships it`,
    );
  }
});

test("prunes files an older installer copied but this one never will (#773)", () => {
  const fixture = makeFixture();
  // Reproduces the deployed tree found on a real machine: an older installer
  // copied test files and pre-rebrand scripts, so they outlive the change that
  // stopped shipping them.
  const leftovers = {
    "ts-ipc/gateway/legacy.test.ts": "export {};\n",
    "gateways/web/src/visualizer.ts": "export const visualizer = 1;\n",
    "ts-ipc/.mimosa/hook-state/session.json": "{}\n",
  };
  for (const [rel, body] of Object.entries(leftovers)) {
    fs.mkdirSync(path.dirname(path.join(fixture.installDir, rel)), {
      recursive: true,
    });
    fs.writeFileSync(path.join(fixture.installDir, rel), body);
  }
  // The same class from the other side: a test file the repo *does* have is
  // not in the install set, so it must never reach the destination either.
  const upstreamTest = "ts-ipc/gateway/upstream.test.ts";
  fs.mkdirSync(path.dirname(path.join(fixture.repo, upstreamTest)), {
    recursive: true,
  });
  fs.writeFileSync(path.join(fixture.repo, upstreamTest), "export {};\n");

  runInstaller(fixture);

  assert.ok(
    !fs.existsSync(path.join(fixture.installDir, upstreamTest)),
    "a test file was installed",
  );

  for (const rel of Object.keys(leftovers)) {
    assert.ok(
      !fs.existsSync(path.join(fixture.installDir, rel)),
      `${rel} survived the prune`,
    );
  }
  // A directory the prune emptied goes with it, so no dead shells accumulate.
  assert.ok(
    !fs.existsSync(path.join(fixture.installDir, "ts-ipc/.mimosa")),
    "the emptied directory shell was kept",
  );
  // The shared hoisted tree and the mirrored per-workspace tree are outside
  // the install set by design: pruning them would delete the runtime deps.
  assert.ok(
    fs.existsSync(
      path.join(fixture.installDir, "ts-ipc/node_modules/react/index.js"),
    ),
    "the prune ate a mirrored workspace dependency",
  );
});

test("never prunes inside the dependency trees (#773)", () => {
  const fixture = makeFixture();
  runInstaller(fixture);

  // node_modules is not part of the install set: the root tree is mirrored
  // from the repo and each workspace tree is mirrored per run, so a prune that
  // walked into it would delete dependencies whose restore depends on
  // install-ts-deps.sh noticing they are gone. The prune reports every file it
  // removes, so the boundary is assertable without reaching into the shell.
  const result = runInstaller(fixture);
  assert.doesNotMatch(
    result.stdout,
    /pruned stale \S*node_modules\//,
    `the prune entered a node_modules tree:\n${result.stdout}`,
  );
  assert.equal(
    fs.readFileSync(
      path.join(fixture.installDir, "ts-ipc/node_modules/react/index.js"),
      "utf8",
    ),
    fs.readFileSync(
      path.join(fixture.repo, "ts-ipc/node_modules/react/index.js"),
      "utf8",
    ),
  );
  // The workspace symlinks sit in the same tree and are how every gateway
  // resolves `kervan-ipc`; a prune that treated them as stale files would take
  // them out.
  for (const pkg of ["kervan-ipc", "kervan-web", "kervan-feishu"]) {
    assert.ok(
      fs
        .lstatSync(path.join(fixture.installDir, "node_modules", pkg))
        .isSymbolicLink(),
      `${pkg} is no longer a symlink`,
    );
  }
});
