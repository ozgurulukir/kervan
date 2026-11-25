import assert from "node:assert/strict";
import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import { test } from "node:test";
import {
  AUTH_DIR_NAME,
  authDirPath,
  legacyAuthDirPath,
  logFilePath,
  pidFilePath,
  requireAuthDir,
  requirePidFile,
} from "./stateRoot.js";

/** A root and a real home in separate tempdirs, cleaned up afterwards. */
function withDirs(fn: (dirs: { root: string; home: string }) => void): void {
  const base = fs.mkdtempSync(path.join(os.tmpdir(), "kervan-wa-state-"));
  const root = path.join(base, "state");
  const home = path.join(base, "home");
  fs.mkdirSync(root);
  fs.mkdirSync(home);
  try {
    fn({ root, home });
  } finally {
    fs.rmSync(base, { recursive: true, force: true });
  }
}

/** Write a fake Baileys credential file into `dir`. */
function seedCredentials(dir: string): void {
  fs.mkdirSync(dir, { recursive: true });
  fs.writeFileSync(path.join(dir, "creds.json"), '{"me":{"id":"123"}}');
}

test("every path hangs off the state root, never the real home", () => {
  withDirs(({ root, home }) => {
    const seams = { resolve: () => root, userHome: () => home };
    assert.equal(pidFilePath(seams), path.join(root, "whatsapp-gateway.pid"));
    assert.equal(
      logFilePath(seams),
      path.join(root, "logs", "kervan-whatsapp.log"),
    );
    assert.equal(authDirPath(seams), path.join(root, AUTH_DIR_NAME));
    assert.equal(
      legacyAuthDirPath(seams),
      path.join(home, ".kervan", AUTH_DIR_NAME),
    );
  });
});

// Regression (#669): no root must yield no path at all — never `/tmp`, never the
// cwd, and never the credentials of whatever `.kervan` the process happens to see.
test("no state root means no path", () => {
  const seams = { resolve: () => null, userHome: () => "/home/o" };
  assert.equal(pidFilePath(seams), null);
  assert.equal(logFilePath(seams), null);
  assert.equal(authDirPath(seams), null);
});

test("requirePidFile refuses rootless and returns the path otherwise", () => {
  const exits: number[] = [];
  const refusing = {
    resolve: () => null,
    exit: (code: number) => {
      exits.push(code);
      throw new Error(`exit ${code}`);
    },
  };
  assert.throws(() => requirePidFile(refusing), /exit 1/);
  assert.deepEqual(exits, [1]);
  withDirs(({ root }) => {
    assert.equal(
      requirePidFile({ resolve: () => root }),
      path.join(root, "whatsapp-gateway.pid"),
    );
  });
});

// The migration that makes (a) a no-relink change: the credentials a pre-#669
// release wrote in the real home are moved, not abandoned or copied.
test("adopts pre-#669 credentials by moving them into the state root", () => {
  withDirs(({ root, home }) => {
    const legacy = path.join(home, ".kervan", AUTH_DIR_NAME);
    seedCredentials(legacy);
    const notices: string[] = [];
    const dir = requireAuthDir({
      resolve: () => root,
      userHome: () => home,
      warn: (line: string) => notices.push(line),
    });
    assert.equal(dir, path.join(root, AUTH_DIR_NAME));
    assert.ok(fs.existsSync(path.join(dir, "creds.json")));
    assert.equal(
      fs.existsSync(legacy),
      false,
      "legacy dir must be moved, not copied",
    );
    assert.equal(notices.length, 1);
    assert.match(notices[0]!, /Adopted the WhatsApp credentials/);
  });
});

test("never deletes or overrides credentials the state root already has", () => {
  withDirs(({ root, home }) => {
    seedCredentials(path.join(root, AUTH_DIR_NAME));
    seedCredentials(path.join(home, ".kervan", AUTH_DIR_NAME));
    const notices: string[] = [];
    const dir = requireAuthDir({
      resolve: () => root,
      userHome: () => home,
      warn: (line: string) => notices.push(line),
    });
    assert.equal(dir, path.join(root, AUTH_DIR_NAME));
    assert.ok(fs.existsSync(path.join(home, ".kervan", AUTH_DIR_NAME)));
    assert.deepEqual(notices, [], "no adoption happened, so nothing to report");
  });
});

// A cross-device state root cannot be renamed into: say so, and never silently
// fall back to the legacy directory — two credential roots would split a session.
test("reports a cross-filesystem legacy dir instead of falling back to it", () => {
  withDirs(({ root, home }) => {
    const legacy = path.join(home, ".kervan", AUTH_DIR_NAME);
    seedCredentials(legacy);
    const notices: string[] = [];
    const dir = requireAuthDir({
      resolve: () => root,
      userHome: () => home,
      warn: (line: string) => notices.push(line),
      rename: () => {
        const err = new Error("cross-device link") as NodeJS.ErrnoException;
        err.code = "EXDEV";
        throw err;
      },
    });
    // The credentials stay where they are; the gateway is pointed at the state
    // root (so it asks for a re-link) rather than at a second, legacy root.
    assert.equal(dir, path.join(root, AUTH_DIR_NAME));
    assert.ok(fs.existsSync(path.join(legacy, "creds.json")));
    assert.equal(fs.existsSync(dir), false);
    assert.equal(notices.length, 1);
    assert.match(notices[0]!, /another filesystem/);
    assert.match(
      notices[0]!,
      new RegExp(legacy.replace(/[.*+?^${}()|[\]\\]/g, "\\$&")),
    );
  });
});

test("no legacy directory means no migration work", () => {
  withDirs(({ root, home }) => {
    const notices: string[] = [];
    const dir = requireAuthDir({
      resolve: () => root,
      userHome: () => home,
      warn: (line: string) => notices.push(line),
    });
    assert.equal(dir, path.join(root, AUTH_DIR_NAME));
    assert.equal(
      fs.existsSync(dir),
      false,
      "the gateway creates it, not the resolver",
    );
    assert.deepEqual(notices, []);
  });
});
