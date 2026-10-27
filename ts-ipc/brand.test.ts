import assert from "node:assert/strict";
import * as os from "node:os";
import * as path from "node:path";
import { test } from "node:test";
import {
  brandEnv,
  brandHome,
  BRAND_NAME,
  ENV_PREFIX,
  HOME_DIR_NAME,
  SOCKET_NAME,
} from "./brand.js";

// Rebrand Phase A pin: the brand module carries the OLD ("kervan") values.
// Phase B flips them HERE and these assertions move with them.
test("brand module pins the old-value brand strings", () => {
  assert.equal(BRAND_NAME, "kervan");
  assert.equal(HOME_DIR_NAME, ".kervan");
  assert.equal(ENV_PREFIX, "KERVAN_");
  assert.equal(SOCKET_NAME, "kervan.sock");
});

test("brandEnv resolves the old env prefix", () => {
  assert.equal(brandEnv("HOME"), "KERVAN_HOME");
  assert.equal(brandEnv("CONFIG_PATH"), "KERVAN_CONFIG_PATH");
});

test("brandHome default falls back to HOME_DIR_NAME under the user home", () => {
  const savedHome = process.env.KERVAN_HOME;
  delete process.env.KERVAN_HOME;
  try {
    const expectedFallback =
      process.env.HOME || process.env.USERPROFILE || os.homedir() || ".";
    assert.equal(brandHome(), path.join(expectedFallback, ".kervan"));
  } finally {
    if (savedHome !== undefined) process.env.KERVAN_HOME = savedHome;
  }
});

test("brandHome honors a trimmed KERVAN_HOME override", () => {
  const savedHome = process.env.KERVAN_HOME;
  process.env.KERVAN_HOME = "  /tmp/brand-home-test  ";
  try {
    assert.equal(brandHome(), "/tmp/brand-home-test");
  } finally {
    if (savedHome !== undefined) process.env.KERVAN_HOME = savedHome;
    else delete process.env.KERVAN_HOME;
  }
});
