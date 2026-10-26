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

// Rebrand Phase A pin: the brand module carries the OLD ("baoclaw") values.
// Phase B flips them HERE and these assertions move with them.
test("brand module pins the old-value brand strings", () => {
  assert.equal(BRAND_NAME, "baoclaw");
  assert.equal(HOME_DIR_NAME, ".baoclaw");
  assert.equal(ENV_PREFIX, "BAOCLAW_");
  assert.equal(SOCKET_NAME, "baoclaw.sock");
});

test("brandEnv resolves the old env prefix", () => {
  assert.equal(brandEnv("HOME"), "BAOCLAW_HOME");
  assert.equal(brandEnv("CONFIG_PATH"), "BAOCLAW_CONFIG_PATH");
});

test("brandHome default falls back to HOME_DIR_NAME under the user home", () => {
  const savedHome = process.env.BAOCLAW_HOME;
  delete process.env.BAOCLAW_HOME;
  try {
    const expectedFallback =
      process.env.HOME || process.env.USERPROFILE || os.homedir() || ".";
    assert.equal(brandHome(), path.join(expectedFallback, ".baoclaw"));
  } finally {
    if (savedHome !== undefined) process.env.BAOCLAW_HOME = savedHome;
  }
});

test("brandHome honors a trimmed BAOCLAW_HOME override", () => {
  const savedHome = process.env.BAOCLAW_HOME;
  process.env.BAOCLAW_HOME = "  /tmp/brand-home-test  ";
  try {
    assert.equal(brandHome(), "/tmp/brand-home-test");
  } finally {
    if (savedHome !== undefined) process.env.BAOCLAW_HOME = savedHome;
    else delete process.env.BAOCLAW_HOME;
  }
});
