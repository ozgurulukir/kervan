import assert from "node:assert/strict";
import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import { test } from "node:test";
import {
  AUTH_DIR_NAME,
  CREDS_FILE_NAME,
  adoptLegacyAuthDir,
  enableFileLogging,
  authDirPath,
  hasCredentials,
  legacyAuthDirPath,
  logFilePath,
  pidFilePath,
  prepareStateRoot,
  removePidFileAt,
  writePidFileAt,
  requireAuthDir,
  requireStateRoot,
} from "./stateRoot.js";

/** A state root and a real home in separate tempdirs, cleaned up afterwards. */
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

// The directory name is migration surface: a rename would silently orphan every
// existing install, so pin the literal instead of comparing the constant to itself.
test("the credential directory keeps its historical name", () => {
  assert.equal(AUTH_DIR_NAME, "whatsapp-auth");
  assert.equal(CREDS_FILE_NAME, "creds.json");
});

test("every path hangs off the state root, never the real home", () => {
  withDirs(({ root, home }) => {
    const seams = { resolve: () => root, userHome: () => home };
    assert.equal(pidFilePath(seams), path.join(root, "whatsapp-gateway.pid"));
    assert.equal(
      logFilePath(seams),
      path.join(root, "logs", "kervan-whatsapp.log"),
    );
    assert.equal(authDirPath(seams), path.join(root, "whatsapp-auth"));
    assert.equal(
      legacyAuthDirPath(seams),
      path.join(home, ".kervan", "whatsapp-auth"),
    );
  });
});

// The wiring this module exists for: with no seam injected, the paths must follow
// the ambient resolver, not a hardcoded home (#705).
test("with no seam injected the paths follow KERVAN_HOME", () => {
  const base = fs.mkdtempSync(path.join(os.tmpdir(), "kervan-wa-env-"));
  const saved = {
    home: process.env.HOME,
    userprofile: process.env.USERPROFILE,
    kervan: process.env.KERVAN_HOME,
  };
  try {
    process.env.KERVAN_HOME = base;
    assert.equal(authDirPath(), path.join(base, "whatsapp-auth"));
    assert.equal(pidFilePath(), path.join(base, "whatsapp-gateway.pid"));
    // Blank means unset, so the resolver falls through rather than rooting at "".
    process.env.KERVAN_HOME = "   ";
    process.env.HOME = "/home/operator";
    assert.equal(
      authDirPath(),
      path.join("/home/operator", ".kervan", AUTH_DIR_NAME),
    );
  } finally {
    for (const [key, value] of Object.entries({
      HOME: saved.home,
      USERPROFILE: saved.userprofile,
      KERVAN_HOME: saved.kervan,
    })) {
      if (value === undefined) delete process.env[key];
      else process.env[key] = value;
    }
    fs.rmSync(base, { recursive: true, force: true });
  }
});

test("no state root means no path, and a named refusal", () => {
  const seams = { resolve: () => null, userHome: () => "/home/o" };
  assert.equal(pidFilePath(seams), null);
  assert.equal(logFilePath(seams), null);
  assert.equal(authDirPath(seams), null);
  // A constructor gets an exception, never a process kill.
  assert.throws(() => requireAuthDir(seams), /No state root/);
});

test("requireStateRoot exits 1 through the injected hook", () => {
  const exits: number[] = [];
  const seams = {
    resolve: () => null,
    exit: (code: number) => {
      exits.push(code);
      throw new Error(`exit ${code}`);
    },
  };
  assert.throws(() => requireStateRoot(seams), /exit 1/);
  assert.deepEqual(exits, [1]);
  withDirs(({ root }) => {
    assert.doesNotThrow(() => requireStateRoot({ resolve: () => root }));
  });
});

// The migration that makes this a no-relink change: the credentials a pre-#705
// release wrote in the real home are moved, not abandoned or copied.
test("adopts pre-#705 credentials by moving them into the state root", () => {
  withDirs(({ root, home }) => {
    const legacy = path.join(home, ".kervan", AUTH_DIR_NAME);
    seedCredentials(legacy);
    const notices: string[] = [];
    adoptLegacyAuthDir({
      resolve: () => root,
      userHome: () => home,
      warn: (line: string) => notices.push(line),
    });
    const target = path.join(root, AUTH_DIR_NAME);
    assert.ok(fs.existsSync(path.join(target, "creds.json")));
    assert.equal(fs.existsSync(legacy), false, "moved, not copied");
    assert.equal(notices.length, 1);
    assert.match(notices[0]!, /Adopted the WhatsApp credentials/);
  });
});

test("never touches credentials the state root already has", () => {
  withDirs(({ root, home }) => {
    seedCredentials(path.join(root, AUTH_DIR_NAME));
    seedCredentials(path.join(home, ".kervan", AUTH_DIR_NAME));
    const notices: string[] = [];
    adoptLegacyAuthDir({
      resolve: () => root,
      userHome: () => home,
      warn: (line: string) => notices.push(line),
    });
    assert.ok(fs.existsSync(path.join(home, ".kervan", AUTH_DIR_NAME)));
    assert.deepEqual(notices, []);
  });
});

// An auth directory the gateway created on an earlier run holds no session, so it
// must not shadow a legacy one — otherwise a cross-filesystem migration is lost
// after a single start and never retried.
test("an empty state-root auth dir does not block adoption", () => {
  withDirs(({ root, home }) => {
    fs.mkdirSync(path.join(root, AUTH_DIR_NAME)); // created by a previous start
    seedCredentials(path.join(home, ".kervan", AUTH_DIR_NAME));
    const notices: string[] = [];
    adoptLegacyAuthDir({
      resolve: () => root,
      userHome: () => home,
      warn: (line: string) => notices.push(line),
    });
    assert.ok(
      fs.existsSync(path.join(root, AUTH_DIR_NAME, "creds.json")),
      "the legacy session must be adopted despite the empty directory",
    );
    assert.match(notices[0]!, /Adopted the WhatsApp credentials/);
  });
});

// A cross-device state root cannot be renamed into: say so, never silently fall
// back, and keep warning on every start until the operator resolves it.
test("reports a cross-filesystem legacy dir, and retries it next start", () => {
  withDirs(({ root, home }) => {
    const legacy = path.join(home, ".kervan", AUTH_DIR_NAME);
    seedCredentials(legacy);
    const notices: string[] = [];
    const failing = {
      resolve: () => root,
      userHome: () => home,
      warn: (line: string) => notices.push(line),
      rename: () => {
        const err = new Error("cross-device link") as NodeJS.ErrnoException;
        err.code = "EXDEV";
        throw err;
      },
    };
    adoptLegacyAuthDir(failing);
    assert.ok(fs.existsSync(path.join(legacy, "creds.json")));
    assert.equal(fs.existsSync(path.join(root, AUTH_DIR_NAME)), false);
    assert.match(notices[0]!, /another filesystem/);
    assert.match(notices[0]!, /Re-link the device/);
    assert.ok(notices[0]!.includes(legacy));
    // Second start: still not adopted, so it is reported again (no silent skip).
    adoptLegacyAuthDir(failing);
    assert.equal(notices.length, 2);
  });
});

test("a non-EXDEV rename failure keeps the credentials and reports it", () => {
  withDirs(({ root, home }) => {
    const legacy = path.join(home, ".kervan", AUTH_DIR_NAME);
    seedCredentials(legacy);
    const notices: string[] = [];
    adoptLegacyAuthDir({
      resolve: () => root,
      userHome: () => home,
      warn: (line: string) => notices.push(line),
      rename: () => {
        const err = new Error("denied") as NodeJS.ErrnoException;
        err.code = "EACCES";
        throw err;
      },
    });
    assert.ok(fs.existsSync(path.join(legacy, "creds.json")));
    assert.match(notices[0]!, /EACCES/);
  });
});

test("a symlinked destination prefix is refused before any move", () => {
  withDirs(({ home }) => {
    const base = fs.mkdtempSync(path.join(os.tmpdir(), "kervan-wa-link-"));
    try {
      const linked = path.join(base, "state-link");
      fs.symlinkSync(home, linked); // the "state root" is a symlink to the home
      seedCredentials(path.join(home, ".kervan", AUTH_DIR_NAME));
      assert.throws(
        () =>
          adoptLegacyAuthDir({
            resolve: () => linked,
            userHome: () => home,
            warn: () => {},
          }),
        /symbolic link/,
      );
      assert.ok(
        fs.existsSync(path.join(home, ".kervan", AUTH_DIR_NAME, "creds.json")),
        "nothing may be moved when the destination prefix is a symlink",
      );
    } finally {
      fs.rmSync(base, { recursive: true, force: true });
    }
  });
});

test("no legacy directory means no migration work", () => {
  withDirs(({ root, home }) => {
    const notices: string[] = [];
    adoptLegacyAuthDir({
      resolve: () => root,
      userHome: () => home,
      warn: (line: string) => notices.push(line),
    });
    assert.equal(fs.existsSync(path.join(root, AUTH_DIR_NAME)), false);
    assert.deepEqual(notices, []);
    assert.equal(hasCredentials(path.join(root, AUTH_DIR_NAME), {}), false);
  });
});

test("prepareStateRoot refuses a rootless host before it logs anything", () => {
  const exit = (code: number) => {
    throw new Error(`exit ${code}`);
  };
  assert.throws(
    () => prepareStateRoot({ resolve: () => null, userHome: () => null, exit }),
    /exit 1/,
  );
});

// POSIX permission bits do not exist on Windows: `statSync().mode` reports 0o666
// for every file and directory there, so asserting on them would check the
// platform rather than the code. The mode cases below report a skip WITH that
// reason instead of vanishing, and still run on Linux and macOS.
const posixModesMeasureable = process.platform !== "win32";

test("writePidFileAt overwrites a pid file an older release wrote", () => {
  withDirs(({ root }) => {
    const file = path.join(root, "whatsapp-gateway.pid");
    writePidFileAt(file, { pid: 1 });
    writePidFileAt(file, { pid: 2 });
    assert.equal(JSON.parse(fs.readFileSync(file, "utf8")).pid, 2);

    removePidFileAt(file);
    assert.equal(fs.existsSync(file), false);
    removePidFileAt(file); // already gone: not an error
  });
});
test("writePidFileAt tightens the pid file to 0600", (t) => {
  if (!posixModesMeasureable) {
    t.skip(
      "Windows synthesizes POSIX mode bits - every file reports 0o666 - so 0600 is not measurable there",
    );
    return;
  }
  withDirs(({ root }) => {
    const file = path.join(root, "whatsapp-gateway.pid");
    writePidFileAt(file, { pid: 1 });
    assert.equal(fs.statSync(file).mode & 0o777, 0o600);

    // `mode` applies only at creation, so the writer has to tighten a file an
    // older release left 0644 - it names the phone number and session id.
    fs.chmodSync(file, 0o644);
    writePidFileAt(file, { pid: 2 });
    assert.equal(fs.statSync(file).mode & 0o777, 0o600);
  });
});
test("enableFileLogging installs the pointer through the seam", () => {
  // The seam is what keeps the process-global `setLogFile` out of tests; without
  // this assertion, dropping it (`setLogFile(file)` unconditionally) is invisible.
  withDirs(({ root }) => {
    const seen: string[] = [];
    const file = enableFileLogging({
      resolve: () => root,
      logSink: (f) => seen.push(f),
    });
    assert.equal(file, path.join(root, "logs", "kervan-whatsapp.log"));
    assert.deepEqual(seen, [file]);
  });
});

test("prepareStateRoot adopts, then logs into the file /gateway reports", () => {
  withDirs(({ root, home }) => {
    const legacy = path.join(home, ".kervan", AUTH_DIR_NAME);
    fs.mkdirSync(legacy, { recursive: true });
    fs.writeFileSync(path.join(legacy, CREDS_FILE_NAME), "{}");

    // No `warn` seam: the notice goes through the logger, which is the point —
    // an operator has to be able to find the adoption in the log afterwards.
    const file = prepareStateRoot({
      resolve: () => root,
      userHome: () => home,
    });

    assert.equal(file, path.join(root, "logs", "kervan-whatsapp.log"));
    assert.ok(hasCredentials(path.join(root, AUTH_DIR_NAME)));
    assert.equal(fs.existsSync(legacy), false);
    assert.match(
      fs.readFileSync(file as string, "utf8"),
      /Adopted the WhatsApp credentials/,
    );
    // The 0700 assertion below lives in its own case: Windows cannot express
    // it, and skipping it here would have skipped the adoption checks too.
  });
});

test("prepareStateRoot creates the log directory 0700", (t) => {
  if (!posixModesMeasureable) {
    t.skip(
      "Windows synthesizes POSIX mode bits - every directory reports 0o666 - so 0700 is not measurable there",
    );
    return;
  }
  withDirs(({ root, home }) => {
    prepareStateRoot({ resolve: () => root, userHome: () => home });
    assert.equal(fs.statSync(path.join(root, "logs")).mode & 0o777, 0o700);
  });
});
