import assert from "node:assert/strict";
import * as path from "node:path";
import { test } from "node:test";
import {
  brandEnv,
  brandHomeOpt,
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

/** Run `fn` with the three home env vars replaced by the given values. */
function withHomeEnv(
  env: {
    home?: string | null;
    userprofile?: string | null;
    kervan?: string | null;
  },
  fn: () => void,
): void {
  const saved = {
    home: process.env.HOME,
    userprofile: process.env.USERPROFILE,
    kervan: process.env.KERVAN_HOME,
  };
  const set = (key: string, value: string | null | undefined) => {
    if (value === null || value === undefined) delete process.env[key];
    else process.env[key] = value;
  };
  set("HOME", env.home);
  set("USERPROFILE", env.userprofile);
  set("KERVAN_HOME", env.kervan);
  try {
    fn();
  } finally {
    set("HOME", saved.home);
    set("USERPROFILE", saved.userprofile);
    set("KERVAN_HOME", saved.kervan);
  }
}

test("brandHomeOpt falls through to HOME_DIR_NAME under the user home", () => {
  withHomeEnv({ home: "/home/operator" }, () => {
    assert.equal(brandHomeOpt(), path.join("/home/operator", ".kervan"));
  });
});

test("brandHomeOpt honors a trimmed KERVAN_HOME override", () => {
  withHomeEnv(
    { home: "/home/operator", kervan: "  /tmp/brand-home-test  " },
    () => {
      assert.equal(brandHomeOpt(), "/tmp/brand-home-test");
    },
  );
});

test("brandHomeOpt treats blank values as unset", () => {
  // `KERVAN_HOME=""` / `HOME="   "` (systemd `Environment=HOME=`, some CI
  // images) used to resolve a relative `.kervan`; they mean "unset" (#669).
  withHomeEnv({ home: "", kervan: "" }, () => {
    assert.equal(brandHomeOpt(), null);
  });
  withHomeEnv({ home: "   ", kervan: "  " }, () => {
    assert.equal(brandHomeOpt(), null);
  });
});

test("brandHomeOpt resolves null with no state root (never a cwd-relative root)", () => {
  // Regression (#669): the old resolver ended in `os.homedir() || "."`, which
  // fabricated a home from the passwd entry or from the process cwd — exactly
  // the fallback the Rust resolver deleted.
  withHomeEnv({ home: null, userprofile: null, kervan: null }, () => {
    assert.equal(brandHomeOpt(), null);
  });
});

test("brandHomeOpt falls back to USERPROFILE when HOME is unset", () => {
  withHomeEnv({ home: null, userprofile: "C:\\Users\\operator" }, () => {
    assert.equal(
      brandHomeOpt(),
      path.join("C:\\Users\\operator", HOME_DIR_NAME),
    );
  });
});
