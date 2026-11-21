import { test, describe } from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import {
  ALLOWED_ROOTS_ENV,
  canonicalizePath,
  isAllowedWorkspace,
  isWithinRoot,
  loadAllowedRoots,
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
});
