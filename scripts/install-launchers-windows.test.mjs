// Hermetic Windows installer tests — `node --test scripts/install-launchers-windows.test.mjs`
//
// Runs the real install.ps1 against a throwaway fixture repo with the Rust
// build skipped and an isolated KERVAN_HOME/KERVAN_BIN_DIR — no cargo build,
// no npm ci, no service contact, no UAC, no real ~/.kervan (#930). It pins the
// Unix-parity contract the installer must hold: the destination is a
// self-contained mini workspace (sources, nested dependency trees, bundle,
// junctions pointing INTO the destination), the launchers reference only the
// destination, stale files are pruned, the dependency mirror refreshes on
// lockfile drift, and a tree that cannot resolve its imports fails loudly at
// install time.
//
// Windows-only: the installer under test is PowerShell and its prereq check
// demands cargo on PATH. Everywhere else the file reports a skip with the
// reason (#826).

import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { after, describe, test } from "node:test";

const REAL_ROOT = path.resolve(import.meta.dirname, "..");

const tmpDirs = [];
after(() => {
  for (const dir of tmpDirs) fs.rmSync(dir, { recursive: true, force: true });
});

function makeScratch() {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "kervan-win-inst-"));
  tmpDirs.push(dir);
  return dir;
}

const prerequisites = ["cargo", "npm"]
  .map((cmd) => {
    const where =
      process.platform === "win32"
        ? spawnSync("where.exe", [cmd], { encoding: "utf8" })
        : spawnSync("which", [cmd], { encoding: "utf8" });
    return { cmd, found: where.status === 0 };
  })
  .filter((p) => !p.found);
const SKIP =
  process.platform !== "win32"
    ? "installer under test is PowerShell (Windows)"
    : prerequisites.length > 0
      ? `missing on PATH: ${prerequisites.map((p) => p.cmd).join(", ")}`
      : null;
const winTest = (name, fn) => test(name, SKIP ? { skip: SKIP } : {}, fn);

// The stub npm rides first on PATH and intercepts exactly one thing: `npm ci`
// (the fixture's fake lockfile cannot survive a real one, and the suite must
// never touch the registry). Like a REAL npm ci it deletes `<cwd>/node_modules`
// first — so if the seeded-stamp hermeticity ever regresses and the installer
// invokes ci against the fixture repo, the mirror loses its source and the
// import probe fails loudly instead of the regression passing silently
// (#931 round-2 review). Everything else — notably the installer's
// `npm run build -w kervan-ipc` bundle step — delegates to the REAL npm via
// its CLI JS next to the current node, so the fixture still exercises the
// genuine build path.
function stubNpm(stubsDir) {
  fs.mkdirSync(stubsDir, { recursive: true });
  const npmCli = path.join(
    path.dirname(process.execPath),
    "node_modules",
    "npm",
    "bin",
    "npm-cli.js",
  );
  fs.writeFileSync(
    path.join(stubsDir, "npm.cmd"),
    [
      "@echo off",
      'if /i not "%~1"=="ci" goto delegate',
      'if exist "%CD%\\node_modules" rmdir /s /q "%CD%\\node_modules"',
      "exit /b 0",
      ":delegate",
      `node "${npmCli}" %*`,
      "",
    ].join("\r\n"),
  );
}

/** The minimal workspace source tree the fixture repo deploys. */
function writeWorkspace(repo, { withNestedReact = true } = {}) {
  const j = (p) => path.join(repo, p);
  const write = (p, content) => {
    fs.mkdirSync(path.dirname(j(p)), { recursive: true });
    fs.writeFileSync(j(p), content);
  };

  write(
    "package.json",
    JSON.stringify({
      name: "kervan-fixture",
      private: true,
      type: "module",
      workspaces: ["ts-ipc", "gateways/*"],
    }),
  );
  write(
    "package-lock.json",
    JSON.stringify({
      name: "kervan-fixture",
      lockfileVersion: 3,
      packages: {},
    }),
  );
  write("tsconfig.base.json", "{}");
  // Seed the installer's dependency stamp so the repo-side `npm ci` is
  // skipped: the fixture's fake lockfile cannot survive a real npm ci. The
  // destination mirror has its own lockfile comparison and does not consult
  // this stamp — the drift test below updates it the same way a real install
  // would.
  write(
    "node_modules/.kervan-deps-stamp",
    `${createHash("sha256")
      .update(fs.readFileSync(j("package-lock.json")))
      .digest("hex")
      .toUpperCase()}\r\n`,
  );

  // Pre-populate the repo's hoisted tree so the installer skips npm ci; the
  // pdf-parse stub also satisfies the CLI entry's bare dynamic import.
  write("node_modules/.bin/tsx.cmd", "@echo off\r\necho tsx-stub %*\r\n");
  write(
    "node_modules/pdf-parse/package.json",
    '{"name":"pdf-parse","version":"1.0.0"}',
  );
  write("node_modules/pdf-parse/index.js", "module.exports = () => 'pdf';");
  write(
    "node_modules/left-pad/package.json",
    '{"name":"left-pad","version":"1.0.0"}',
  );

  write(
    "ts-ipc/package.json",
    JSON.stringify({
      name: "kervan-ipc",
      type: "module",
      scripts: { build: "node make-bundle.cjs" },
    }),
  );
  // .cjs on purpose: the workspace is `type: module`, so a .js file could not
  // use require.
  write(
    "ts-ipc/make-bundle.cjs",
    [
      "const fs = require('fs');",
      "fs.mkdirSync('dist', { recursive: true });",
      "fs.writeFileSync('dist/kervan.mjs', \"console.log('ok-dest-bundle');\");",
    ].join("\n"),
  );
  write("ts-ipc/tsconfig.json", "{}");
  write(
    "ts-ipc/cli.ts",
    'const mod = await import("pdf-parse");\nexport {};\n',
  );
  write("ts-ipc/cli/old-module.ts", "export {};\n");
  write("ts-ipc/tui/index.tsx", 'import react from "react";\nexport {};\n');
  write("ts-ipc/dist/placeholder.mjs", "// replaced by make-bundle.js\n");
  if (withNestedReact) {
    write(
      "ts-ipc/node_modules/react/package.json",
      '{"name":"react","version":"19.0.0"}',
    );
    write("ts-ipc/node_modules/react/index.js", "module.exports = {};");
  }

  write("gateways/web/package.json", '{"name":"kervan-web","type":"module"}');
  write("gateways/web/src/server.ts", "export {};\n");
  write("gateways/web/public/index.html", "<html>fixture ui</html>");
  write("gateways/web/public/app.js", "// fixture app\n");

  write(
    "gateways/telegram/package.json",
    '{"name":"kervan-telegram","type":"module"}',
  );
  write("gateways/telegram/src/gateway.ts", "export {};\n");

  write(
    "gateways/feishu/package.json",
    '{"name":"kervan-feishu","type":"module"}',
  );
  write("gateways/feishu/src/gateway.ts", "export {};\n");

  write(
    "gateways/whatsapp/package.json",
    '{"name":"kervan-whatsapp","type":"module"}',
  );
  write("gateways/whatsapp/src/gateway.ts", "export {};\n");
  write(
    "gateways/whatsapp/scripts/apply-crypto-patch.cjs",
    // Proves the patch ran from the COPIED tree: __dirname inside the
    // destination resolves to <home>/gateways/whatsapp/scripts.
    "require('fs').writeFileSync(" +
      "require('path').join(__dirname, '..', '..', '..', 'patch-applied.txt'), 'yes');\n",
  );
  write("gateways/whatsapp/patches/baileys.patch", "fixture patch\n");

  write("docs/USAGE-fixture.md", "# fixture doc\n");
  write("kervan-core/tests/fixtures/fixture.json", '{"fixture": true}');
}

/** Builds repo/ + home/ + bin/ with the real installer and helpers copied in. */
function makeFixture() {
  const root = makeScratch();
  const repo = path.join(root, "repo");
  const home = path.join(root, "home");
  const bin = path.join(root, "bin");
  for (const dir of [repo, home, bin]) fs.mkdirSync(dir, { recursive: true });

  fs.copyFileSync(
    path.join(REAL_ROOT, "install.ps1"),
    path.join(repo, "install.ps1"),
  );
  fs.mkdirSync(path.join(repo, "deploy", "windows"), { recursive: true });
  for (const psHelper of ["install-common.ps1", "scheduled-task.ps1"]) {
    fs.copyFileSync(
      path.join(REAL_ROOT, "deploy", "windows", psHelper),
      path.join(repo, "deploy", "windows", psHelper),
    );
  }
  fs.mkdirSync(path.join(repo, "scripts"), { recursive: true });
  for (const helper of [
    "install-workspace-pkg.mjs",
    "install-ts-deps.mjs",
    "check-installed-imports.mjs",
    "install-prune.mjs",
  ]) {
    fs.copyFileSync(
      path.join(REAL_ROOT, "scripts", helper),
      path.join(repo, "scripts", helper),
    );
  }
  stubNpm(path.join(root, "stubs"));

  writeWorkspace(repo);

  // Fake release binaries: copies of node.exe are executable, so the bundled
  // skills step runs and fails loudly-but-fatally-free (`skills` is not a
  // module), which the installer treats as warn-and-continue.
  for (const exe of ["kervan-core.exe", "kervan-team.exe"]) {
    fs.mkdirSync(path.join(repo, "kervan-core", "target", "release"), {
      recursive: true,
    });
    fs.copyFileSync(
      process.execPath,
      path.join(repo, "kervan-core", "target", "release", exe),
    );
  }
  return { root, repo, home, bin, stubs: path.join(root, "stubs") };
}

function fixtureEnv(fixture) {
  // The stub-npm dir rides FIRST on PATH: if the seeded-stamp hermeticity
  // ever regressed and the installer tried a real npm ci, it would hit the
  // stub (exit 0, no network) and then fail loudly at the import probe
  // instead of reaching out to the registry.
  const env = {
    ...process.env,
    PATH: `${fixture.stubs};${process.env.PATH}`,
  };
  delete env.KERVAN_INSTALL_SELF_ELEVATED;
  delete env.KERVAN_INSTALL_DRY_RUN;
  delete env.KERVAN_INSTALL_NO_PRUNE;
  delete env.KERVAN_PRUNE_COUNTS_FILE;
  return {
    ...env,
    KERVAN_HOME: fixture.home,
    KERVAN_BIN_DIR: fixture.bin,
  };
}

function runInstaller(fixture, args = ["-SkipBuild", "-NoPath"]) {
  return spawnSync(
    "powershell.exe",
    [
      "-NoProfile",
      "-ExecutionPolicy",
      "Bypass",
      "-File",
      path.join(fixture.repo, "install.ps1"),
      ...args,
    ],
    {
      cwd: fixture.root,
      env: fixtureEnv(fixture),
      encoding: "utf8",
      timeout: 180_000,
    },
  );
}

function readLauncher(fixture, name) {
  return fs.readFileSync(path.join(fixture.bin, `${name}.cmd`), "utf8");
}

/**
 * Execute kervan-web.cmd with a stub `tsx.cmd` that echoes the root variables
 * the launcher handed it — a text search cannot prove the default is wired
 * (#941 round-2).
 */
function runWebLauncher(fixture, overrides = {}) {
  fs.writeFileSync(
    path.join(fixture.home, "node_modules", ".bin", "tsx.cmd"),
    [
      "@echo off",
      "echo DEFAULT=%KERVAN_WEB_DEFAULT_ROOTS%",
      "echo ALLOWED=%KERVAN_WEB_ALLOWED_ROOTS%",
      "",
    ].join("\r\n"),
  );
  const env = { ...fixtureEnv(fixture) };
  delete env.KERVAN_WEB_DEFAULT_ROOTS;
  delete env.KERVAN_WEB_ALLOWED_ROOTS;
  const run = spawnSync(path.join(fixture.bin, "kervan-web.cmd"), {
    cwd: fixture.root,
    env: { ...env, ...overrides },
    encoding: "utf8",
    shell: true,
    timeout: 60_000,
  });
  assert.equal(run.status, 0, `launcher failed:\n${run.stdout}\n${run.stderr}`);
  return Object.fromEntries(
    run.stdout
      .trim()
      .split(/\r?\n/)
      .map((line) => line.split("=")),
  );
}

describe("install.ps1 self-contained destination (#930)", () => {
  const fixture = makeFixture();

  winTest("first install deploys the self-contained tree", () => {
    const run = runInstaller(fixture);
    assert.equal(
      run.status,
      0,
      `installer failed:\n${run.stdout}\n${run.stderr}`,
    );

    // Destination mini-workspace layout.
    for (const rel of [
      "package.json",
      "package-lock.json",
      "tsconfig.base.json",
      "ts-ipc/dist/kervan.mjs",
      "ts-ipc/cli.ts",
      "ts-ipc/cli/old-module.ts",
      "ts-ipc/package.json",
      "ts-ipc/node_modules/react/package.json",
      "gateways/web/src/server.ts",
      "gateways/web/public/index.html",
      "gateways/web/public/app.js",
      "gateways/telegram/src/gateway.ts",
      "gateways/feishu/src/gateway.ts",
      "gateways/whatsapp/src/gateway.ts",
      "gateways/whatsapp/patches/baileys.patch",
      "docs/USAGE-fixture.md",
      "fixtures/fixture.json",
      "patch-applied.txt",
    ]) {
      assert.ok(
        fs.existsSync(path.join(fixture.home, rel)),
        `missing in destination: ${rel}`,
      );
    }

    // The npm workspace links are junctions INTO THE DESTINATION, never the
    // clone — a copy of npm's absolute junctions would keep the install
    // clone-bound.
    for (const [link, target] of [
      ["kervan-ipc", path.join(fixture.home, "ts-ipc")],
      ["kervan-web", path.join(fixture.home, "gateways", "web")],
    ]) {
      const linkPath = path.join(fixture.home, "node_modules", link);
      assert.ok(
        fs.lstatSync(linkPath).isSymbolicLink(),
        `${link} is not a link`,
      );
      assert.equal(
        fs.realpathSync(linkPath).toLowerCase(),
        fs.realpathSync(target).toLowerCase(),
        `${link} must resolve into the destination`,
      );
    }

    // Every entry the launchers will run resolved its imports at install time.
    assert.match(run.stdout, /✓ 6 entries resolve/);
    // The WhatsApp crypto patch ran from the copied tree.
    assert.ok(fs.existsSync(path.join(fixture.home, "patch-applied.txt")));
  });

  winTest(
    "launchers reference the destination, never the clone — and run",
    () => {
      const repoLower = fixture.repo.toLowerCase();
      for (const name of [
        "kervan",
        "kervan-tui",
        "kervan-web",
        "kervan-telegram",
        "kervan-feishu",
        "kervan-whatsapp",
      ]) {
        const body = readLauncher(fixture, name);
        assert.ok(
          body.includes("%KERVAN_HOME%"),
          `${name}.cmd must use %KERVAN_HOME%`,
        );
        assert.ok(
          !body.toLowerCase().includes(repoLower),
          `${name}.cmd must not embed the clone path:\n${body}`,
        );
      }
      assert.ok(
        readLauncher(fixture, "kervan-web").includes(
          "KERVAN_WEB_DEFAULT_ROOTS",
        ),
        "kervan-web.cmd must pin KERVAN_WEB_DEFAULT_ROOTS (#936)",
      );
      // The CLI launcher prefers the destination bundle and that bundle runs.
      const run = spawnSync(path.join(fixture.bin, "kervan.cmd"), {
        cwd: fixture.root,
        env: fixtureEnv(fixture),
        encoding: "utf8",
        timeout: 60_000,
        shell: true,
      });
      assert.equal(
        run.status,
        0,
        `kervan.cmd failed:\n${run.stdout}\n${run.stderr}`,
      );
      assert.ok(run.stdout.includes("ok-dest-bundle"), run.stdout);
    },
  );

  winTest(
    "kervan-web pins the user profile as its root default, but honors overrides (#936, #941)",
    () => {
      // A fresh fixture keeps the stub tsx.cmd from changing the shared fixture
      // the self-containment test below relies on.
      const fresh = makeFixture();
      const install = runInstaller(fresh);
      assert.equal(install.status, 0, install.stderr);
      const profile = path.join(fresh.root, "stub-userprofile");
      assert.deepEqual(runWebLauncher(fresh, { USERPROFILE: profile }), {
        DEFAULT: profile,
        ALLOWED: "",
      });
      assert.equal(
        runWebLauncher(fresh, {
          USERPROFILE: profile,
          KERVAN_WEB_DEFAULT_ROOTS: "C:\\operator\\roots",
        }).DEFAULT,
        "C:\\operator\\roots",
        "a preset KERVAN_WEB_DEFAULT_ROOTS must survive the launcher",
      );
      assert.deepEqual(
        runWebLauncher(fresh, {
          USERPROFILE: profile,
          KERVAN_WEB_ALLOWED_ROOTS: "C:\\explicit\\project",
        }),
        { DEFAULT: profile, ALLOWED: "C:\\explicit\\project" },
        "the launcher must not overwrite KERVAN_WEB_ALLOWED_ROOTS",
      );
    },
  );

  winTest("re-run with no changes is idempotent", () => {
    const run = runInstaller(fixture);
    assert.equal(run.status, 0, run.stderr);
    assert.ok(
      !run.stdout.includes("pruned stale"),
      `unexpected prunes:\n${run.stdout}`,
    );
    // A no-drift re-run must never hit the dependency path: this is the
    // assertion that turns a seeded-stamp regression into a loud failure,
    // even though the stub ci deletes the mirror source first (#931 round-2
    // review).
    assert.ok(
      !run.stdout.includes("reinstalling workspace dependencies"),
      `unexpected dependency reinstall:\n${run.stdout}`,
    );
    assert.ok(run.stdout.includes("✓ 6 entries resolve"));
  });

  winTest("a file deleted upstream is pruned from the destination", () => {
    // Plant a leftover the repo never shipped, then reinstall.
    const stale = path.join(fixture.home, "gateways", "web", "src", "stale.ts");
    fs.writeFileSync(stale, "export {};\n");
    const run = runInstaller(fixture);
    assert.equal(run.status, 0, run.stderr);
    assert.ok(
      run.stdout.includes("pruned stale gateways/web/src/stale.ts"),
      run.stdout,
    );
    assert.ok(!fs.existsSync(stale), "stale file survived the prune");
    // And the shipped files survived.
    assert.ok(
      fs.existsSync(
        path.join(fixture.home, "gateways", "web", "src", "server.ts"),
      ),
    );
  });

  winTest("lockfile drift refreshes the hoisted mirror", () => {
    // Sentinel inside the destination tree must vanish when the mirror
    // rebuilds; the destination lockfile must follow the repo's. The repo
    // stamp is re-seeded too — a real install would refresh it, and the
    // destination mirror compares lockfiles independently of that stamp.
    fs.writeFileSync(
      path.join(fixture.home, "node_modules", "sentinel.txt"),
      "stale",
    );
    const lockPath = path.join(fixture.repo, "package-lock.json");
    const lock = JSON.parse(fs.readFileSync(lockPath, "utf8"));
    lock.name = "kervan-fixture-drifted";
    fs.writeFileSync(lockPath, JSON.stringify(lock));
    fs.writeFileSync(
      path.join(fixture.repo, "node_modules", ".kervan-deps-stamp"),
      `${createHash("sha256")
        .update(fs.readFileSync(lockPath))
        .digest("hex")
        .toUpperCase()}\r\n`,
    );
    const run = runInstaller(fixture);
    assert.equal(run.status, 0, run.stderr);
    assert.ok(
      !fs.existsSync(path.join(fixture.home, "node_modules", "sentinel.txt")),
    );
    const destLock = JSON.parse(
      fs.readFileSync(path.join(fixture.home, "package-lock.json"), "utf8"),
    );
    assert.equal(destLock.name, "kervan-fixture-drifted");
    assert.ok(run.stdout.includes("✓ 6 entries resolve"));
  });

  winTest("an unresolvable import fails the install loudly", () => {
    // Fresh fixture whose repo nested react tree is absent: the TUI entry
    // imports react, only the nested tree provides it, so the probe must
    // fail the install instead of shipping a broken kervan-tui.
    const broken = makeFixture();
    fs.rmSync(path.join(broken.repo, "ts-ipc", "node_modules"), {
      recursive: true,
      force: true,
    });
    const run = runInstaller(broken);
    assert.notEqual(run.status, 0, "install must fail on unresolvable imports");
    assert.match(run.stdout + run.stderr, /cannot resolve 'react'/);
    assert.match(run.stdout + run.stderr, /ERR_MODULE_NOT_FOUND/);
  });

  winTest("the operator's home directory is never touched", () => {
    const run = runInstaller(fixture);
    assert.equal(run.status, 0, run.stderr);
    const realHome = path.join(os.homedir(), ".kervan");
    // The fixture cannot prove a negative about the real machine's existing
    // install; what it CAN prove is that the installer's destination stayed
    // inside the isolated KERVAN_HOME for every artifact it just wrote.
    const launched = readLauncher(fixture, "kervan");
    assert.ok(
      !launched.includes(realHome),
      "launcher must not reference the real home",
    );
  });

  winTest(
    "the destination runs with the repo gone — the whole point (#930)",
    () => {
      // The definitive proof of self-containment: hide the clone and run the
      // installed commands. Everything the launchers need — the bundle, the
      // mirrored dependencies, the junctions — lives in the destination.
      const held = `${fixture.repo}-held`;
      fs.renameSync(fixture.repo, held);
      try {
        assert.ok(!fs.existsSync(fixture.repo), "clone did not go away");
        const run = spawnSync(path.join(fixture.bin, "kervan.cmd"), {
          cwd: fixture.root,
          env: fixtureEnv(fixture),
          encoding: "utf8",
          timeout: 60_000,
          shell: true,
        });
        assert.equal(
          run.status,
          0,
          `dest CLI failed without the repo:\n${run.stdout}\n${run.stderr}`,
        );
        assert.ok(run.stdout.includes("ok-dest-bundle"), run.stdout);
        // A gateway launcher exercises the other branch too: %KERVAN_HOME%'s
        // mirrored tsx.cmd resolving and executing with the clone hidden.
        // (The fixture tsx shim just echoes its args — the real gateways
        // need dependency trees no fixture ships — but the chain
        // launcher -> mirrored shim is exactly what self-containment is
        // about.)
        const web = spawnSync(path.join(fixture.bin, "kervan-web.cmd"), {
          cwd: fixture.root,
          env: fixtureEnv(fixture),
          encoding: "utf8",
          timeout: 60_000,
          shell: true,
        });
        assert.equal(
          web.status,
          0,
          `dest gateway launcher failed without the repo:\n${web.stdout}\n${web.stderr}`,
        );
        assert.ok(web.stdout.includes("tsx-stub"), web.stdout);
      } finally {
        fs.renameSync(held, fixture.repo);
      }
      assert.ok(fs.existsSync(fixture.repo), "clone restored");
    },
  );
});
