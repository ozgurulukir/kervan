import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import { randomUUID } from "node:crypto";

/** True when `target` equals `root` or lives strictly underneath it. */
function isWithinRoot(target: string, root: string): boolean {
  return target === root || target.startsWith(root + path.sep);
}

/**
 * Resolve `target` with the existing prefix realpath'd, so a symlink planted
 * in an ancestor component cannot smuggle the path outside the temp root
 * even though the leaf itself does not exist yet.
 */
function resolveThroughExisting(target: string): string {
  let prefix = path.resolve(target);
  const missing: string[] = [];
  for (;;) {
    try {
      const real = fs.realpathSync(prefix);
      return path.resolve(real, ...missing.reverse());
    } catch (err) {
      if ((err as NodeJS.ErrnoException).code !== "ENOENT") throw err;
      const parent = path.dirname(prefix);
      if (parent === prefix) return path.resolve(target);
      missing.push(path.basename(prefix));
      prefix = parent;
    }
  }
}

/**
 * Owner-only image scratch directory under the OS temp area (#1082, #1497):
 * derived from `os.tmpdir()` (honouring TMPDIR) instead of a hardcoded
 * `/tmp/...` literal, which is world-traversable on POSIX and resolves to a
 * drive-relative outside-tmpdir path on Windows. `KERVAN_IMAGE_DIR` is the
 * hermetic-test seam: it is honoured only when absolute AND contained in
 * `os.tmpdir()` (after resolving existing ancestors, so a symlinked ancestor
 * cannot escape). An outside-tmpdir override is ignored in favour of the
 * default, so a crafted env value can neither redirect writes into the cwd
 * nor point the 0700 chmod at an unrelated directory such as `~/.ssh`.
 * Controlling the env means controlling the process, so this is defence in
 * depth on the trust boundary, not a privilege check.
 */
export function imageDir(): string {
  const fallback = path.join(path.resolve(os.tmpdir()), "kervan-images");
  const override = process.env.KERVAN_IMAGE_DIR;
  if (!override || !path.isAbsolute(override)) return fallback;
  // Containment is judged on the fully-resolved path, but the lexical
  // override is what callers use: a symlinked leaf therefore still reaches
  // ensureImageDir and is refused there instead of being silently
  // redirected to its target.
  const candidate = path.resolve(override);
  const resolved = resolveThroughExisting(candidate);
  const tmpRoot = fs.realpathSync(os.tmpdir());
  return isWithinRoot(resolved, tmpRoot) ? candidate : fallback;
}

/**
 * Absolute image directory captured at module load (kept for existing
 * readers; writers resolve `imageDir()` per call). A later env change
 * therefore does NOT move an `IMAGE_DIR` reader — new code must call
 * `imageDir()` instead of reading this snapshot.
 */
export const IMAGE_DIR: string = imageDir();

const IMAGE_DIR_MODE = 0o700;
const IMAGE_FILE_MODE = 0o600;

/**
 * Ensure the image directory exists as an owner-only directory we own.
 *
 * A pre-created directory (by another local user or a stale insecure one) is
 * never trusted: symlink/non-directory entries are refused, a directory owned
 * by another uid is refused, and a permissive mode is tightened to 0700
 * before anything is written into it. On Windows (no POSIX mode/uid bits)
 * this degrades to a plain create.
 */
export function ensureImageDir(): void {
  const dir = imageDir();
  ensureOwnedDir(dir);
}

function ensureOwnedDir(dir: string): void {
  // `recursive: true` creates parents with the same mode (subject to umask);
  // tighten the leaf ourselves below. A pre-existing symlink at the leaf is
  // refused by the lstat check instead of being followed.
  try {
    fs.mkdirSync(dir, { recursive: true, mode: IMAGE_DIR_MODE });
  } catch (err) {
    const code = (err as NodeJS.ErrnoException).code;
    // EEXIST from a concurrent creator: fall through to verification.
    if (code !== "EEXIST") throw err;
  }
  let st: fs.Stats;
  try {
    st = fs.lstatSync(dir);
  } catch (err) {
    // The leaf vanished between mkdir and verification (concurrent cleanup):
    // recreate once and re-verify instead of leaking a raw ENOENT.
    if ((err as NodeJS.ErrnoException).code !== "ENOENT") throw err;
    fs.mkdirSync(dir, { recursive: true, mode: IMAGE_DIR_MODE });
    st = fs.lstatSync(dir);
  }
  if (!st.isDirectory() || st.isSymbolicLink()) {
    throw new Error(
      `Cannot use image directory because it is not a plain directory: ${dir}. To fix, remove it and retry.`,
    );
  }
  if (process.platform === "win32") return;
  // Verify and tighten through an open directory fd: opening with O_NOFOLLOW
  // refuses a leaf swapped for a symlink after the lstat above, and fstat /
  // fchmod on the fd cannot be redirected at a different inode than the one
  // we checked — closing the lstat→chmod race. Windows has no fd chmod and
  // no O_NOFOLLOW, so the lstat check above stands on its own there.
  const fd = fs.openSync(
    dir,
    fs.constants.O_RDONLY | (fs.constants.O_NOFOLLOW ?? 0),
  );
  try {
    const fst = fs.fstatSync(fd);
    if (!fst.isDirectory()) {
      throw new Error(
        `Cannot use image directory because it is not a plain directory: ${dir}. To fix, remove it and retry.`,
      );
    }
    if (fst.uid !== process.getuid?.()) {
      throw new Error(
        `Cannot use image directory because it is owned by another user: ${dir}. To fix, remove it and retry.`,
      );
    }
    if ((fst.mode & 0o777) !== IMAGE_DIR_MODE) {
      fs.fchmodSync(fd, IMAGE_DIR_MODE);
    }
  } finally {
    fs.closeSync(fd);
  }
}

// mediaType arrives from model/API output; only these extensions may appear in
// a generated filename, so a crafted value cannot smuggle path separators past
// the image-directory join.
const IMAGE_EXTS = new Set(["png", "jpg", "gif", "webp"]);

export function imageFileExt(mediaType: string): string {
  const ext = (mediaType.split("/")[1] || "").toLowerCase();
  const normalized = ext === "jpeg" ? "jpg" : ext;
  return IMAGE_EXTS.has(normalized) ? normalized : "png";
}

/** Save a base64-encoded image into the owner-only image directory; return the file path */
export function saveBase64Image(base64Data: string, mediaType: string): string {
  ensureImageDir();
  const root = path.resolve(imageDir());
  const ext = imageFileExt(mediaType);
  const fileName = `kervan-${randomUUID()}.${ext}`;
  const filePath = path.resolve(root, fileName);
  if (!filePath.startsWith(root + path.sep)) {
    throw new Error("Refusing to write outside the image directory");
  }
  const buffer = Buffer.from(base64Data, "base64");
  // O_EXCL ("wx") refuses a pre-planted file/symlink at the target name, and
  // O_NOFOLLOW (where available) refuses to follow a final-component symlink
  // even if it races past the check. Mode 0600 applies on POSIX.
  const flags =
    fs.constants.O_WRONLY |
    fs.constants.O_CREAT |
    fs.constants.O_EXCL |
    (fs.constants.O_NOFOLLOW ?? 0);
  const fd = fs.openSync(filePath, flags, IMAGE_FILE_MODE);
  try {
    fs.writeFileSync(fd, buffer);
  } finally {
    fs.closeSync(fd);
  }
  return filePath;
}

const DISPLAY_IMAGE_EXTS = new Set(["png", "jpg", "jpeg", "gif", "webp"]);

/** Display an image inline using iTerm2 Inline Image Protocol (if supported) */
export function displayIterm2Image(filePath: string): void {
  if (process.env.TERM_PROGRAM !== "iTerm.app") return;
  const ext = path.extname(filePath).toLowerCase().slice(1);
  if (!DISPLAY_IMAGE_EXTS.has(ext)) return;
  try {
    const data = fs.readFileSync(filePath);
    const base64 = data.toString("base64");
    const name = path.basename(filePath);
    process.stdout.write(
      `\x1b]1337;File=inline=1;name=${name}:size=${data.length}:${base64}\x07\n`,
    );
  } catch {
    // Silently ignore if iTerm2 display fails
  }
}
