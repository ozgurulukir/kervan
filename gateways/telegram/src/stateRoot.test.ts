import assert from "node:assert/strict";
import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import { test } from "node:test";
import { pidFilePath, recordPidFile, unlinkPidFile } from "./stateRoot.js";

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

test("pidFilePath follows the state root", () => {
  withHomeEnv({ kervan: "/srv/kervan" }, () => {
    assert.equal(
      pidFilePath(),
      path.join("/srv/kervan", "telegram-gateway.pid"),
    );
  });
  withHomeEnv({ home: "/home/operator" }, () => {
    assert.equal(
      pidFilePath(),
      path.join("/home/operator", ".kervan", "telegram-gateway.pid"),
    );
  });
});

// Regression (#669): the pid path must never be invented. An empty base, a
// `/tmp` fallback or the cwd would put the pid somewhere `/telegram stop` — and
// any other local process — can pre-create.
test("pidFilePath is null with no state root", () => {
  withHomeEnv({ home: "   ", userprofile: "", kervan: "" }, () => {
    assert.equal(pidFilePath(), null);
  });
});

test("recordPidFile refuses to run with no state root", () => {
  const exits: number[] = [];
  assert.throws(
    () =>
      recordPidFile(
        { pid: process.pid },
        {
          resolve: () => null,
          exit: (code: number) => {
            exits.push(code);
            throw new Error(`exit ${code}`);
          },
        },
      ),
    /exit 1/,
  );
  assert.deepEqual(exits, [1]);
});

test("recordPidFile writes under the injected root and unlink removes it", () => {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), "kervan-tg-state-"));
  try {
    const seams = { resolve: () => root };
    recordPidFile({ pid: 4242 }, seams);
    const file = path.join(root, "telegram-gateway.pid");
    assert.deepEqual(JSON.parse(fs.readFileSync(file, "utf-8")), {
      pid: 4242,
    });
    unlinkPidFile(seams);
    assert.equal(fs.existsSync(file), false);
    // A second unlink is a no-op, not a crash.
    unlinkPidFile(seams);
  } finally {
    fs.rmSync(root, { recursive: true, force: true });
  }
});
