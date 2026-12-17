// Portable workspace-link gate tests — `node --test scripts/check-workspace-links.test.mjs`
//
// Runs the real checker in a throwaway repo with a BSD-shaped `find` shim that
// rejects GNU-only primaries (`-xtype`, `-printf`, `-maxdepth`) and delegates
// everything else to the host find. No real node_modules is touched.

import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { after, describe, test as nodeTest } from "node:test";
import { skipWithoutShell } from "./posix-shell.mjs";

const test = skipWithoutShell(nodeTest);
const REAL_ROOT = path.resolve(import.meta.dirname, "..");
const SCRIPT = path.join(REAL_ROOT, "scripts/check-workspace-links.sh");
// The probe runs at module load, before skipWithoutShell can skip anything.
// A Windows-native host has no `sh`/`find`: probe defensively and skip the
// shell-dependent cases instead of throwing on `.stdout.trim()`.
const findProbe = spawnSync("sh", ["-c", "command -v find"], {
  encoding: "utf8",
});
const REAL_FIND =
  !findProbe.error && findProbe.status === 0 ? findProbe.stdout.trim() : "";
const NO_FIND = "no POSIX find on PATH — the workspace-link shim runs in CI";
const findTest = REAL_FIND
  ? test
  : (name, fn) => test(name, { skip: NO_FIND }, fn);
const dirs = [];
after(() => {
  for (const dir of dirs) fs.rmSync(dir, { recursive: true, force: true });
});

function fixture() {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), "kervan-links-"));
  dirs.push(root);
  fs.mkdirSync(path.join(root, "scripts"));
  fs.mkdirSync(path.join(root, "node_modules"));
  fs.copyFileSync(SCRIPT, path.join(root, "scripts/check-workspace-links.sh"));
  return root;
}

function shim(root, body) {
  const bin = path.join(root, "bin");
  fs.mkdirSync(bin, { recursive: true });
  const file = path.join(bin, "find");
  fs.writeFileSync(file, `#!/usr/bin/env bash\n${body}\n`, { mode: 0o755 });
  return bin;
}

const BSD_SHIM = `
for arg in "$@"; do
  case "$arg" in
    -xtype|-printf|-maxdepth) echo "find: unsupported GNU primary: $arg" >&2; exit 2 ;;
  esac
done
exec "${REAL_FIND}" "$@"
`.replaceAll("${REAL_FIND}", REAL_FIND);

function run(root, bin, ...args) {
  return spawnSync(
    "bash",
    [path.join(root, "scripts/check-workspace-links.sh"), ...args],
    {
      cwd: root,
      encoding: "utf8",
      env: { ...process.env, PATH: `${bin}:${process.env.PATH}` },
    },
  );
}

describe("check-workspace-links.sh on BSD-shaped find", () => {
  test("the shim rejects the GNU primaries the old script relied on", () => {
    const root = fixture();
    const bin = shim(root, BSD_SHIM);
    const probe = spawnSync(path.join(bin, "find"), ["-xtype", "l"], {
      encoding: "utf8",
    });
    assert.notEqual(probe.status, 0);
    assert.match(probe.stderr, /unsupported GNU primary/);
  });

  findTest(
    "a dangling link is reported with its target and a failing exit",
    () => {
      const root = fixture();
      fs.symlinkSync("../missing", path.join(root, "node_modules/kervan-ipc"));
      const result = run(root, shim(root, BSD_SHIM));
      assert.equal(result.status, 1);
      assert.match(result.stdout, /node_modules\/kervan-ipc -> \.\.\/missing/);
      assert.doesNotMatch(result.stderr, /unsupported GNU primary/);
    },
  );

  findTest(
    "--fix repoints the known workspace link via the shell predicate",
    () => {
      const root = fixture();
      fs.mkdirSync(path.join(root, "ts-ipc"));
      fs.symlinkSync("../missing", path.join(root, "node_modules/kervan-ipc"));
      const result = run(root, shim(root, BSD_SHIM), "--fix");
      assert.equal(result.status, 0, result.stderr);
      assert.match(
        result.stdout,
        /repaired: node_modules\/kervan-ipc -> \.\.\/ts-ipc/,
      );
      assert.equal(
        fs
          .lstatSync(path.join(root, "node_modules/kervan-ipc"))
          .isSymbolicLink(),
        true,
      );
      assert.equal(
        fs.existsSync(path.join(root, "node_modules/kervan-ipc")),
        true,
      );
    },
  );

  findTest(
    "a find failure emits a diagnostic instead of exiting silently",
    () => {
      const root = fixture();
      const bin = shim(root, 'echo "find: simulated BSD failure" >&2; exit 2');
      const result = run(root, bin);
      assert.notEqual(result.status, 0);
      assert.match(result.stderr, /simulated BSD failure/);
      assert.match(result.stderr, /symlink scan failed/);
    },
  );
});
