// Self-tests for the version-sync check — `node --test scripts/release-sync-version.test.mjs`
//
// Each test builds a throwaway monorepo tree (its own Cargo manifests, Cargo
// lockfile, Node manifests and lockfile) and runs the real script against it,
// so the checked-in version files are never read or written.

import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { after, describe, test as nodeTest } from "node:test";
import { skipWithoutShell } from "./posix-shell.mjs";

// Every case here runs the real *.sh checker: without bash they skip with the
// reason rather than failing on spawnSync ENOENT (#826). Only `test` is
// wrapped, so the skipped cases still show up in the totals.
const test = skipWithoutShell(nodeTest);

const REAL_ROOT = path.resolve(import.meta.dirname, "..");
const SCRIPT = path.join(REAL_ROOT, "scripts/release-sync-version.sh");
const VERSION = "1.2.3";
const LOCK_KEYS = [
  "",
  "ts-ipc",
  "gateways/telegram",
  "gateways/web",
  "gateways/feishu",
  "gateways/whatsapp",
  "ui",
];
const MANIFESTS = [
  "package.json",
  "ts-ipc/package.json",
  "gateways/telegram/package.json",
  "gateways/web/package.json",
  "gateways/feishu/package.json",
  "gateways/whatsapp/package.json",
  "ui/package.json",
];
const CARGO_LOCK_CRATES = ["kervan-core", "kervan-web", "kervan-desktop"];
const TAURI_CONF = "kervan-desktop/tauri.conf.json";
const tmpDirs = [];

after(() => {
  for (const dir of tmpDirs) fs.rmSync(dir, { recursive: true, force: true });
});

function makeTree() {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), "kervan-versync-"));
  tmpDirs.push(root);
  fs.mkdirSync(path.join(root, "scripts"), { recursive: true });
  fs.mkdirSync(path.join(root, "kervan-core"), { recursive: true });
  fs.writeFileSync(
    path.join(root, "kervan-core/Cargo.toml"),
    `[package]\nname = "kervan-core"\nversion = "${VERSION}"\n`,
  );
  fs.mkdirSync(path.join(root, "kervan-web"), { recursive: true });
  fs.writeFileSync(
    path.join(root, "kervan-web/Cargo.toml"),
    `[package]\nname = "kervan-web"\nversion = "${VERSION}"\n`,
  );
  fs.mkdirSync(path.join(root, "kervan-desktop"), { recursive: true });
  fs.writeFileSync(
    path.join(root, "kervan-desktop/Cargo.toml"),
    `[package]\nname = "kervan-desktop"\nversion = "${VERSION}"\n`,
  );
  fs.writeFileSync(
    path.join(root, TAURI_CONF),
    `${JSON.stringify({ productName: "Kervan", version: VERSION }, null, 2)}\n`,
  );
  writeCargoLock(root);
  fs.copyFileSync(SCRIPT, path.join(root, "scripts/release-sync-version.sh"));
  for (const [index, manifest] of MANIFESTS.entries()) {
    const target = path.join(root, manifest);
    fs.mkdirSync(path.dirname(target), { recursive: true });
    const pkg = {
      name: index === 0 ? "kervan-monorepo" : `kervan-test-${index}`,
      version: VERSION,
    };
    // The stamp path regenerates package-lock.json with npm; a workspace root
    // keeps the per-workspace entries that --check verifies.
    if (index === 0) pkg.workspaces = ["ts-ipc", "gateways/*", "ui"];
    fs.writeFileSync(target, `${JSON.stringify(pkg, null, 2)}\n`);
  }
  writeLock(root, (lock) => {
    for (const key of LOCK_KEYS) lock.packages[key] = { version: VERSION };
  });
  return root;
}

function writeCargoLock(
  root,
  core = VERSION,
  web = VERSION,
  desktop = VERSION,
) {
  fs.writeFileSync(
    path.join(root, "Cargo.lock"),
    `[[package]]\nname = "kervan-core"\nversion = "${core}"\n\n` +
      `[[package]]\nname = "kervan-web"\nversion = "${web}"\n\n` +
      `[[package]]\nname = "kervan-desktop"\nversion = "${desktop}"\n`,
  );
}

function cargoLockVersion(root, crate) {
  const lock = fs.readFileSync(path.join(root, "Cargo.lock"), "utf8");
  const block = lock
    .split("[[package]]")
    .find((part) => part.includes(`name = "${crate}"`));
  return block?.match(/version = "([^"]+)"/)?.[1] ?? null;
}

function writeLock(root, mutate) {
  const lockPath = path.join(root, "package-lock.json");
  const lock = {
    name: "kervan-monorepo",
    version: VERSION,
    lockfileVersion: 3,
    packages: {},
  };
  mutate(lock);
  // The real lockfile carries each workspace's package name; mirror that shape.
  // npm 10/11 still leave existing workspace versions stale when only the
  // manifests change, so the script has to stamp them itself.
  for (const [key, entry] of Object.entries(lock.packages)) {
    if (key === "") {
      entry.name ??= "kervan-monorepo";
      continue;
    }
    const manifest = path.join(root, `${key}/package.json`);
    if (!entry.name && fs.existsSync(manifest)) {
      entry.name = JSON.parse(fs.readFileSync(manifest, "utf8")).name;
    }
  }
  fs.writeFileSync(lockPath, `${JSON.stringify(lock, null, 2)}\n`);
}

function runCheck(root) {
  const result = spawnSync(
    "bash",
    [path.join(root, "scripts/release-sync-version.sh"), "--check"],
    {
      encoding: "utf8",
    },
  );
  return {
    status: result.status,
    stdout: result.stdout ?? "",
    stderr: result.stderr ?? "",
  };
}

function runStamp(root, env = {}) {
  const result = spawnSync(
    "bash",
    [path.join(root, "scripts/release-sync-version.sh")],
    {
      cwd: root,
      encoding: "utf8",
      env: { ...process.env, ...env },
    },
  );
  return {
    status: result.status,
    stdout: result.stdout ?? "",
    stderr: result.stderr ?? "",
  };
}

function assertDrift(root, label) {
  const result = runCheck(root);
  assert.equal(
    result.status,
    1,
    `${label} must fail --check; stdout: ${result.stdout}`,
  );
  assert.match(result.stderr, /DRIFT:/);
}

describe("release-sync-version stamping", () => {
  test("a Rust manifest without a version line is refused, not silently kept", () => {
    const root = makeTree();
    fs.writeFileSync(
      path.join(root, "kervan-web/Cargo.toml"),
      '[package]\nname = "kervan-web"\nversion.workspace = true\n',
    );
    const result = runStamp(root);
    assert.equal(result.status, 1, result.stdout);
    assert.match(
      result.stderr,
      /could not stamp version in kervan-web\/Cargo.toml/,
    );
  });

  test("stamping a drifted tree rewrites every manifest and both lockfiles", () => {
    const root = makeTree();
    writeCargoLock(root, "0.0.1", "0.0.1", "0.0.1");
    fs.writeFileSync(
      path.join(root, "kervan-web/Cargo.toml"),
      '[package]\nname = "kervan-web"\nversion = "0.0.1"\n',
    );
    fs.writeFileSync(
      path.join(root, "kervan-desktop/Cargo.toml"),
      '[package]\nname = "kervan-desktop"\nversion = "0.0.1"\n',
    );
    fs.writeFileSync(
      path.join(root, TAURI_CONF),
      `${JSON.stringify({ productName: "Kervan", version: "0.0.1" }, null, 2)}\n`,
    );
    writeLock(root, (lock) => {
      for (const key of LOCK_KEYS) lock.packages[key] = { version: "0.0.1" };
    });
    for (const manifest of MANIFESTS) {
      const target = path.join(root, manifest);
      const pkg = JSON.parse(fs.readFileSync(target, "utf8"));
      pkg.version = "0.0.1";
      fs.writeFileSync(target, `${JSON.stringify(pkg, null, 2)}\n`);
    }

    const stamp = runStamp(root);
    assert.equal(stamp.status, 0, stamp.stderr);
    assert.match(
      fs.readFileSync(path.join(root, "kervan-web/Cargo.toml"), "utf8"),
      /version = "1\.2\.3"/,
    );
    assert.match(
      fs.readFileSync(path.join(root, "kervan-desktop/Cargo.toml"), "utf8"),
      /version = "1\.2\.3"/,
    );
    assert.equal(
      JSON.parse(fs.readFileSync(path.join(root, TAURI_CONF), "utf8")).version,
      VERSION,
    );
    for (const crate of CARGO_LOCK_CRATES) {
      assert.equal(cargoLockVersion(root, crate), VERSION);
    }
    const nodeLock = JSON.parse(
      fs.readFileSync(path.join(root, "package-lock.json"), "utf8"),
    );
    assert.equal(nodeLock.version, VERSION);
    for (const manifest of MANIFESTS) {
      const pkg = JSON.parse(
        fs.readFileSync(path.join(root, manifest), "utf8"),
      );
      assert.equal(pkg.version, VERSION, manifest);
    }
    const check = runCheck(root);
    assert.equal(check.status, 0, check.stderr);
  });

  test("stamps 4-digit CalVer into tauri.conf.json as 2-digit year", () => {
    const root = makeTree();
    fs.writeFileSync(
      path.join(root, "kervan-core/Cargo.toml"),
      '[package]\nname = "kervan-core"\nversion = "2026.12.2"\n',
    );
    const stamp = runStamp(root);
    assert.equal(stamp.status, 0, stamp.stderr);
    assert.equal(
      JSON.parse(fs.readFileSync(path.join(root, TAURI_CONF), "utf8")).version,
      "26.12.2",
    );
    assert.equal(cargoLockVersion(root, "kervan-desktop"), "2026.12.2");
    const check = runCheck(root);
    assert.equal(check.status, 0, check.stderr);
  });

  test("workspace lock versions are stamped even when npm leaves them stale", () => {
    const root = makeTree();
    writeLock(root, (lock) => {
      for (const key of LOCK_KEYS) lock.packages[key] = { version: "0.0.1" };
      lock.version = "0.0.1";
    });
    // A no-op npm isolates the script's own stamping from npm's version behavior.
    const bin = path.join(root, "fake-bin");
    fs.mkdirSync(bin);
    const fakeNpm = path.join(bin, "npm");
    fs.writeFileSync(fakeNpm, "#!/bin/sh\nexit 0\n");
    fs.chmodSync(fakeNpm, 0o755);

    const stamp = runStamp(root, {
      PATH: `${bin}${path.delimiter}${process.env.PATH}`,
    });
    assert.equal(stamp.status, 0, stamp.stderr);
    const lock = JSON.parse(
      fs.readFileSync(path.join(root, "package-lock.json"), "utf8"),
    );
    assert.equal(lock.version, VERSION);
    for (const key of LOCK_KEYS) {
      assert.equal(lock.packages[key].version, VERSION, key);
    }
  });
});

describe("release-sync-version --check", () => {
  test("an in-sync tree passes", () => {
    const result = runCheck(makeTree());
    assert.equal(result.status, 0, result.stderr);
    assert.match(result.stdout, /OK:/);
  });

  for (const crate of CARGO_LOCK_CRATES) {
    test(`a stale Cargo.lock version for ${crate} is reported as drift`, () => {
      const root = makeTree();
      writeCargoLock(
        root,
        crate === "kervan-core" ? "0.0.1" : VERSION,
        crate === "kervan-web" ? "0.0.1" : VERSION,
        crate === "kervan-desktop" ? "0.0.1" : VERSION,
      );
      assertDrift(root, `stale Cargo.lock '${crate}'`);
      assert.match(
        runCheck(root).stderr,
        new RegExp(`DRIFT: Cargo.lock '${crate}'`),
      );
    });
  }

  for (const key of LOCK_KEYS) {
    test(`a stale lockfile version at '${key}' is reported as drift`, () => {
      const root = makeTree();
      writeLock(root, (lock) => {
        for (const k of LOCK_KEYS) lock.packages[k] = { version: VERSION };
        lock.packages[key].version = "0.0.1";
      });
      assertDrift(root, `stale '${key}'`);
      assert.match(
        runCheck(root).stderr,
        new RegExp(
          `package-lock.json '${key.replace(/[.*+?^${}()|[\]\\]/g, "\\$&")}'`,
        ),
      );
    });
  }

  test("a stale kervan-web Cargo.toml version is reported as drift", () => {
    const root = makeTree();
    fs.writeFileSync(
      path.join(root, "kervan-web/Cargo.toml"),
      '[package]\nname = "kervan-web"\nversion = "0.0.1"\n',
    );
    assertDrift(root, "stale kervan-web manifest");
    assert.match(runCheck(root).stderr, /DRIFT: kervan-web\/Cargo.toml/);
  });

  test("a stale kervan-desktop Cargo.toml version is reported as drift", () => {
    const root = makeTree();
    fs.writeFileSync(
      path.join(root, "kervan-desktop/Cargo.toml"),
      '[package]\nname = "kervan-desktop"\nversion = "0.0.1"\n',
    );
    assertDrift(root, "stale kervan-desktop manifest");
    assert.match(runCheck(root).stderr, /DRIFT: kervan-desktop\/Cargo.toml/);
  });

  test("a stale tauri.conf.json version is reported as drift", () => {
    const root = makeTree();
    fs.writeFileSync(
      path.join(root, TAURI_CONF),
      `${JSON.stringify({ productName: "Kervan", version: "0.0.1" }, null, 2)}\n`,
    );
    assertDrift(root, "stale tauri.conf.json");
    assert.match(
      runCheck(root).stderr,
      /DRIFT: kervan-desktop\/tauri\.conf\.json/,
    );
  });

  test("a missing root version is reported as drift", () => {
    const root = makeTree();
    writeLock(root, (lock) => {
      for (const k of LOCK_KEYS) lock.packages[k] = { version: VERSION };
      delete lock.packages[""].version;
    });
    assertDrift(root, "missing root version");
  });

  test("a null root version is reported as drift", () => {
    const root = makeTree();
    writeLock(root, (lock) => {
      for (const k of LOCK_KEYS) lock.packages[k] = { version: VERSION };
      lock.packages[""].version = null;
    });
    assertDrift(root, "null root version");
  });

  test("a non-string root version is reported as drift", () => {
    const root = makeTree();
    writeLock(root, (lock) => {
      for (const k of LOCK_KEYS) lock.packages[k] = { version: VERSION };
      lock.packages[""].version = 123;
    });
    assertDrift(root, "numeric root version");
  });

  test("a missing workspace entry is reported as drift", () => {
    const root = makeTree();
    writeLock(root, (lock) => {
      for (const k of LOCK_KEYS) lock.packages[k] = { version: VERSION };
      delete lock.packages["gateways/web"];
    });
    assertDrift(root, "missing workspace entry");
  });
});
