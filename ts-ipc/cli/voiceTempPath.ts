/**
 * Private temp path for the `/voice` recording file (#1516).
 *
 * The old `kervan-voice-${Date.now()}.wav` directly in `os.tmpdir()` was
 * predictable to the millisecond, so a local attacker on a shared /tmp
 * could pre-plant a symlink there pointing at a victim file (e.g.
 * `~/.kervan/config.json`) and the recorder's `O_CREAT|O_TRUNC` open
 * would follow it and clobber the target. `mkdtempSync` generates an
 * unguessable 0700 directory (mode 0700 regardless of umask) that other
 * users cannot traverse; inside it the leaf name is fixed and
 * unguessable-by-containment, and `O_EXCL|O_NOFOLLOW` refuses any leaf
 * planted there. Pre-creating the empty file means the recorder opens an
 * existing owner-only regular file inside the private dir instead of
 * creating one at a predictable public path.
 */

import * as path from "path";
import * as fs from "fs";
import * as os from "os";

export function createPrivateVoiceWavPath(
  tmpRoot: string = os.tmpdir(),
  fsImpl: typeof fs = fs,
): { wavPath: string; dir: string } {
  const dir = fsImpl.mkdtempSync(path.join(tmpRoot, "kervan-voice-"));
  const wavPath = path.join(dir, "recording.wav");
  const flags =
    fsImpl.constants.O_WRONLY |
    fsImpl.constants.O_CREAT |
    fsImpl.constants.O_EXCL |
    (fsImpl.constants.O_NOFOLLOW ?? 0);
  try {
    const fd = fsImpl.openSync(wavPath, flags, 0o600);
    fsImpl.closeSync(fd);
  } catch (err) {
    // Don't leak the fresh private dir when the leaf open fails
    // (disk full, permission, EEXIST from a planted leaf).
    try {
      fsImpl.rmSync(dir, { recursive: true, force: true });
    } catch {}
    throw err;
  }
  return { wavPath, dir };
}
