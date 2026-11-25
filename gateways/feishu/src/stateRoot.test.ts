import assert from "node:assert/strict";
import * as path from "node:path";
import { test } from "node:test";
import {
  LOG_FILE_NAME,
  logFilePath,
  pidFilePath,
  requireStateRoot,
} from "./stateRoot.js";

/** Run `fn` with the three home env vars replaced by the given values. */
function withHomeEnv(
  env: { home?: string; userprofile?: string; kervan?: string },
  fn: () => void,
): void {
  const saved = {
    home: process.env.HOME,
    userprofile: process.env.USERPROFILE,
    kervan: process.env.KERVAN_HOME,
  };
  const set = (key: string, value: string | undefined) => {
    if (value === undefined) delete process.env[key];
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

test("pid and log paths follow the state root", () => {
  withHomeEnv({ kervan: "/srv/kervan" }, () => {
    assert.equal(pidFilePath(), path.join("/srv/kervan", "feishu-gateway.pid"));
    assert.equal(
      logFilePath(),
      path.join("/srv/kervan", "logs", LOG_FILE_NAME),
    );
  });
  withHomeEnv({ home: "/home/operator" }, () => {
    assert.equal(
      pidFilePath(),
      path.join("/home/operator", ".kervan", "feishu-gateway.pid"),
    );
  });
});

// Regression (#669): `HOME || "/tmp"` put both paths in `/tmp/.kervan` — the
// pre-#669 fallback a local attacker can pre-create with symlinks. With no root
// there must be no path at all.
test("no state root leaves both paths null, never /tmp or the cwd", () => {
  withHomeEnv({ home: "   ", userprofile: "", kervan: "" }, () => {
    assert.equal(pidFilePath(), null);
    assert.equal(logFilePath(), null);
  });
});

test("requireStateRoot refuses with no root and stays quiet with one", () => {
  const logged: string[] = [];
  const exits: number[] = [];
  const seams = {
    resolve: () => null,
    exit: (code: number) => {
      exits.push(code);
      throw new Error(`exit ${code}`);
    },
  };
  assert.throws(() => requireStateRoot((l) => logged.push(l), seams), /exit 1/);
  assert.deepEqual(exits, [1]);
  assert.equal(logged.length, 1);
  assert.match(logged[0]!, /no state root/i);

  assert.doesNotThrow(() =>
    requireStateRoot((l) => logged.push(l), { resolve: () => "/srv/kervan" }),
  );
  assert.equal(logged.length, 1);
});
