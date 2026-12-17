// Guards the single Node version pin — `node --test scripts/node-pin.test.mjs`
//
// `.nvmrc` is the pin for development, CI and the sandbox image. The root
// `package.json` `engines.node` remains a *compatibility floor* for end users,
// not a second pin; the test proves the pinned version satisfies that floor.

import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { describe, test } from "node:test";

const ROOT = path.resolve(import.meta.dirname, "..");
const read = (name) => fs.readFileSync(path.join(ROOT, name), "utf8");

const PIN = read(".nvmrc").trim();
const CI = read(".github/workflows/ci.yml");
const DOCKERFILE = read("deploy/Dockerfile.sandbox");
const SANDBOX = read("scripts/build-sandbox.sh");
const PACKAGE = JSON.parse(read("package.json"));

/** True when `actual` is at least the `>=x.y.z` floor. */
export function meetsFloor(actual, floor) {
  const match = floor.match(/^>=(\d+)\.(\d+)\.(\d+)$/);
  assert.ok(match, `unsupported engines.node floor: ${floor}`);
  const want = match.slice(1).map(Number);
  const got = actual
    .match(/^(\d+)\.(\d+)\.(\d+)$/)
    ?.slice(1)
    .map(Number);
  assert.ok(got, `not an exact Node pin: ${actual}`);
  for (let i = 0; i < 3; i += 1) {
    if (got[i] !== want[i]) return got[i] > want[i];
  }
  return true;
}

describe(".nvmrc is the single Node pin", () => {
  test("the pin is an exact version and satisfies the engines floor", () => {
    assert.match(PIN, /^\d+\.\d+\.\d+$/);
    assert.equal(meetsFloor(PIN, PACKAGE.engines.node), true);
  });

  test("every CI Node setup reads the pin rather than a literal", () => {
    const setups = CI.match(/uses:\s+actions\/setup-node@/g) ?? [];
    const pins = CI.match(/node-version-file:\s*\.nvmrc/g) ?? [];
    assert.ok(setups.length > 0, "no setup-node steps found");
    assert.equal(pins.length, setups.length);
    assert.doesNotMatch(CI, /^\s*node-version:\s/m);
  });

  test("the sandbox image and its build script use the same pin", () => {
    assert.match(DOCKERFILE, new RegExp(`^ARG NODE_VERSION=${PIN}$`, "m"));
    assert.match(SANDBOX, new RegExp(`^NODE_VERSION="${PIN}"$`, "m"));
  });

  test("contributor docs name the pin file", () => {
    assert.match(read("CONTRIBUTING.md"), /`\.nvmrc`/);
  });

  test("the floor comparison catches a pin below the floor", () => {
    assert.equal(meetsFloor("22.18.0", ">=22.19.0"), false);
    assert.equal(meetsFloor("24.20.0", ">=22.19.0"), true);
  });
});
