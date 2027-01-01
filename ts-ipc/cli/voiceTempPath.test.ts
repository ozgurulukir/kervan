/**
 * #1516: the /voice recording path must not be a predictable symlink
 * target in the shared temp root. `createPrivateVoiceWavPath` puts the
 * wav inside a fresh `mkdtemp` (0700) directory, pre-created 0600 with
 * O_EXCL|O_NOFOLLOW, so a local attacker cannot pre-plant a symlink at
 * `kervan-voice-<ms>.wav` for the recorder's O_CREAT|O_TRUNC open to
 * follow into a victim file, and two recordings never collide.
 */
import { describe, test } from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";
import ts from "typescript";

import { createPrivateVoiceWavPath } from "./voiceTempPath.js";

const isWin = process.platform === "win32";

function cleanup(dir: string): void {
  try {
    fs.rmSync(dir, { recursive: true, force: true });
  } catch {}
}

describe("createPrivateVoiceWavPath (#1516)", () => {
  test("creates the wav inside a fresh owner-only temp directory, not the shared temp root", () => {
    const { wavPath, dir } = createPrivateVoiceWavPath();
    try {
      const tmpRoot = fs.realpathSync(os.tmpdir());
      assert.ok(
        fs.realpathSync(dir).startsWith(tmpRoot + path.sep),
        `private dir must live under the temp root, got ${dir}`,
      );
      assert.notEqual(
        path.dirname(wavPath),
        tmpRoot,
        "wav must not sit directly in the shared temp root where a predictable-name symlink can be pre-planted",
      );
      assert.ok(
        path.basename(dir).startsWith("kervan-voice-"),
        `dir keeps the kervan-voice- prefix, got ${dir}`,
      );
      assert.equal(path.dirname(wavPath), dir);
      assert.ok(wavPath.endsWith(".wav"));

      const dirStat = fs.lstatSync(dir);
      assert.ok(dirStat.isDirectory());
      assert.equal(dirStat.isSymbolicLink(), false);
      if (!isWin) {
        assert.equal(
          dirStat.mode & 0o777,
          0o700,
          "mkdtemp dir must be owner-only regardless of umask",
        );
        if (process.getuid) {
          assert.equal(dirStat.uid, process.getuid());
        }
      }

      const fileStat = fs.lstatSync(wavPath);
      assert.ok(fileStat.isFile());
      assert.equal(
        fileStat.isSymbolicLink(),
        false,
        "pre-created wav must be a regular file, never a symlink",
      );
      assert.equal(fileStat.size, 0);
      if (!isWin) {
        assert.equal(
          fileStat.mode & 0o777,
          0o600,
          "pre-created wav must be owner-only",
        );
      }
    } finally {
      cleanup(dir);
    }
  });

  test("successive recordings never collide, even in the same millisecond", () => {
    const a = createPrivateVoiceWavPath();
    const b = createPrivateVoiceWavPath();
    try {
      assert.notEqual(a.dir, b.dir);
      assert.notEqual(a.wavPath, b.wavPath);
    } finally {
      cleanup(a.dir);
      cleanup(b.dir);
    }
  });

  test("honours an injected temp root (hermetic seam)", () => {
    const root = fs.mkdtempSync(path.join(os.tmpdir(), "kervan-voice-root-"));
    try {
      const { wavPath, dir } = createPrivateVoiceWavPath(root);
      assert.ok(fs.realpathSync(dir).startsWith(fs.realpathSync(root)));
      assert.ok(fs.existsSync(wavPath));
    } finally {
      cleanup(root);
    }
  });

  test(
    "a pre-planted symlink at the leaf name inside the temp root is never used (#1516 repro)",
    { skip: isWin },
    () => {
      // The attack: plant a symlink at the predictable old path pointing
      // at a victim file, then run /voice. The fix must not resolve to
      // (and the recorder must never open) that predictable path, so the
      // victim survives untouched.
      const sandbox = fs.mkdtempSync(
        path.join(os.tmpdir(), "kervan-voice-attack-"),
      );
      try {
        const root = path.join(sandbox, "tmp");
        fs.mkdirSync(root);
        const victim = path.join(sandbox, "victim.txt");
        fs.writeFileSync(victim, "victim-owned secret");

        const predictable = path.join(root, `kervan-voice-${Date.now()}.wav`);
        fs.symlinkSync(victim, predictable);

        const { wavPath, dir } = createPrivateVoiceWavPath(root);
        try {
          assert.notEqual(wavPath, predictable);
          assert.equal(
            fs.lstatSync(wavPath).isSymbolicLink(),
            false,
            "created wav must not be the planted symlink",
          );
          // Realpath of the result stays inside the private dir.
          assert.ok(
            fs
              .realpathSync(wavPath)
              .startsWith(fs.realpathSync(dir) + path.sep),
          );
        } finally {
          cleanup(dir);
        }
        assert.equal(fs.readFileSync(victim, "utf-8"), "victim-owned secret");
        assert.equal(fs.readlinkSync(predictable), victim);
      } finally {
        cleanup(sandbox);
      }
    },
  );

  test(
    "refuses to open a planted leaf in a hostile dir (O_EXCL, victim untouched)",
    { skip: isWin },
    () => {
      // Defence in depth: even if an attacker could get a leaf planted
      // inside the would-be private dir, O_EXCL|O_NOFOLLOW must refuse
      // it rather than truncate through it. mkdtemp always returns a
      // fresh dir, so force the branch via the injected fsImpl seam:
      // mkdtempSync is shadowed to return a dir we control with a
      // symlink planted at the fixed leaf name. The helper must throw
      // EEXIST and leave the victim untouched (the pre-existing
      // "happy path" assertion only proved the returned leaf is ours,
      // never that the open refuses).
      const sandbox = fs.mkdtempSync(
        path.join(os.tmpdir(), "kervan-voice-hostile-"),
      );
      try {
        const victim = path.join(sandbox, "victim.txt");
        fs.writeFileSync(victim, "victim-owned secret");
        const hostileDir = path.join(sandbox, "hostile");
        fs.mkdirSync(hostileDir);
        fs.symlinkSync(victim, path.join(hostileDir, "recording.wav"));

        const hostileFs = {
          ...fs,
          mkdtempSync: () => hostileDir,
        } as unknown as typeof fs;
        // Keep the real openSync/closeSync/rmSync from the module.
        hostileFs.openSync = fs.openSync.bind(fs);
        hostileFs.closeSync = fs.closeSync.bind(fs);
        hostileFs.rmSync = fs.rmSync.bind(fs);
        assert.throws(
          () => createPrivateVoiceWavPath(sandbox, hostileFs),
          (err: unknown) => (err as NodeJS.ErrnoException).code === "EEXIST",
          "O_EXCL must refuse the planted symlink leaf",
        );
        assert.equal(fs.readFileSync(victim, "utf-8"), "victim-owned secret");
        // The helper's failure cleanup removed the hostile dir itself
        // (it believes it created it) — that is fine; what matters is
        // the victim was never opened through the symlink.
      } finally {
        cleanup(sandbox);
      }
    },
  );

  test("does not leak the fresh private dir when the leaf open fails", () => {
    // Failure injection via the fsImpl seam: a throwing openSync
    // (ENOSPC/EACCES) after a successful mkdtemp must clean up the dir
    // it just created instead of leaving an empty kervan-voice-* dir
    // behind on every failure.
    const root = fs.mkdtempSync(path.join(os.tmpdir(), "kervan-voice-root-"));
    try {
      const before = fs
        .readdirSync(root)
        .filter((n) => n.startsWith("kervan-voice-"));
      const failingFs = {
        ...fs,
        openSync: () => {
          throw new Error("ENOSPC injected");
        },
      } as unknown as typeof fs;
      assert.throws(
        () => createPrivateVoiceWavPath(root, failingFs),
        /ENOSPC injected/,
      );
      const after = fs
        .readdirSync(root)
        .filter((n) => n.startsWith("kervan-voice-"));
      assert.deepEqual(
        after,
        before,
        "a failed leaf open must not leave an empty private dir behind",
      );
    } finally {
      cleanup(root);
    }
  });

  test("runVoiceInput actually calls createPrivateVoiceWavPath (wiring pin)", () => {
    // Behavioral tests above pin the helper; this AST pin (the
    // failedSubmitWiring.test.ts pattern) fails if a refactor drops
    // the call site and runVoiceInput silently reverts to a
    // predictable path while the helper tests stay green.
    const here = path.dirname(fileURLToPath(import.meta.url));
    const cmdPath = path.join(here, "voiceCommand.ts");
    const source = ts.createSourceFile(
      cmdPath,
      fs.readFileSync(cmdPath, "utf-8"),
      ts.ScriptTarget.Latest,
      true,
    );
    const calls: ts.CallExpression[] = [];
    const walk = (node: ts.Node): void => {
      if (
        ts.isCallExpression(node) &&
        ts.isIdentifier(node.expression) &&
        node.expression.text === "createPrivateVoiceWavPath"
      ) {
        calls.push(node);
      }
      ts.forEachChild(node, walk);
    };
    walk(source);
    assert.ok(
      calls.length >= 1,
      "runVoiceInput must call createPrivateVoiceWavPath() to build the recording path",
    );
    // And it must import it from the helper module, not shadow it locally.
    const importsHelper = source.statements.some(
      (s) =>
        ts.isImportDeclaration(s) &&
        s.moduleSpecifier.getText(source) === '"./voiceTempPath.js"',
    );
    assert.ok(
      importsHelper,
      "voiceCommand.ts must import createPrivateVoiceWavPath from ./voiceTempPath.js",
    );
  });
});
