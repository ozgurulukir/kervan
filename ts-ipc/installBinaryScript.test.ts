/**
 * The installer must ship a binary the CLI will actually run (#712).
 *
 * `install.sh` used `cp` + `chmod +x`; under the common `umask 002` that leaves
 * the installed copy at 0775, and `verifyCoreBinary` refuses a group-writable
 * binary — so `kervan skills` / `kervan trust` failed with the unrelated
 * message "Core binary not found at 'kervan-core'".
 *
 * This runs the real script `install.sh` delegates to, under `umask 002` with a
 * group-writable source, and then asserts the TypeScript-side contract on the
 * result: what the installer writes is what the CLI accepts.
 */
import { after, describe, it } from "node:test";
import * as assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import { fileURLToPath } from "node:url";
import { verifyCoreBinary } from "./coreBinary.js";

const REPO_ROOT = path.resolve(
  path.dirname(fileURLToPath(import.meta.url)),
  "..",
);
const SCRIPT = path.join(REPO_ROOT, "scripts", "install-binary.sh");

const tmpDirs: string[] = [];

after(() => {
  for (const dir of tmpDirs) fs.rmSync(dir, { recursive: true, force: true });
});

function tempdir(): string {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "kervan-install-binary-"));
  tmpDirs.push(dir);
  return dir;
}

/** Write a fake "binary" with the mode the bug produced (0775). */
function groupWritableBinary(dir: string, name: string, body: string): string {
  const file = path.join(dir, name);
  fs.writeFileSync(file, body);
  fs.chmodSync(file, 0o775);
  return file;
}

/**
 * Run the installer script under a `umask 002` shell — the desktop default that
 * exposed the bug — since the umask is what `cp` uses to derive the new mode.
 */
function runScript(src: string, dest: string) {
  // The shell is only here for the umask, so its source is a constant: the
  // script and its two arguments arrive as positional parameters ($1..$3 via
  // "$@") instead of being spliced into the command string, which is what
  // CodeQL reports as js/shell-command-injection-from-environment when the
  // argument is a path derived from this checkout.
  return spawnSync(
    "bash",
    [
      "--noprofile",
      "--norc",
      "-c",
      'umask 002; exec bash "$@"',
      "kervan-install-binary-test",
      SCRIPT,
      src,
      dest,
    ],
    { encoding: "utf8" },
  );
}

describe("scripts/install-binary.sh (#712)", () => {
  // install-binary.sh and POSIX 0755 mode checks require a POSIX host: on
  // Windows native, Node synthesizes 0o666 for regular files and `bash` on
  // PATH may be a WSL shim that rejects Windows temp paths.
  const posixIt =
    process.platform === "win32"
      ? (name: string, fn: () => void | Promise<void>) =>
          it(
            name,
            {
              skip: "install-binary.sh and POSIX mode checks require a POSIX host",
            },
            fn,
          )
      : it;

  posixIt(
    "installs 0755 even from a group-writable source under umask 002",
    () => {
      const dir = tempdir();
      const src = groupWritableBinary(
        dir,
        "kervan-core",
        "#!/bin/sh\nexit 0\n",
      );
      const dest = path.join(dir, "bin", "kervan-core");

      const res = runScript(src, dest);
      assert.equal(res.status, 0, res.stderr);

      assert.equal(fs.statSync(dest).mode & 0o777, 0o755);
      // The contract that actually broke: the CLI's own gate accepts the result.
      assert.doesNotThrow(() => verifyCoreBinary(dest));
    },
  );

  posixIt("keeps the replaced binary as <dest>.prev", () => {
    const dir = tempdir();
    const dest = path.join(dir, "bin", "kervan-core");
    const first = groupWritableBinary(dir, "first", "old\n");
    const second = groupWritableBinary(dir, "second", "new\n");

    assert.equal(runScript(first, dest).status, 0);
    assert.equal(fs.readFileSync(dest, "utf8"), "old\n");
    assert.equal(runScript(second, dest).status, 0);

    assert.equal(fs.readFileSync(dest, "utf8"), "new\n");
    assert.equal(fs.readFileSync(`${dest}.prev`, "utf8"), "old\n");
    assert.equal(
      fs.existsSync(`${dest}.new`),
      false,
      "staging file must not survive a successful install",
    );
  });

  posixIt(
    "refuses a missing source instead of leaving a broken install behind",
    () => {
      const dir = tempdir();
      const dest = path.join(dir, "bin", "kervan-core");

      const res = runScript(path.join(dir, "does-not-exist"), dest);
      assert.notEqual(res.status, 0);
      assert.match(res.stderr, /source not found/);
      assert.equal(fs.existsSync(dest), false);
    },
  );

  posixIt("refuses to overwrite a non-regular destination", () => {
    const dir = tempdir();
    const src = groupWritableBinary(dir, "kervan-core", "#!/bin/sh\nexit 0\n");
    const dest = path.join(dir, "bin", "kervan-core");
    fs.mkdirSync(dest, { recursive: true });

    const res = runScript(src, dest);
    assert.notEqual(res.status, 0);
    assert.match(res.stderr, /not.*regular file|non-regular/);
    // The `mv` would otherwise move the binary *inside* the directory and
    // report success.
    assert.equal(fs.existsSync(path.join(dest, "kervan-core.new")), false);
  });

  posixIt("keeps the rollback copy executable, not umask-derived", () => {
    const dir = tempdir();
    const dest = path.join(dir, "bin", "kervan-core");
    assert.equal(
      runScript(groupWritableBinary(dir, "first", "old\n"), dest).status,
      0,
    );
    // Pre-seed the pre-#712 shape: a binary an older installer left at 0775.
    // Without it this test passes on a `cp` alone, and the `.prev` chmod looks
    // unnecessary.
    fs.chmodSync(dest, 0o775);
    assert.equal(
      runScript(groupWritableBinary(dir, "second", "new\n"), dest).status,
      0,
    );

    // `mv <dest>.prev <dest>` must restore something the CLI will run.
    assert.equal(fs.statSync(`${dest}.prev`).mode & 0o777, 0o755);
    assert.doesNotThrow(() => verifyCoreBinary(`${dest}.prev`));
  });

  posixIt("creates the destination directory 0755, not group-writable", () => {
    const dir = tempdir();
    const src = groupWritableBinary(dir, "kervan-core", "#!/bin/sh\nexit 0\n");
    const dest = path.join(dir, "created", "bin", "kervan-core");

    assert.equal(runScript(src, dest).status, 0);
    assert.equal(fs.statSync(path.dirname(dest)).mode & 0o022, 0);
  });
});
