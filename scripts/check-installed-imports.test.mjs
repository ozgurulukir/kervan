// Unit tests for the install-time import-resolution gate (#743) —
// `node --test scripts/check-installed-imports.test.mjs`

import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { after, describe, test } from "node:test";

import {
  importedPackages,
  packageName,
  resolveFrom,
  unresolvedImports,
} from "./check-installed-imports.mjs";

const tmpDirs = [];
after(() => {
  for (const dir of tmpDirs) fs.rmSync(dir, { recursive: true, force: true });
});

/** A throwaway install tree: `{ "ts-ipc/tui/index.tsx": "...", ... }`. */
function makeTree(files) {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), "kervan-imports-"));
  tmpDirs.push(root);
  for (const [rel, body] of Object.entries(files)) {
    const abs = path.join(root, rel);
    fs.mkdirSync(path.dirname(abs), { recursive: true });
    fs.writeFileSync(abs, body);
  }
  return root;
}

describe("specifier extraction", () => {
  test("keeps bare packages, drops relative, absolute and builtins", () => {
    const source = [
      'import React from "react";',
      'import { render } from "ink";',
      'import "./local.js";',
      'import "/abs/path.js";',
      'import os from "node:os";',
      'import fs from "fs";',
      'import "@scope/pkg/sub";',
      'import("dynamic-dep");',
      'import "side-effect-dep";',
    ].join("\n");
    assert.deepEqual(importedPackages(source), [
      "@scope/pkg",
      "dynamic-dep",
      "ink",
      "react",
      "side-effect-dep",
    ]);
  });

  test("reduces subpaths to the package that must exist", () => {
    assert.equal(packageName("react/jsx-runtime"), "react");
    assert.equal(packageName("@scope/pkg/deep/file.js"), "@scope/pkg");
    assert.equal(packageName("ink"), "ink");
  });
});

describe("node_modules lookup", () => {
  test("finds a workspace-nested package before the hoisted one", () => {
    const root = makeTree({
      "node_modules/react/package.json": '{"name":"react"}',
      "ts-ipc/node_modules/react/package.json": '{"name":"react"}',
      "ts-ipc/tui/index.tsx": "export {};",
    });
    assert.equal(
      resolveFrom(path.join(root, "ts-ipc/tui"), "react"),
      path.join(root, "ts-ipc/node_modules/react"),
    );
  });

  test("returns null when no ancestor carries the package", () => {
    const root = makeTree({ "ts-ipc/tui/index.tsx": "export {};" });
    assert.equal(resolveFrom(path.join(root, "ts-ipc/tui"), "react"), null);
  });
});

describe("unresolvedImports", () => {
  test("is silent when every import resolves", () => {
    const root = makeTree({
      "ts-ipc/node_modules/react/index.js": "",
      "ts-ipc/tui/index.tsx": 'import React from "react";',
    });
    assert.deepEqual(unresolvedImports(root, ["ts-ipc/tui/index.tsx"]), []);
  });

  test("names the entry and the package that is missing", () => {
    const root = makeTree({
      "ts-ipc/tui/index.tsx": 'import React from "react";',
    });
    assert.deepEqual(unresolvedImports(root, ["ts-ipc/tui/index.tsx"]), [
      { entry: "ts-ipc/tui/index.tsx", missing: ["react"] },
    ]);
  });

  test("reports an entry the install never copied", () => {
    const root = makeTree({});
    assert.deepEqual(unresolvedImports(root, ["ts-ipc/tui/index.tsx"]), [
      {
        entry: "ts-ipc/tui/index.tsx",
        missing: ["<entry file is not installed>"],
      },
    ]);
  });
});

describe("cli", () => {
  const script = path.join(import.meta.dirname, "check-installed-imports.mjs");

  test("exits 1 and prints the kervan-tui failure the operator saw", () => {
    const root = makeTree({
      "ts-ipc/tui/index.tsx": 'import React from "react";',
    });
    const result = spawnSync(
      process.execPath,
      [script, "--root", root, "ts-ipc/tui/index.tsx"],
      { encoding: "utf8" },
    );
    assert.equal(result.status, 1);
    assert.match(
      result.stderr,
      /ts-ipc\/tui\/index\.tsx: cannot resolve 'react' — launching it would fail with ERR_MODULE_NOT_FOUND/,
    );
  });

  test("exits 0 when the tree can run its entries", () => {
    const root = makeTree({
      "node_modules/ink/package.json": '{"name":"ink"}',
      "ts-ipc/tui/index.tsx": 'import { render } from "ink";',
    });
    const result = spawnSync(
      process.execPath,
      [script, "--root", root, "ts-ipc/tui/index.tsx"],
      { encoding: "utf8" },
    );
    assert.equal(result.status, 0, result.stderr);
  });

  test("exits 2 on a usage error", () => {
    const result = spawnSync(process.execPath, [script], { encoding: "utf8" });
    assert.equal(result.status, 2);
    assert.match(result.stderr, /usage: check-installed-imports\.mjs/);
  });
});
