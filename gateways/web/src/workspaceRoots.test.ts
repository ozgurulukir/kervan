import { test, describe } from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import {
  ALLOWED_ROOTS_ENV,
  DEFAULT_ROOTS_ENV,
  canonicalizePath,
  isAllowedWorkspace,
  isSensitiveWorkspace,
  isWithinRoot,
  kervanStateRootOpt,
  loadAllowedRoots,
  outsideRootsFrameMessage,
  parseAllowedRootsFlag,
  resolveAllowedRoots,
} from "./workspaceRoots.js";

describe("workspace root containment", () => {
  test("isWithinRoot compares path segments, not string prefixes", () => {
    assert.equal(isWithinRoot("/work/project", "/work"), true);
    assert.equal(isWithinRoot("/work", "/work"), true);
    assert.equal(isWithinRoot("/work-evil", "/work"), false);
    assert.equal(isWithinRoot("/home/user", "/work"), false);
  });

  test("canonicalizePath resolves symlinks and fails closed for missing paths", () => {
    const root = fs.mkdtempSync(path.join(os.tmpdir(), "kervan-roots-"));
    const real = path.join(root, "real");
    fs.mkdirSync(real);
    const link = path.join(root, "link");
    fs.symlinkSync(real, link);
    assert.equal(canonicalizePath(link), fs.realpathSync(real));
    assert.equal(canonicalizePath(path.join(root, "missing")), null);
    fs.rmSync(root, { recursive: true, force: true });
  });

  test("a symlinked candidate cannot escape an allowed root", () => {
    const root = fs.mkdtempSync(path.join(os.tmpdir(), "kervan-roots-"));
    const outside = fs.mkdtempSync(path.join(os.tmpdir(), "kervan-outside-"));
    const link = path.join(root, "escape");
    fs.symlinkSync(outside, link);
    const canonicalRoot = canonicalizePath(root)!;
    assert.equal(
      isAllowedWorkspace(canonicalizePath(link)!, [canonicalRoot]),
      false,
    );
    assert.equal(isAllowedWorkspace(canonicalRoot, [canonicalRoot]), true);
    fs.rmSync(root, { recursive: true, force: true });
    fs.rmSync(outside, { recursive: true, force: true });
  });

  test("loadAllowedRoots defaults to the gateway cwd and drops invalid entries", () => {
    const root = fs.mkdtempSync(path.join(os.tmpdir(), "kervan-roots-"));
    const warnings: string[] = [];
    assert.equal(ALLOWED_ROOTS_ENV, "KERVAN_WEB_ALLOWED_ROOTS");
    assert.deepEqual(loadAllowedRoots(undefined, root), [
      fs.realpathSync(root),
    ]);
    assert.deepEqual(loadAllowedRoots("   ", root), [fs.realpathSync(root)]);
    const roots = loadAllowedRoots(
      `${root}, relative/path, ${path.join(root, "missing")}`,
      "/ignored",
      (warning) => warnings.push(warning),
    );
    assert.deepEqual(roots, [fs.realpathSync(root)]);
    assert.equal(warnings.length, 2);
    fs.rmSync(root, { recursive: true, force: true });
  });

  test("resolveAllowedRoots prioritizes CLI flag > env > config > launcher default > cwd (#936)", () => {
    const cliDir = fs.realpathSync(
      fs.mkdtempSync(path.join(os.tmpdir(), "kervan-cli-")),
    );
    const envDir = fs.realpathSync(
      fs.mkdtempSync(path.join(os.tmpdir(), "kervan-env-")),
    );
    const cfgDir = fs.realpathSync(
      fs.mkdtempSync(path.join(os.tmpdir(), "kervan-cfg-")),
    );
    const launcherDir = fs.realpathSync(
      fs.mkdtempSync(path.join(os.tmpdir(), "kervan-lnch-")),
    );
    const cwdDir = fs.realpathSync(
      fs.mkdtempSync(path.join(os.tmpdir(), "kervan-cwd-")),
    );
    try {
      assert.equal(ALLOWED_ROOTS_ENV, "KERVAN_WEB_ALLOWED_ROOTS");
      assert.equal(DEFAULT_ROOTS_ENV, "KERVAN_WEB_DEFAULT_ROOTS");
      assert.equal(
        parseAllowedRootsFlag(["--port", "8080", "--allowed-roots", cliDir]),
        cliDir,
      );
      assert.equal(
        parseAllowedRootsFlag([`--allowed-roots=${cliDir}`]),
        cliDir,
      );
      assert.equal(
        parseAllowedRootsFlag(["--allowed-roots", "--port", "8080"]),
        undefined,
      );
      assert.deepEqual(
        resolveAllowedRoots({
          cliRoots: cliDir,
          envRaw: envDir,
          configRoots: [cfgDir],
          launcherDefaultRaw: launcherDir,
          fallbackCwd: cwdDir,
        }),
        [cliDir],
      );
      assert.deepEqual(
        resolveAllowedRoots({
          envRaw: envDir,
          configRoots: [cfgDir],
          launcherDefaultRaw: launcherDir,
          fallbackCwd: cwdDir,
        }),
        [envDir],
      );
      assert.deepEqual(
        resolveAllowedRoots({
          configRoots: [cfgDir],
          launcherDefaultRaw: launcherDir,
          fallbackCwd: cwdDir,
        }),
        [cfgDir],
      );
      assert.deepEqual(
        resolveAllowedRoots({
          launcherDefaultRaw: launcherDir,
          fallbackCwd: cwdDir,
        }),
        [launcherDir],
      );
      assert.deepEqual(resolveAllowedRoots({ fallbackCwd: cwdDir }), [cwdDir]);
    } finally {
      for (const d of [cliDir, envDir, cfgDir, launcherDir, cwdDir]) {
        fs.rmSync(d, { recursive: true, force: true });
      }
    }
  });

  test("outsideRootsFrameMessage names the effective roots, not the refused path (#952)", () => {
    const message = outsideRootsFrameMessage(["/srv/projects", "/home/op"]);
    assert.match(message, /allowed roots/);
    assert.match(message, /\(allowed: \/srv\/projects, \/home\/op\)/);
    assert.match(message, /KERVAN_WEB_ALLOWED_ROOTS/);
    assert.match(message, /web\.allowed_roots/);
    // An empty list cannot silently render "(allowed: )" — the operator still
    // learns which knob to set.
    assert.match(outsideRootsFrameMessage([]), /\(none set\)/);
  });
});

describe("private directories are never workspaces (#941)", () => {
  /**
   * A launcher pins the default roots to $HOME, so the root legitimately
   * contains ~/.ssh, ~/.aws and ~/.kervan. Containment alone admits them;
   * the test home is a tempdir so no real home is ever enrolled.
   */
  function mockHome() {
    const home = fs.realpathSync(
      fs.mkdtempSync(path.join(os.tmpdir(), "kervan-home-roots-")),
    );
    const project = path.join(home, "Github", "kervan");
    const secrets = [
      path.join(home, ".ssh"),
      path.join(home, ".aws"),
      path.join(home, ".kervan"),
      path.join(project, ".git"),
    ];
    fs.mkdirSync(project, { recursive: true });
    for (const secret of secrets) fs.mkdirSync(secret, { recursive: true });
    return { home, project, secrets };
  }

  test("dot-directories are refused even under a $HOME default root", () => {
    const { home, project, secrets } = mockHome();
    try {
      for (const secret of secrets) {
        const canonical = fs.realpathSync(secret);
        assert.equal(isSensitiveWorkspace(canonical, null), true, secret);
        assert.equal(
          isAllowedWorkspace(canonical, [home], null),
          false,
          secret,
        );
      }
      const canonicalProject = fs.realpathSync(project);
      assert.equal(isSensitiveWorkspace(canonicalProject, null), false);
      assert.equal(isAllowedWorkspace(canonicalProject, [home], null), true);

      // A symlink with a harmless name cannot hide a private target: the
      // candidate is canonicalised before the policy runs.
      const link = path.join(project, "keys");
      fs.symlinkSync(secrets[0], link);
      assert.equal(
        isAllowedWorkspace(fs.realpathSync(link), [home], null),
        false,
      );
    } finally {
      fs.rmSync(home, { recursive: true, force: true });
    }
  });

  test("a relocated state root is refused even without a dot in its name", () => {
    const state = fs.realpathSync(
      fs.mkdtempSync(path.join(os.tmpdir(), "kervan-state-roots-")),
    );
    const stateProject = path.join(state, "workspace");
    const home = fs.realpathSync(
      fs.mkdtempSync(path.join(os.tmpdir(), "kervan-home-roots-")),
    );
    const project = path.join(home, "Github", "kervan");
    fs.mkdirSync(stateProject);
    fs.mkdirSync(project, { recursive: true });
    try {
      for (const candidate of [state, stateProject]) {
        assert.equal(isSensitiveWorkspace(candidate, state), true, candidate);
        assert.equal(
          isAllowedWorkspace(candidate, [home, state], state),
          false,
          candidate,
        );
      }
      assert.equal(
        isAllowedWorkspace(fs.realpathSync(project), [home, state], state),
        true,
      );
    } finally {
      fs.rmSync(state, { recursive: true, force: true });
      fs.rmSync(home, { recursive: true, force: true });
    }
  });

  test("the default guard reads the KERVAN_HOME state root", () => {
    const state = fs.realpathSync(
      fs.mkdtempSync(path.join(os.tmpdir(), "kervan-state-env-")),
    );
    const saved = process.env.KERVAN_HOME;
    try {
      process.env.KERVAN_HOME = state;
      assert.equal(kervanStateRootOpt(), state);
      assert.equal(isAllowedWorkspace(state, [state]), false);
      assert.equal(isSensitiveWorkspace(state), true);
    } finally {
      if (saved === undefined) delete process.env.KERVAN_HOME;
      else process.env.KERVAN_HOME = saved;
    }
    fs.rmSync(state, { recursive: true, force: true });
  });
});
