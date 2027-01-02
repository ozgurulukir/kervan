/**
 * Hardened core-binary resolution (issue #462).
 *
 * The two invariants worth pinning: (1) cwd-relative `target/release`
 * binaries are never chosen unless the explicit dev override is set, and
 * (2) any candidate that exists but is a symlink / directory / foreign-owned
 * / group-or-other-writable is refused rather than silently skipped.
 */
import { describe, it } from "node:test";
import * as assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import {
  CoreBinaryError,
  type BinaryStat,
  type StatFn,
  requireCoreBinary,
  resolveCoreBinary,
  scriptDirFromModuleUrl,
  selectCoreBinary,
  verifyCoreBinary,
} from "./coreBinary.js";

const CWD = "/work/untrusted-checkout";
const HOME = "/home/operator";
const SCRIPT_DIR = "/opt/kervan/ts-ipc";
const UID = 1000;

const CWD_BIN = path.resolve(CWD, "target", "release", "kervan-core");
const INSTALLED_BIN = path.resolve(HOME, ".kervan", "bin", "kervan-core");

function regularFile(overrides: Partial<BinaryStat> = {}): BinaryStat {
  return {
    isFile: () => true,
    isSymbolicLink: () => false,
    uid: UID,
    mode: 0o755,
    ...overrides,
  };
}

/** A stat seam where only `existing[path]` reports a file. */
function statOnly(existing: Record<string, BinaryStat>): StatFn {
  return (p) => existing[p] ?? null;
}

function resolveWith(
  existing: Record<string, BinaryStat>,
  env: NodeJS.ProcessEnv = {},
) {
  return resolveCoreBinary({
    env,
    cwd: CWD,
    homeDir: HOME,
    scriptDir: SCRIPT_DIR,
    uid: UID,
    // Pinned, not inherited: the mode assertion is skipped on win32, so a host
    // running these would otherwise assert nothing (#712).
    platform: "linux",
    stat: statOnly(existing),
  });
}

describe("resolveCoreBinary candidate ordering (#462)", () => {
  it("ignores a cwd `target/release` binary without the dev override", () => {
    const result = resolveWith({
      [CWD_BIN]: regularFile(),
      [INSTALLED_BIN]: regularFile(),
    });
    assert.equal(result.path, INSTALLED_BIN);
    assert.equal(result.source, "~/.kervan/bin");
    assert.equal(result.found, true);
  });

  it("never selects a cwd binary even when it is the only one present", () => {
    const result = resolveWith({ [CWD_BIN]: regularFile() });
    assert.notEqual(result.path, CWD_BIN);
    assert.equal(result.found, false); // installed candidate absent in this fake
  });

  it("prefers an explicit KERVAN_CORE_BIN override when it is valid", () => {
    const override = path.resolve("/opt/custom/kervan-core");
    const result = resolveWith(
      { [override]: regularFile(), [INSTALLED_BIN]: regularFile() },
      { KERVAN_CORE_BIN: override },
    );
    assert.equal(result.path, override);
    assert.equal(result.source, "KERVAN_CORE_BIN");
  });

  it("reaches the cwd candidate only behind KERVAN_DEV_WORKSPACE_BIN", () => {
    const result = resolveWith(
      { [CWD_BIN]: regularFile(), [INSTALLED_BIN]: regularFile() },
      { KERVAN_DEV_WORKSPACE_BIN: "1" },
    );
    assert.equal(result.path, CWD_BIN);
    assert.match(result.source, /dev workspace/);
  });

  it("honors an explicit dev-override path when given", () => {
    const devBin = path.resolve("/work/local-build/kervan-core");
    const result = resolveWith(
      { [devBin]: regularFile(), [INSTALLED_BIN]: regularFile() },
      { KERVAN_DEV_WORKSPACE_BIN: devBin },
    );
    assert.equal(result.path, devBin);
    assert.equal(result.source, "KERVAN_DEV_WORKSPACE_BIN");
  });

  it("falls through to later candidate when an earlier candidate fails verification (#529)", () => {
    const invalidTop = INSTALLED_BIN;
    const packageBin = path.resolve(SCRIPT_DIR, "..", "bin", "kervan-core");
    const result = resolveWith({
      [invalidTop]: regularFile({ isSymbolicLink: () => true }),
      [packageBin]: regularFile(),
    });
    assert.equal(result.path, packageBin);
    assert.equal(result.found, true);
  });
});

describe("core binary safety assertions (#462)", () => {
  it("refuses a candidate that is a directory", () => {
    const dir = path.resolve(HOME, ".kervan", "bin", "kervan-core");
    assert.throws(
      () => resolveWith({ [dir]: regularFile({ isFile: () => false }) }),
      (err: unknown) => {
        assert.ok(err instanceof CoreBinaryError);
        assert.match(err.message, /not a regular file/);
        return true;
      },
    );
  });

  it("refuses a symlink even if it points at a regular file", () => {
    const link = path.resolve(HOME, ".kervan", "bin", "kervan-core");
    assert.throws(
      () =>
        resolveWith({ [link]: regularFile({ isSymbolicLink: () => true }) }),
      /symbolic link/,
    );
  });

  it("refuses a binary owned by another uid", () => {
    const bin = path.resolve(HOME, ".kervan", "bin", "kervan-core");
    assert.throws(
      () => resolveWith({ [bin]: regularFile({ uid: 0 }) }),
      /owned by uid 0/,
    );
  });

  it("refuses a group- or other-writable binary", () => {
    const bin = path.resolve(HOME, ".kervan", "bin", "kervan-core");
    for (const mode of [0o775, 0o755 | 0o002, 0o777]) {
      assert.throws(
        () => resolveWith({ [bin]: regularFile({ mode }) }),
        /writable by group or others/,
      );
    }
  });

  it("accepts a 0755 user-owned regular file", () => {
    const bin = path.resolve(HOME, ".kervan", "bin", "kervan-core");
    assert.doesNotThrow(() =>
      resolveWith({ [bin]: regularFile({ mode: 0o755 }) }),
    );
  });

  it("verifyCoreBinary fails closed when the file vanished before spawn", () => {
    assert.throws(
      () =>
        verifyCoreBinary("/gone/kervan-core", { uid: UID, stat: statOnly({}) }),
      /not found/,
    );
  });

  it("verifyCoreBinary re-checks the same assertions as resolution", () => {
    const bin = "/opt/kervan/kervan-core";
    assert.throws(
      () =>
        verifyCoreBinary(bin, {
          uid: UID,
          stat: statOnly({ [bin]: regularFile({ uid: 0 }) }),
        }),
      /owned by uid 0/,
    );
    assert.doesNotThrow(() =>
      verifyCoreBinary(bin, {
        uid: UID,
        stat: statOnly({ [bin]: regularFile() }),
      }),
    );
  });
});

describe("selectCoreBinary keeps the refusal reason (#712)", () => {
  it("returns the path and no error for a safe installed binary", () => {
    const selection = selectCoreBinary({
      env: {},
      cwd: CWD,
      homeDir: HOME,
      scriptDir: SCRIPT_DIR,
      uid: UID,
      stat: statOnly({ [INSTALLED_BIN]: regularFile() }),
    });
    assert.ok(selection.ok);
    assert.equal(selection.path, INSTALLED_BIN);
  });

  it("returns an empty path plus the refusal for a group-writable binary", () => {
    const selection = selectCoreBinary({
      env: {},
      cwd: CWD,
      homeDir: HOME,
      scriptDir: SCRIPT_DIR,
      uid: UID,
      platform: "linux",
      stat: statOnly({ [INSTALLED_BIN]: regularFile({ mode: 0o775 }) }),
    });
    // Not the bare fallback name "kervan-core", which reported a refused
    // binary as merely missing.
    assert.ok(!selection.ok);
    assert.ok(selection.error instanceof CoreBinaryError);
    assert.match(selection.error.message, /writable by group or others/);
  });
});

describe("requireCoreBinary throws the refusal, not a bare name (#712)", () => {
  it("returns the resolved path when resolution succeeded", () => {
    const selection = selectCoreBinary({
      env: {},
      cwd: CWD,
      homeDir: HOME,
      scriptDir: SCRIPT_DIR,
      uid: UID,
      stat: statOnly({ [INSTALLED_BIN]: regularFile() }),
    });
    assert.ok(selection.ok);
    assert.equal(requireCoreBinary(selection), INSTALLED_BIN);
  });

  it("throws the group-writable refusal so main() can print it verbatim", () => {
    const selection = selectCoreBinary({
      env: {},
      cwd: CWD,
      homeDir: HOME,
      scriptDir: SCRIPT_DIR,
      uid: UID,
      platform: "linux",
      stat: statOnly({ [INSTALLED_BIN]: regularFile({ mode: 0o775 }) }),
    });
    assert.throws(
      () => requireCoreBinary(selection),
      /writable by group or others/,
    );
  });
});

describe("scriptDirFromModuleUrl (#1524, #1504)", () => {
  it("decodes percent-encoded characters in the module path", () => {
    // URL.pathname keeps %20/%23/%25, so an install under such a directory
    // resolved a scriptDir that never exists on disk.
    const installDir = path.resolve("My Projects", "kervan#100%", "ts-ipc");
    const moduleUrl = pathToFileURL(path.join(installDir, "coreBinary.ts"));
    assert.equal(scriptDirFromModuleUrl(moduleUrl), installDir);
    assert.equal(scriptDirFromModuleUrl(moduleUrl.href), installDir);
  });

  it("strips the leading slash off a Windows drive letter (#1504)", (t) => {
    // URL.pathname of a file: URL is "/C:/...", which path.resolve turns into
    // a bogus "\C:\..." on win32. fileURLToPath strips it — but only the
    // win32 build does; POSIX Node returns the "/C:/..." shape unchanged, so
    // this shape is asserted on win32 hosts and only decode-pinned elsewhere.
    const winModuleUrl = new URL(
      "file:///C:/Users/My%20Projects/kervan/ts-ipc/coreBinary.ts",
    );
    if (process.platform !== "win32") {
      assert.equal(
        fileURLToPath(winModuleUrl),
        "/C:/Users/My Projects/kervan/ts-ipc/coreBinary.ts",
      );
      t.skip("win32 drive-letter stripping is only observable on win32 hosts");
      return;
    }
    assert.equal(
      scriptDirFromModuleUrl(winModuleUrl),
      path.resolve("C:\\Users\\My Projects\\kervan\\ts-ipc"),
    );
    assert.equal(
      scriptDirFromModuleUrl(winModuleUrl.href),
      path.resolve("C:\\Users\\My Projects\\kervan\\ts-ipc"),
    );
  });

  it("wires scriptDirOfThisPackage through the decoded helper", () => {
    const source = fs.readFileSync(
      fileURLToPath(new URL("./coreBinary.ts", import.meta.url)),
      "utf8",
    );
    assert.match(source, /scriptDirFromModuleUrl\(import\.meta\.url\)/);
    assert.doesNotMatch(source, /\.pathname/);
    // resolveCoreBinary must fall back to that helper when no scriptDir is
    // injected (#1504: the default path was untested, so a regression to
    // URL.pathname in the default would pass every injected-scriptDir test).
    assert.match(source, /options\.scriptDir \?\? scriptDirOfThisPackage\(\)/);
  });

  it("reaches the package-sibling candidate via the default scriptDir (#1504)", () => {
    // No scriptDir injected: the default must derive from this module's own
    // location, so a valid binary next to the package is reachable even when
    // both installed locations are absent.
    const packageDir = fileURLToPath(new URL(".", import.meta.url));
    const sibling = path.resolve(packageDir, "kervan-core");
    const result = resolveCoreBinary({
      env: {},
      cwd: CWD,
      homeDir: HOME,
      uid: UID,
      platform: "linux",
      stat: statOnly({ [sibling]: regularFile() }),
    });
    assert.equal(result.path, sibling);
    assert.equal(result.source, "package sibling");
    assert.equal(result.found, true);
  });

  it("derives the default scriptDir from percent-encoded install paths (#1504)", (t) => {
    // Behavioural twin of the source pins above: copy this module verbatim
    // into a temp install path carrying a space, `#` and `%`, import the
    // copy in a child process, and assert its DEFAULT scriptDir is the
    // decoded directory. A regression to URL.pathname in
    // scriptDirOfThisPackage fails here even on a clean checkout path,
    // where the same regression is invisible to the tests above.
    if (process.platform === "win32") {
      t.skip("temp-path copy import is exercised on POSIX hosts");
      return;
    }
    const sourceDir = fileURLToPath(new URL(".", import.meta.url));
    const installRoot = fs.mkdtempSync(
      path.join(os.tmpdir(), "kervan core test#100% "),
    );
    try {
      fs.copyFileSync(
        path.join(sourceDir, "coreBinary.ts"),
        path.join(installRoot, "coreBinary.ts"),
      );
      const probe = `
        import { resolveCoreBinary } from ${JSON.stringify(
          pathToFileURL(path.join(installRoot, "coreBinary.ts")).href,
        )};
        const sibling = resolveCoreBinary({
          env: {}, cwd: ${JSON.stringify(CWD)}, homeDir: ${JSON.stringify(HOME)},
          uid: ${UID}, platform: "linux",
          stat: (p) => p === ${JSON.stringify(path.join(installRoot, "kervan-core"))}
            ? { isFile: () => true, isSymbolicLink: () => false, uid: ${UID}, mode: 0o755 } : null,
        });
        console.log(JSON.stringify(sibling));
      `;
      const out = execFileSync("npx", ["tsx", "--eval", probe], {
        cwd: sourceDir,
        // Pin the parent env explicitly so the child's hermeticity is
        // self-evident: the probe injects every input resolveCoreBinary
        // reads, but an inherited KERVAN_CORE_BIN etc. would still be a
        // host-dependent reachability surprise if that ever changed.
        env: { ...process.env },
        encoding: "utf8",
        timeout: 60_000,
      });
      const result = JSON.parse(out.trim().split("\n").at(-1) ?? "{}");
      assert.equal(result.path, path.join(installRoot, "kervan-core"));
      assert.equal(result.source, "package sibling");
      assert.equal(result.found, true);
    } finally {
      fs.rmSync(installRoot, { recursive: true, force: true });
    }
  });
});

describe("platform-specific safety assertions (#712)", () => {
  it("skips the POSIX mode assertion on win32, where Node reports 0o666", () => {
    // Every regular file looks group/other-writable to Node on Windows, so the
    // assertion could only ever fail there; NTFS ACLs are the real gate.
    const winStat = regularFile({ mode: 0o666 });
    // `uid` is pinned to the fake stat's owner, never left to
    // `process.getuid()`. Unpinned, the ownership assertion preempts the mode
    // assertion on any host whose real uid is not UID — CI runs as 1001, so
    // this test asserted nothing but the host's uid there and failed with
    // "owned by uid 1000, expected 1001" (#822).
    assert.doesNotThrow(() =>
      verifyCoreBinary(INSTALLED_BIN, {
        uid: UID,
        platform: "win32",
        stat: statOnly({ [INSTALLED_BIN]: winStat }),
      }),
    );
    assert.throws(
      () =>
        verifyCoreBinary(INSTALLED_BIN, {
          uid: UID,
          platform: "linux",
          stat: statOnly({ [INSTALLED_BIN]: winStat }),
        }),
      /writable by group or others/,
    );
  });

  it("carries the candidate label so callers can report a refusal", () => {
    const selection = selectCoreBinary({
      env: {},
      cwd: CWD,
      homeDir: HOME,
      scriptDir: SCRIPT_DIR,
      uid: UID,
      stat: statOnly({ [INSTALLED_BIN]: regularFile() }),
    });
    assert.ok(selection.ok);
    assert.equal(selection.found, true);
    assert.equal(selection.source, "~/.kervan/bin");
  });
});
