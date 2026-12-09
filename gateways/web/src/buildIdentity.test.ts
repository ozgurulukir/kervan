import { describe, test } from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import {
  buildIdentityLine,
  logStartupIdentity,
  moduleDir,
  newerModules,
  nearestPackageVersion,
  startStalenessWatch,
  warnIfModulesNewerThanProcessStart,
} from "./buildIdentity.js";

/** A tempdir whose files can carry faked mtimes (hermetic: nothing real). */
function scratch(): string {
  return fs.realpathSync(
    fs.mkdtempSync(path.join(os.tmpdir(), "kervan-buildid-")),
  );
}

const PAST = new Date(0); // epoch: older than any conceivable process start
const FUTURE = new Date(Date.now() + 600_000); // newer than any process start

function writeWithMtime(file: string, mtime: Date): void {
  fs.mkdirSync(path.dirname(file), { recursive: true });
  fs.writeFileSync(file, "// test module\n");
  fs.utimesSync(file, mtime, mtime);
}

describe("gateway build identity (#952)", () => {
  test("moduleDir is the directory of the module URL", () => {
    const dir = scratch();
    const file = path.join(dir, "sub", "mod.ts");
    writeWithMtime(file, PAST);
    assert.equal(moduleDir(`file://${file}`), path.join(dir, "sub"));
    fs.rmSync(dir, { recursive: true, force: true });
  });

  test("nearestPackageVersion walks upward from the start directory", () => {
    const root = scratch();
    const deep = path.join(root, "pkg", "a", "b", "c");
    fs.mkdirSync(deep, { recursive: true });
    fs.writeFileSync(
      path.join(root, "pkg", "package.json"),
      JSON.stringify({ name: "kervan-web", version: "2026.12.0" }),
    );
    assert.equal(nearestPackageVersion(deep), "2026.12.0");
    // A versionless nearest file is skipped in favor of the parent's.
    fs.writeFileSync(path.join(deep, "package.json"), "{}");
    assert.equal(nearestPackageVersion(deep), "2026.12.0");
    fs.rmSync(root, { recursive: true, force: true });
  });

  test("nearestPackageVersion returns null with no package.json anywhere", () => {
    const dir = scratch();
    assert.equal(nearestPackageVersion(dir), null);
    fs.rmSync(dir, { recursive: true, force: true });
  });

  test("buildIdentityLine pairs the build version with its start time", () => {
    const root = scratch();
    fs.writeFileSync(
      path.join(root, "package.json"),
      JSON.stringify({ version: "9.9.9-test" }),
    );
    const line = buildIdentityLine(
      `file://${path.join(root, "src", "server.ts")}`,
      new Date(0),
    );
    assert.match(line, /^kervan-web build 9\.9\.9-test, started /);
    assert.match(line, /1970-01-01T00:00:0/);
    fs.rmSync(root, { recursive: true, force: true });
  });

  test("buildIdentityLine says `unknown` rather than guessing a version", () => {
    const dir = scratch();
    assert.match(
      buildIdentityLine(`file://${path.join(dir, "server.ts")}`, new Date(0)),
      /build unknown, started /,
    );
    fs.rmSync(dir, { recursive: true, force: true });
  });
});

describe("half-upgrade detection (#952)", () => {
  test("newerModules finds only .ts files newer than the process start", () => {
    const src = path.join(scratch(), "src");
    const older = path.join(src, "older.ts");
    const newer = path.join(src, "nested", "newer.ts");
    const decoy = path.join(src, "decoy.js"); // non-TS: never reported
    writeWithMtime(older, PAST);
    writeWithMtime(newer, FUTURE);
    writeWithMtime(decoy, FUTURE);
    const found = newerModules(src, PAST.getTime() + 1);
    assert.deepEqual(
      found.map((f) => path.relative(src, f)),
      [path.join("nested", "newer.ts")],
    );
    // An empty window reports nothing.
    assert.deepEqual(newerModules(src, FUTURE.getTime() + 1), []);
    fs.rmSync(path.dirname(src), { recursive: true, force: true });
  });

  test("newerModules skips unreadable directories instead of failing", () => {
    // A root the walk cannot read at all answers empty — a diagnostic that
    // must never turn into a startup failure.
    const missing = path.join(scratch(), "does-not-exist");
    assert.deepEqual(newerModules(missing, 0), []);
    fs.rmSync(path.dirname(missing), { recursive: true, force: true });
  });

  test("the warning names the newer files and advises a restart", () => {
    const src = path.join(scratch(), "src");
    const stale = path.join(src, "staleModule.ts");
    writeWithMtime(stale, FUTURE);
    const lines: string[] = [];
    warnIfModulesNewerThanProcessStart(src, (m) => lines.push(m));
    assert.equal(lines.length, 1);
    assert.match(lines[0], /STALE GATEWAY/);
    assert.match(lines[0], /staleModule\.ts/);
    assert.match(lines[0], /restart kervan-web/i);
    fs.rmSync(path.dirname(src), { recursive: true, force: true });
  });

  test("a process whose modules are all older stays silent", () => {
    const src = path.join(scratch(), "src");
    writeWithMtime(path.join(src, "old.ts"), PAST);
    const lines: string[] = [];
    warnIfModulesNewerThanProcessStart(src, (m) => lines.push(m));
    assert.deepEqual(lines, []);
    fs.rmSync(path.dirname(src), { recursive: true, force: true });
  });

  test("logStartupIdentity emits the identity line, then the stale check", () => {
    const root = scratch();
    const src = path.join(root, "src");
    fs.writeFileSync(
      path.join(root, "package.json"),
      JSON.stringify({ version: "3.3.3-test" }),
    );
    writeWithMtime(path.join(src, "fresh.ts"), FUTURE);
    const info: string[] = [];
    const warn: string[] = [];
    logStartupIdentity(
      `file://${path.join(src, "server.ts")}`,
      (m) => info.push(m),
      (m) => warn.push(m),
    );
    assert.equal(info.length, 1);
    assert.match(info[0], /kervan-web build 3\.3\.3-test, started /);
    assert.equal(warn.length, 1);
    assert.match(warn[0], /fresh\.ts/);
    fs.rmSync(root, { recursive: true, force: true });
  });
});

describe("staleness watch (#952 review)", () => {
  test("a module landing mid-run is named on the next tick, once per change", async () => {
    const src = path.join(scratch(), "src");
    const warnings: string[] = [];
    const stop = startStalenessWatch(src, (m) => warnings.push(m), 10);
    // Ticks over a quiet tree log nothing.
    await sleep(30);
    assert.deepEqual(warnings, []);

    // An update lands on disk while the gateway runs: the next tick names
    // it — this is the half-upgrade a startup-only check can never see.
    writeWithMtime(path.join(src, "landed.ts"), FUTURE);
    await sleep(30);
    assert.equal(warnings.length, 1, "the changed set is announced once");
    assert.match(warnings[0], /landed\.ts/);

    // The same set on the next tick is not repeated.
    await sleep(30);
    assert.equal(warnings.length, 1, "an unchanged set stays quiet");

    stop();
    // After the stop, ticks cease entirely.
    writeWithMtime(path.join(src, "after-stop.ts"), FUTURE);
    await sleep(30);
    assert.equal(warnings.length, 1);
    fs.rmSync(path.dirname(src), { recursive: true, force: true });
  });
});

/** A short real wait — the watch is timer-driven, so ticks need a beat. */
function sleep(ms: number): Promise<void> {
  return new Promise((resolve) => setTimeout(resolve, ms));
}
