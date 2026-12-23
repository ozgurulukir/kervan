// Hermetic install.sh tests — `node --test scripts/install-launchers.test.mjs`
//
// Runs the real installer against a throwaway repo tree with stubbed cargo and
// isolated HOME/KERVAN_HOME/KERVAN_BIN_DIR. No build, no npm, no real home.

import assert from "node:assert/strict";
import { execFileSync, spawn, spawnSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { after, describe, test as nodeTest } from "node:test";
import { skipWithoutShell } from "./posix-shell.mjs";

// The installer is a bash script: without bash these cases report a skip with
// the reason instead of dying inside spawnSync (#826). Only `test` is wrapped:
// wrapping `describe` would not execute its body, so its cases would vanish
// from the reported totals instead of being counted as skipped.
const test = skipWithoutShell(nodeTest);

const REAL_ROOT = path.resolve(import.meta.dirname, "..");
const INSTALLER = path.join(REAL_ROOT, "install.sh");
const tmpDirs = [];

after(() => {
  for (const dir of tmpDirs) fs.rmSync(dir, { recursive: true, force: true });
});

function escapeRegExp(text) {
  return text.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
}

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
    "install-flags.sh",
    "install-prune.mjs",
    "check-installed-imports.mjs",
  ]) {
    fs.copyFileSync(
      path.join(REAL_ROOT, "scripts", helper),
      path.join(repo, "scripts", helper),
    );
  }
  for (const bin of ["kervan-core", "kervan-team", "kervan-web"]) {
    // The B1 fixture execs the installed kervan-web through its wrapper, so
    // that fake must be a runnable script; the others are never executed.
    const body =
      bin === "kervan-web"
        ? "#!/bin/sh\necho REAL-BINARY args:$@\n"
        : `fake ${bin}\n`;
    fs.writeFileSync(
      path.join(repo, `kervan-core/target/release/${bin}`),
      body,
      { mode: 0o755 },
    );
  }
  fs.writeFileSync(
    path.join(repo, "package.json"),
    `${JSON.stringify({ version: "1.2.3" })}\n`,
  );
  const lock = `${JSON.stringify({ name: "fake", version: "1.2.3", lockfileVersion: 3, packages: {} })}\n`;
  fs.writeFileSync(path.join(repo, "package-lock.json"), lock);

  // Launcher entries, and the web gateway's own dependency tree (#743).
  // npm does not hoist jsdom — the lockfile pins it under
  // gateways/web/node_modules — so a destination that only mirrors the
  // root tree cannot run the web gateway.
  const entries = {
    "ts-ipc/cli.ts": 'import fs from "node:fs";\nexport default fs;\n',
    "gateways/web/src/server.ts":
      'import { JSDOM } from "jsdom";\nexport const port = 0;\n',
    "gateways/telegram/src/gateway.ts": "export const bot = 0;\n",
    "gateways/feishu/src/gateway.ts": "export const bot = 0;\n",
    "gateways/whatsapp/src/gateway.ts": "export const bot = 0;\n",
  };
  for (const [rel, body] of Object.entries(entries)) {
    fs.mkdirSync(path.dirname(path.join(repo, rel)), { recursive: true });
    fs.writeFileSync(path.join(repo, rel), body);
  }
  const nestedJsdom = path.join(repo, "gateways/web/node_modules/jsdom");
  fs.mkdirSync(nestedJsdom, { recursive: true });
  fs.writeFileSync(
    path.join(nestedJsdom, "package.json"),
    `${JSON.stringify({ name: "jsdom", version: "26.0.0", main: "index.js" })}\n`,
  );
  fs.writeFileSync(
    path.join(nestedJsdom, "index.js"),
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

function runInstaller(
  fixture,
  { umask = null, expectFailure = false, env = {}, args: extraArgs = [] } = {},
) {
  const installer = path.join(fixture.repo, "install.sh");
  // `umask` reproduces the desktop default that exposed the 0775 install (#712).
  // Extra args reach the real flag parser; the -c form forwards them via "$@".
  const args = umask
    ? ["-c", `umask ${umask}; exec bash "$0" "$@"`, installer, ...extraArgs]
    : [installer, ...extraArgs];
  const result = spawnSync("bash", args, {
    encoding: "utf8",
    env: { ...makeEnv(fixture), ...env },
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

    for (const name of ["kervan", "kervan-telegram"]) {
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
    // Since #1235 the web gateway is the Rust binary installed in the
    // destination. #1298: the bin-dir surface is a wrapper script (not a
    // symlink) that pins KERVAN_WEB_DEFAULT_ROOTS to $HOME so the
    // launcher-default rung resolves on a fresh install.
    const webBinary = path.join(fixture.installDir, "bin", "kervan-web");
    const webSurface = path.join(fixture.binDir, "kervan-web");
    assert.ok(fs.existsSync(webBinary), "kervan-web binary was not installed");
    assert.ok(
      !fs.lstatSync(webSurface).isSymbolicLink(),
      "kervan-web surface must be the wrapper script, not a symlink",
    );
    const webWrapper = fs.readFileSync(webSurface, "utf8");
    assert.ok(
      webWrapper.includes(
        'export KERVAN_WEB_DEFAULT_ROOTS="${KERVAN_WEB_DEFAULT_ROOTS:-$HOME}"',
      ),
      "wrapper must defer $HOME expansion to runtime",
    );
    assert.ok(
      !webWrapper.includes(fixture.home),
      "wrapper must not bake the install-time HOME path",
    );
    assert.ok(
      webWrapper.includes(path.join(fixture.installDir, "bin", "kervan-web")),
      "wrapper must exec the installed binary",
    );

    assert.deepEqual(
      snapshot(fixture.home),
      homeBefore,
      "the installer changed a file under HOME",
    );
  });

  test("kervan-web wrapper resolves a changed runtime HOME (#1320)", () => {
    const fixture = makeFixture();
    runInstaller(fixture);
    const webBinary = path.join(fixture.installDir, "bin", "kervan-web");
    fs.writeFileSync(
      webBinary,
      '#!/bin/sh\necho "$KERVAN_WEB_DEFAULT_ROOTS"\n',
      { mode: 0o755 },
    );
    const webSurface = path.join(fixture.binDir, "kervan-web");
    const envWithRuntimeHome = { ...process.env, HOME: "/runtime/home" };
    delete envWithRuntimeHome.KERVAN_WEB_DEFAULT_ROOTS;
    assert.equal(
      execFileSync(webSurface, [], {
        env: envWithRuntimeHome,
        encoding: "utf8",
      }),
      "/runtime/home\n",
    );
    assert.equal(
      execFileSync(webSurface, [], {
        env: {
          ...envWithRuntimeHome,
          KERVAN_WEB_DEFAULT_ROOTS: "/explicit/root",
        },
        encoding: "utf8",
      }),
      "/explicit/root\n",
    );
  });

  test("re-installing over a legacy kervan-web symlink keeps the binary intact (#1298, PR #1310 B1)", () => {
    const fixture = makeFixture();
    // The pre-wrapper install shape: the bin-dir surface was a symlink to the
    // real binary. The wrapper heredoc (`cat >`) follows symlinks, so without
    // the installer's `rm -f` first, an upgrade overwrote the binary itself
    // with the 3-line wrapper text and every invocation exec-looped forever.
    const installedBinary = path.join(fixture.installDir, "bin", "kervan-web");
    fs.mkdirSync(path.dirname(installedBinary), { recursive: true });
    const binaryBody = "#!/bin/sh\necho REAL-BINARY args:$@\n";
    fs.writeFileSync(installedBinary, binaryBody, { mode: 0o755 });
    fs.mkdirSync(fixture.binDir, { recursive: true });
    fs.symlinkSync(installedBinary, path.join(fixture.binDir, "kervan-web"));

    runInstaller(fixture);

    const surface = path.join(fixture.binDir, "kervan-web");
    assert.ok(
      !fs.lstatSync(surface).isSymbolicLink(),
      "the legacy symlink survived the upgrade",
    );
    assert.ok(
      fs.readFileSync(surface, "utf8").includes("KERVAN_WEB_DEFAULT_ROOTS"),
      "the surface is not the wrapper script",
    );
    // The bytes the installer just installed (the fixture's fake binary) must
    // survive: the heredoc writes the *surface*, never through a link to it.
    assert.equal(
      fs.readFileSync(installedBinary, "utf8"),
      "#!/bin/sh\necho REAL-BINARY args:$@\n",
      "the installed binary was overwritten by the wrapper heredoc",
    );
    // And the wrapper must actually reach it — the end-to-end form of the
    // bricked-upgrade bug (an exec loop of wrapper → itself).
    const out = execFileSync(surface, ["--probe"], { encoding: "utf8" });
    assert.equal(out, "REAL-BINARY args:--probe\n");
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

  // `import { JSDOM } from "jsdom"` resolves only through
  // gateways/web/node_modules; the hoisted root tree has no jsdom at
  // all (#743 failure class).
  const installedJsdom = path.join(
    fixture.installDir,
    "gateways/web/node_modules/jsdom/index.js",
  );
  assert.ok(
    fs.existsSync(installedJsdom),
    "the web gateway's nested dependency tree was not installed",
  );
  assert.equal(
    fs.readFileSync(installedJsdom, "utf8"),
    fs.readFileSync(
      path.join(fixture.repo, "gateways/web/node_modules/jsdom/index.js"),
      "utf8",
    ),
  );
});

test("refuses to finish when a launcher entry cannot resolve its imports (#743)", () => {
  const fixture = makeFixture();
  // The web gateway is no longer a tsx launcher (#1235); use the Telegram
  // launcher to prove a missing dependency still fails the install loudly.
  const entry = path.join(fixture.repo, "gateways/telegram/src/gateway.ts");
  fs.writeFileSync(
    entry,
    'import { JSDOM } from "jsdom";\nexport const bot = 0;\n',
  );
  const nestedJsdom = path.join(
    fixture.repo,
    "gateways/telegram/node_modules/jsdom",
  );
  fs.mkdirSync(nestedJsdom, { recursive: true });
  fs.writeFileSync(
    path.join(nestedJsdom, "package.json"),
    `${JSON.stringify({ name: "jsdom", version: "26.0.0", main: "index.js" })}\n`,
  );
  fs.writeFileSync(
    path.join(nestedJsdom, "index.js"),
    "module.exports = {};\n",
  );
  fs.rmSync(path.join(fixture.repo, "gateways/telegram/node_modules"), {
    recursive: true,
    force: true,
  });
  const result = runInstaller(fixture, { expectFailure: true });

  assert.match(
    result.stderr,
    /gateways\/telegram\/src\/gateway\.ts: cannot resolve 'jsdom'/,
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

test("installs the Rust binaries 0755 even under umask 002 (#712)", () => {
  const fixture = makeFixture();
  runInstaller(fixture, { umask: "002" });

  for (const bin of ["kervan-core", "kervan-team", "kervan-web"]) {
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
    // A wholesale subtree arm no fixture covered before: `patches/` is live
    // for the WhatsApp gateway and is installed verbatim.
    ["gateways/whatsapp/patches/x.patch", "--- a/p\n+++ b/p\n"],
    // Shares a basename with the stale file planted below, in another
    // directory, so membership has to match the whole path.
    ["ts-ipc/src/keep.ts", "export const keep = 1;\n"],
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

  // A stale root-level `keep.ts`, while the install set holds `src/keep.ts`:
  // a suffix or basename membership test would keep it.
  fs.writeFileSync(
    path.join(fixture.installDir, "ts-ipc/keep.ts"),
    "export {};\n",
  );

  // Upstream deletes both files. `cp -r`/`cp` alone would leave the deployed
  // copies behind forever, and a stale module left in place can satisfy an
  // import the repo no longer ships.
  for (const rel of [orphan, asset]) fs.rmSync(path.join(fixture.repo, rel));
  const result = runInstaller(fixture);

  assert.ok(
    !fs.existsSync(path.join(fixture.installDir, "ts-ipc/keep.ts")),
    "membership matched a suffix instead of the whole relative path",
  );
  // The documented operator-facing contract is the whole line, count included:
  // an unanchored /pruned stale/ match would accept a summary without it.
  for (const [pkg, count] of [
    ["ts-ipc", 2],
    ["gateways/web", 1],
  ]) {
    assert.match(
      result.stdout,
      new RegExp(
        `^✓ ${pkg} → \\S+ \\(pruned ${count} stale file\\(s\\)\\)$`,
        "m",
      ),
      `the ${pkg} summary line is wrong:\n${result.stdout}`,
    );
  }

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
    "ts-ipc/src/keep.ts",
    "gateways/whatsapp/scripts/apply-crypto-patch.cjs",
    "gateways/whatsapp/patches/x.patch",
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
  // Leftovers seen in a deployed tree (measured on this machine: installed test
  // files, `.mimosa/` tool state, pre-rebrand scripts). No shipped installer
  // copies test files today, so these come from older layouts or manual syncs —
  // either way this installer must remove them.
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
      path.join(fixture.installDir, "gateways/web/node_modules/jsdom/index.js"),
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
      path.join(fixture.installDir, "gateways/web/node_modules/jsdom/index.js"),
      "utf8",
    ),
    fs.readFileSync(
      path.join(fixture.repo, "gateways/web/node_modules/jsdom/index.js"),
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

test("rebuilds dist and drops one the repo stopped shipping (#773)", () => {
  const fixture = makeFixture();
  const bundle = "ts-ipc/dist/kervan.mjs";
  fs.mkdirSync(path.dirname(path.join(fixture.repo, bundle)), {
    recursive: true,
  });
  fs.writeFileSync(path.join(fixture.repo, bundle), "// v1\n");

  runInstaller(fixture);
  assert.equal(
    fs.readFileSync(path.join(fixture.installDir, bundle), "utf8"),
    "// v1\n",
    "a shipped dist was not installed",
  );

  // The generated launcher runs `ts-ipc/dist/kervan.mjs` whenever it exists, so
  // a bundle the repo has retired would keep being executed against the
  // freshly-copied sources — the false green this whole guard is about.
  fs.rmSync(path.join(fixture.repo, "ts-ipc/dist"), { recursive: true });
  const result = runInstaller(fixture);

  assert.ok(
    !fs.existsSync(path.join(fixture.installDir, "ts-ipc/dist")),
    "a retired dist bundle survived the reinstall",
  );
  // dist is rebuilt, not pruned file-by-file: it must not appear as a prune.
  assert.doesNotMatch(result.stdout, /pruned stale \S*dist\//);
});

test("a no-change reinstall prunes nothing and says so (#773)", () => {
  const fixture = makeFixture();
  runInstaller(fixture);
  const second = runInstaller(fixture);

  // The install set and the destination agree, so there is nothing to report:
  // any `pruned stale` line here means the manifest and the copy disagree and
  // the package was unlinked and rewritten rather than merged.
  assert.doesNotMatch(
    second.stdout,
    /pruned stale/,
    `a clean reinstall reported prunes:\n${second.stdout}`,
  );
  assert.doesNotMatch(second.stdout, /\(pruned \d+ stale file\(s\)\)/);
  // Anchored: the operator-facing contract is the exact line, not a substring
  // that a `.bak` suffix or a stray prefix would also satisfy.
  assert.match(second.stdout, /^✓ ts-ipc → \S+$/m);
});

test("prunes stale symlinks, keeps manifest links, at any depth (#773)", () => {
  const fixture = makeFixture();
  const target = path.join(fixture.root, "outside.ts");
  fs.writeFileSync(target, "export const outside = 1;\n");

  // A symlink the repo ships inside an installed subtree must stay installed.
  fs.mkdirSync(path.join(fixture.repo, "gateways/web/public"), {
    recursive: true,
  });
  fs.writeFileSync(
    path.join(fixture.repo, "gateways/web/public/app.js"),
    "window.KervanApp = {};\n",
  );
  fs.symlinkSync(
    "app.js",
    path.join(fixture.repo, "gateways/web/public/alias.js"),
  );

  // Leftovers from an older install: a link at package root and one deeper.
  fs.mkdirSync(path.join(fixture.installDir, "ts-ipc/gateway"), {
    recursive: true,
  });
  fs.symlinkSync(
    target,
    path.join(fixture.installDir, "ts-ipc/legacy-link.ts"),
  );
  fs.symlinkSync(
    target,
    path.join(fixture.installDir, "ts-ipc/gateway/deep-link.ts"),
  );
  fs.writeFileSync(path.join(fixture.installDir, "ts-ipc/oldRoot.ts"), "x\n");

  const result = runInstaller(fixture);

  for (const rel of [
    "ts-ipc/legacy-link.ts",
    "ts-ipc/gateway/deep-link.ts",
    "ts-ipc/oldRoot.ts",
  ]) {
    assert.match(
      result.stdout,
      new RegExp(
        `^ {2}pruned stale ${rel.replace(/[.*+?^${}()|[\]\\]/g, "\\$&")}$`,
        "m",
      ),
      `${rel} was not pruned:\n${result.stdout}`,
    );
    assert.ok(!fs.existsSync(path.join(fixture.installDir, rel)), rel);
  }
  assert.equal(fs.readFileSync(target, "utf8"), "export const outside = 1;\n");
  const kept = path.join(fixture.installDir, "gateways/web/public/alias.js");
  assert.ok(
    fs.lstatSync(kept).isSymbolicLink(),
    "a shipped symlink was pruned",
  );
  assert.equal(fs.readlinkSync(kept), "app.js");
});

test("works with a BSD-style mktemp that demands a template (#773)", () => {
  const fixture = makeFixture();
  // macOS `mktemp` rejects a bare call: `usage: mktemp ... template`.
  fs.writeFileSync(
    path.join(fixture.stubs, "mktemp"),
    '#!/bin/sh\n[ "$#" -ge 1 ] || { echo "usage: mktemp template" >&2; exit 1; }\nexec /usr/bin/mktemp "$@"\n',
    { mode: 0o755 },
  );

  runInstaller(fixture);

  assert.ok(
    fs.existsSync(path.join(fixture.installDir, "ts-ipc/cli.ts")),
    "the installer did not get past the workspace copy",
  );
});

test("a relative TMPDIR cannot empty the manifest and wipe the package (#773)", () => {
  const fixture = makeFixture();
  runInstaller(fixture);

  // The manifest is written from a subshell that cd's into the source tree, so
  // a relative TMPDIR would put it in the repo and leave the destination's
  // manifest empty — the prune would then delete every installed source file.
  const result = runInstaller(fixture, { env: { TMPDIR: "." } });

  assert.match(result.stdout, /^✓ ts-ipc → \S+$/m, result.stdout);
  assert.ok(
    fs.existsSync(path.join(fixture.installDir, "ts-ipc/cli.ts")),
    "the prune deleted installed sources when TMPDIR was relative",
  );
  const litter = fs
    .readdirSync(fixture.repo, { recursive: true })
    .filter((f) => String(f).startsWith("kervan-manifest."));
  assert.deepEqual(litter, [], "the manifest was written into the repo");
});

/** Runs the package installer directly, for the guards install.sh cannot reach. */
function runPackageInstaller(repo, installDir, rel) {
  return spawnSync(
    "bash",
    [
      path.join(REAL_ROOT, "scripts/install-workspace-pkg.sh"),
      repo,
      installDir,
      rel,
    ],
    { encoding: "utf8" },
  );
}

function tempTree() {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), "kervan-pkg-"));
  tmpDirs.push(root);
  return root;
}

test("refuses to prune when the sources cannot be enumerated (#773)", () => {
  const root = tempTree();
  const repo = path.join(root, "repo");
  const installDir = path.join(root, "install");
  fs.mkdirSync(path.join(repo, "pkg/src"), { recursive: true });
  fs.writeFileSync(path.join(repo, "pkg/src/a.ts"), "export const a = 1;\n");
  fs.mkdirSync(path.join(installDir, "pkg/src"), { recursive: true });
  fs.writeFileSync(
    path.join(installDir, "pkg/src/a.ts"),
    "export const a = 1;\n",
  );
  fs.chmodSync(path.join(repo, "pkg"), 0o000);

  try {
    const result = runPackageInstaller(repo, installDir, "pkg");
    assert.notEqual(
      result.status,
      0,
      `a broken source walk was read as an empty package:\n${result.stdout}`,
    );
    // Fail closed: the installed source the operator is running from survives.
    assert.ok(
      fs.existsSync(path.join(installDir, "pkg/src/a.ts")),
      "the prune ran against an enumeration it could not complete",
    );
  } finally {
    fs.chmodSync(path.join(repo, "pkg"), 0o755);
  }
});

test("refuses to prune an empty install set into a populated package (#773)", () => {
  const root = tempTree();
  const repo = path.join(root, "repo");
  const installDir = path.join(root, "install");
  // Upstream package exists but holds nothing installable.
  fs.mkdirSync(path.join(repo, "pkg"), { recursive: true });
  fs.mkdirSync(path.join(installDir, "pkg/src"), { recursive: true });
  fs.writeFileSync(
    path.join(installDir, "pkg/src/a.ts"),
    "export const a = 1;\n",
  );

  const result = runPackageInstaller(repo, installDir, "pkg");

  assert.notEqual(
    result.status,
    0,
    `an empty set pruned anyway:\n${result.stdout}`,
  );
  assert.match(result.stderr, /refusing to prune/);
  assert.ok(fs.existsSync(path.join(installDir, "pkg/src/a.ts")));
});

test("rejects a package path that escapes the install root (#773)", () => {
  const root = tempTree();
  const repo = path.join(root, "repo");
  const installDir = path.join(root, "install");
  const victim = path.join(installDir, "keep/victim.txt");
  fs.mkdirSync(path.dirname(victim), { recursive: true });
  fs.writeFileSync(victim, "do not delete\n");
  fs.mkdirSync(path.join(repo, "pkg"), { recursive: true });

  for (const rel of ["..", "/etc", ""]) {
    const result = runPackageInstaller(repo, installDir, rel);
    assert.notEqual(result.status, 0, `REL '${rel}' was accepted`);
    assert.match(result.stderr, /refusing REL/);
    assert.ok(fs.existsSync(victim), `REL '${rel}' pruned outside the package`);
  }
});

test("leaves node_modules alone; the mirror owns that tree (#773)", () => {
  const root = tempTree();
  const repo = path.join(root, "repo");
  const installDir = path.join(root, "install");
  fs.mkdirSync(path.join(repo, "pkg/src"), { recursive: true });
  fs.writeFileSync(path.join(repo, "pkg/src/a.ts"), "export const a = 1;\n");
  fs.mkdirSync(path.join(installDir, "pkg/src"), { recursive: true });
  fs.writeFileSync(
    path.join(installDir, "pkg/src/a.ts"),
    "export const a = 1;\n",
  );
  const dep = path.join(installDir, "pkg/node_modules/ink/index.js");
  fs.mkdirSync(path.dirname(dep), { recursive: true });
  fs.writeFileSync(dep, "module.exports = {};\n");

  const result = runPackageInstaller(repo, installDir, "pkg");

  assert.equal(result.status, 0, result.stderr);
  // install-ts-deps.sh re-mirrors this tree on every install, but the package
  // installer must not be the thing that empties it: an install that stops
  // between the two steps would leave the destination unimportable.
  assert.ok(fs.existsSync(dep), "the package installer deleted node_modules");
  assert.doesNotMatch(result.stdout, /pruned stale pkg\/node_modules\//);
});

test("a leftover it cannot remove warns but does not fail the install (#773)", () => {
  const root = tempTree();
  const repo = path.join(root, "repo");
  const installDir = path.join(root, "install");
  fs.mkdirSync(path.join(repo, "pkg/src"), { recursive: true });
  fs.writeFileSync(path.join(repo, "pkg/src/a.ts"), "export const a = 1;\n");
  fs.mkdirSync(path.join(installDir, "pkg/src"), { recursive: true });
  fs.writeFileSync(path.join(installDir, "pkg-free.txt"), "ignored\n");
  fs.writeFileSync(
    path.join(installDir, "pkg/src/a.ts"),
    "export const a = 1;\n",
  );
  fs.writeFileSync(path.join(installDir, "pkg/stale.ts"), "export {};\n");
  const lockedDir = path.join(installDir, "pkg/locked");
  fs.mkdirSync(lockedDir, { recursive: true });
  fs.writeFileSync(path.join(lockedDir, "stuck.ts"), "export {};\n");
  fs.chmodSync(lockedDir, 0o500);

  try {
    const result = runPackageInstaller(repo, installDir, "pkg");
    // Aborting here would fail the whole install over a file master never
    // touched either — the operator gets a warning and the previous tree.
    assert.equal(result.status, 0, result.stderr);
    assert.match(result.stderr, /could not remove pkg\/locked\/stuck\.ts/);
    // Only the installer's own warning, not `rm`'s raw noise: the message is
    // what tells the operator which file to fix.
    assert.doesNotMatch(result.stderr, /^rm: cannot remove/m);
    assert.match(
      result.stdout,
      /^✓ pkg → \S+ \(pruned 1 stale file\(s\), 1 could not be removed\)$/m,
      result.stdout,
    );
    assert.ok(!fs.existsSync(path.join(installDir, "pkg/stale.ts")));
    assert.ok(
      fs.existsSync(path.join(lockedDir, "stuck.ts")),
      "the stuck file is expected to remain",
    );
  } finally {
    fs.chmodSync(lockedDir, 0o755);
  }
});

test("the emptied-directory pass leaves node_modules alone (#773)", () => {
  const root = tempTree();
  const repo = path.join(root, "repo");
  const installDir = path.join(root, "install");
  fs.mkdirSync(path.join(repo, "pkg/src"), { recursive: true });
  fs.writeFileSync(path.join(repo, "pkg/src/a.ts"), "export const a = 1;\n");
  const emptyInDeps = path.join(installDir, "pkg/node_modules/dep/empty-dir");
  fs.mkdirSync(emptyInDeps, { recursive: true });
  fs.mkdirSync(path.join(installDir, "pkg/retired"), { recursive: true });
  fs.writeFileSync(
    path.join(installDir, "pkg/retired/gone.ts"),
    "export {};\n",
  );

  const result = runPackageInstaller(repo, installDir, "pkg");

  assert.equal(result.status, 0, result.stderr);
  // The prune must not reach into the dependency trees at all — not even to
  // tidy empty directories there; the mirror owns that side.
  assert.ok(
    fs.existsSync(emptyInDeps),
    "the cleanup deleted a directory inside node_modules",
  );
  // ...while a directory it emptied itself is gone.
  assert.ok(!fs.existsSync(path.join(installDir, "pkg/retired")));
});

test("an interrupt mid-prune stops the script instead of eating sources (#773)", () => {
  const root = tempTree();
  const repo = path.join(root, "repo");
  const installDir = path.join(root, "install");
  fs.mkdirSync(path.join(repo, "pkg/src"), { recursive: true });
  fs.writeFileSync(path.join(repo, "pkg/src/a.ts"), "export const a = 1;\n");
  fs.mkdirSync(path.join(installDir, "pkg/src"), { recursive: true });
  fs.writeFileSync(
    path.join(installDir, "pkg/src/a.ts"),
    "export const a = 1;\n",
  );
  for (let i = 0; i < 4000; i += 1) {
    fs.writeFileSync(
      path.join(installDir, `pkg/leftover-${i}.ts`),
      "export {};\n",
    );
  }

  const child = spawn(
    "bash",
    [
      path.join(REAL_ROOT, "scripts/install-workspace-pkg.sh"),
      repo,
      installDir,
      "pkg",
    ],
    { stdio: ["ignore", "pipe", "ignore"] },
  );

  return new Promise((resolve, reject) => {
    let signalled = false;
    child.stdout.setEncoding("utf8");
    // Anchor the signal on the prune actually starting, not on a stopwatch:
    // the assertion below is meaningless if the run finished first.
    child.stdout.on("data", (chunk) => {
      if (signalled || !chunk.includes("pruned stale")) return;
      signalled = true;
      child.kill("SIGTERM");
    });
    child.on("exit", (code, signal) => {
      try {
        assert.ok(signalled, "the run finished before the prune started");
        // The exact regression: a handler that cleans up and returns resumes
        // the loop with no manifest, deletes the install set, and exits 0.
        assert.equal(
          code,
          130,
          `expected an interrupt exit, got ${code}/${signal}`,
        );
        assert.ok(
          fs.existsSync(path.join(installDir, "pkg/src/a.ts")),
          "the prune deleted an install-set file after the interrupt",
        );
        resolve();
      } catch (error) {
        reject(error);
      }
    });
  });
});

test("an unreadable subtree is reported, not read as nothing to prune (#773)", () => {
  const root = tempTree();
  const repo = path.join(root, "repo");
  const installDir = path.join(root, "install");
  fs.mkdirSync(path.join(repo, "pkg/src"), { recursive: true });
  fs.writeFileSync(path.join(repo, "pkg/src/a.ts"), "export const a = 1;\n");
  fs.mkdirSync(path.join(installDir, "pkg/src"), { recursive: true });
  fs.writeFileSync(
    path.join(installDir, "pkg/src/a.ts"),
    "export const a = 1;\n",
  );
  const hidden = path.join(installDir, "pkg/hidden");
  fs.mkdirSync(hidden, { recursive: true });
  fs.writeFileSync(path.join(hidden, "stale.ts"), "export {};\n");
  fs.chmodSync(hidden, 0o000);

  try {
    const result = runPackageInstaller(repo, installDir, "pkg");
    assert.equal(result.status, 0, result.stderr);
    assert.match(result.stderr, /could not enumerate all of/);
    // A tree it could not read must not be summarised as "nothing to remove":
    // that would send the operator chasing ownership of a file that never
    // failed to be removed.
    assert.match(result.stdout, /some paths unreadable/m, result.stdout);
    assert.doesNotMatch(result.stdout, /could not be removed/);
    assert.ok(fs.existsSync(path.join(installDir, "pkg/src/a.ts")));
  } finally {
    fs.chmodSync(hidden, 0o755);
  }
});

test("cannot clear dist is warned about instead of aborting (#773)", () => {
  const root = tempTree();
  const repo = path.join(root, "repo");
  const installDir = path.join(root, "install");
  fs.mkdirSync(path.join(repo, "pkg/src"), { recursive: true });
  fs.writeFileSync(path.join(repo, "pkg/src/a.ts"), "export const a = 1;\n");
  const stuck = path.join(installDir, "pkg/dist/sub");
  fs.mkdirSync(stuck, { recursive: true });
  fs.writeFileSync(path.join(stuck, "kervan.mjs"), "// old\n");
  fs.chmodSync(stuck, 0o500);

  try {
    const result = runPackageInstaller(repo, installDir, "pkg");
    // Failing the whole install over a directory it cannot clear would be the
    // same class of regression round 3 fixed for single files.
    assert.equal(result.status, 0, result.stderr);
    assert.match(result.stderr, /could not clear/);
    assert.ok(fs.existsSync(path.join(stuck, "kervan.mjs")));
    // The rest of the package still installs.
    assert.ok(fs.existsSync(path.join(installDir, "pkg/src/a.ts")));
  } finally {
    fs.chmodSync(stuck, 0o755);
  }
});

test("a newline in a leftover name cannot delete outside the package (#773)", () => {
  const root = tempTree();
  const repo = path.join(root, "repo");
  const installDir = path.join(root, "install");
  const cwd = path.join(root, "cwd");
  fs.mkdirSync(path.join(repo, "pkg/src"), { recursive: true });
  fs.writeFileSync(path.join(repo, "pkg/src/a.ts"), "export const a = 1;\n");
  fs.mkdirSync(path.join(installDir, "pkg/cli"), { recursive: true });
  fs.writeFileSync(path.join(installDir, "pkg/cli/a\nb.ts"), "export {};\n");
  fs.mkdirSync(cwd, { recursive: true });
  fs.writeFileSync(path.join(cwd, "b.ts"), "innocent\n");

  const result = spawnSync(
    "bash",
    [
      path.join(REAL_ROOT, "scripts/install-workspace-pkg.sh"),
      repo,
      installDir,
      "pkg",
    ],
    { cwd, encoding: "utf8" },
  );

  assert.equal(result.status, 0, result.stderr);
  // A line-split listing loses the `$DST/` prefix on the fragment and `rm`
  // resolves it against the cwd — deleting a file outside the package.
  const outside = path.join(cwd, "b.ts");
  assert.ok(
    fs.existsSync(outside),
    "a file outside the package was deleted from the installer's cwd",
  );
  assert.equal(fs.readFileSync(outside, "utf8"), "innocent\n");
  assert.ok(
    !fs.existsSync(path.join(installDir, "pkg/cli/a\nb.ts")),
    "the leftover with a newline in its name was not pruned",
  );
});

/** Plants files an older install left behind, plus an optional retired gateway. */
function plantStale(fixture, rels, { retired = null, neighbour = null } = {}) {
  for (const rel of rels) {
    const abs = path.join(fixture.installDir, rel);
    fs.mkdirSync(path.dirname(abs), { recursive: true });
    fs.writeFileSync(abs, "stale\n");
  }
  if (retired) {
    const dir = path.join(fixture.installDir, `gateways/${retired}`);
    fs.mkdirSync(dir, { recursive: true });
    fs.writeFileSync(
      path.join(dir, "package.json"),
      `${JSON.stringify({ name: "kervan-old", version: "0.0.0" })}\n`,
    );
    fs.writeFileSync(path.join(dir, "src.ts"), "export {};\n");
  }
  if (neighbour) {
    const dir = path.join(fixture.installDir, `gateways/${neighbour}`);
    fs.mkdirSync(dir, { recursive: true });
    fs.writeFileSync(
      path.join(dir, "package.json"),
      `${JSON.stringify({ name: "operator-custom", version: "0.0.0" })}\n`,
    );
  }
}

test("--dry-run lists every stale file it would prune and removes none (#778)", () => {
  const fixture = makeFixture();
  const stale = ["ts-ipc/gateway/orphan.ts", "gateways/web/public/orphan.js"];
  plantStale(fixture, stale, { retired: "retired" });

  const result = runInstaller(fixture, { args: ["--dry-run"] });

  for (const rel of stale) {
    assert.ok(
      fs.existsSync(path.join(fixture.installDir, rel)),
      `${rel} was deleted by a dry run`,
    );
    assert.match(
      result.stdout,
      new RegExp(`^ {2}pruned stale ${escapeRegExp(rel)} \\(dry run\\)$`, "m"),
      `${rel} was not listed as a dry-run prune:\n${result.stdout}`,
    );
  }
  assert.ok(
    fs.existsSync(path.join(fixture.installDir, "gateways/retired")),
    "a dry run deleted a retired gateway",
  );
  assert.match(
    result.stdout,
    /^ {2}pruned stale gateways\/retired \(dry run\)$/m,
  );
  assert.match(result.stdout, /Prune totals \(dry run\): 2 stale file\(s\)/);
  assert.match(result.stdout, /1 retired gateway\(s\) would be removed/);
});

test("--no-prune reports the would-be count and keeps every stale file (#778)", () => {
  const fixture = makeFixture();
  const stale = ["ts-ipc/oldA.ts", "ts-ipc/oldB.ts", "gateways/web/old.ts"];
  plantStale(fixture, stale, { retired: "retired" });

  const result = runInstaller(fixture, { args: ["--no-prune"] });

  for (const rel of [...stale, "gateways/retired/package.json"]) {
    assert.ok(
      fs.existsSync(path.join(fixture.installDir, rel)),
      `${rel} was changed by --no-prune`,
    );
  }
  // A census, not a listing: no per-file removal lines at all.
  assert.doesNotMatch(result.stdout, /^ {2}pruned stale /m);
  assert.match(
    result.stdout,
    /^✓ ts-ipc → \S+ \(skipped 2 stale file\(s\)\)$/m,
  );
  assert.match(
    result.stdout,
    /^✓ gateways\/web → \S+ \(skipped 1 stale file\(s\)\)$/m,
  );
  assert.match(
    result.stdout,
    /Prune totals \(no prune\): 3 stale file\(s\) skipped/,
  );
  assert.match(result.stdout, /1 retired gateway\(s\) skipped/);
});

test("prunes a retired kervan-* gateway but spares a non-kervan neighbour (#778)", () => {
  const fixture = makeFixture();
  plantStale(fixture, [], { retired: "retired", neighbour: "custom" });

  const result = runInstaller(fixture);

  assert.ok(
    !fs.existsSync(path.join(fixture.installDir, "gateways/retired")),
    "the retired gateway survived the prune",
  );
  assert.ok(
    fs.existsSync(
      path.join(fixture.installDir, "gateways/custom/package.json"),
    ),
    "a non-kervan gateway was deleted",
  );
  assert.match(result.stdout, /^ {2}pruned stale gateways\/retired$/m);
  assert.doesNotMatch(result.stdout, /pruned stale gateways\/custom/);
  assert.match(
    result.stdout,
    /Prune totals: 0 stale file\(s\) removed, 1 retired gateway\(s\) removed/,
  );
});

test("the final banner carries prune totals after Installation complete! (#778)", () => {
  const fixture = makeFixture();
  plantStale(fixture, ["ts-ipc/a.ts", "ts-ipc/b.ts", "gateways/web/c.ts"], {
    retired: "retired",
  });

  const result = runInstaller(fixture);
  const banner = result.stdout.slice(
    result.stdout.indexOf("Installation complete!"),
  );

  assert.match(banner, /Installation complete!/);
  assert.match(
    banner,
    /Prune totals: 3 stale file\(s\) removed, 1 retired gateway\(s\) removed, 0 could not be removed, 0 unreadable/,
    `the banner did not carry the totals:\n${banner}`,
  );
});

test("rejects an unknown flag with a usage line (#778)", () => {
  const fixture = makeFixture();
  const result = runInstaller(fixture, {
    args: ["--bogus"],
    expectFailure: true,
  });

  assert.match(result.stderr, /usage: install\.sh/);
  assert.ok(
    !fs.existsSync(path.join(fixture.installDir, "bin/kervan-core")),
    "the installer kept running after an unknown flag",
  );
});

test("still accepts the legacy --force-deps flag (#778)", () => {
  const fixture = makeFixture();
  runInstaller(fixture, { args: ["--force-deps"] });
  assert.ok(fs.existsSync(path.join(fixture.binDir, "kervan")));
});
