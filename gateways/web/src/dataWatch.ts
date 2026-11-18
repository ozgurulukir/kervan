/**
 * Per-connection filesystem watch registry for the SmartUI data channel.
 *
 * One OS watcher per parent directory, shared by every bound file in it:
 * the daemon replaces state files via write-temp + rename, which swaps the
 * inode, so a per-file watch would go silently dead on the first rewrite.
 * Directory events name the changed entry — each bound file filters to its
 * own basename, coalesces the event burst of one rewrite into a single
 * re-read, and pushes the result through the caller's push callback.
 *
 * Rotation-aware watching falls out for free: a rotating feed
 * (events/live.jsonl -> live.1.jsonl + recreate) fires dir events for the
 * recreated basename, so no re-pointing is needed. Some platforms coalesce
 * rename+create into one event while the file is briefly absent; a one-shot
 * ENOENT retry covers that gap. One bind per resolved path per connection —
 * the first requested tail wins.
 *
 * Bounded by construction: the caller refuses binds beyond its per-
 * connection cap (#467), so a socket can never grow watcher or
 * file-descriptor usage without limit.
 */
import * as fs from "node:fs";
import * as path from "node:path";

/** Coalesce the event burst a single rewrite produces into one re-read. */
export const DATA_UPDATE_DEBOUNCE_MS = 150;

/** One-shot compensating re-read after a rotation rename gap (ENOENT). */
export const ROTATION_RETRY_MS = DATA_UPDATE_DEBOUNCE_MS * 2;

interface FileEntry {
  timer: NodeJS.Timeout | null;
  /** One-shot compensating re-read after a rotation rename gap. */
  retry: NodeJS.Timeout | null;
  /** Re-read the bound file and deliver the result (caller-provided). */
  push: () => Promise<unknown>;
}

interface DirEntry {
  watcher: fs.FSWatcher;
  /** Bound files in this directory, keyed by resolved path. */
  files: Map<string, FileEntry>;
}

/** One registry per WebSocket connection; dropped wholesale on close. */
export class ConnectionWatches {
  private dirs = new Map<string, DirEntry>();
  private files = new Map<string, { dirPath: string; entry: FileEntry }>();

  /** Number of bound files (the unit the per-connection cap counts). */
  get size(): number {
    return this.files.size;
  }

  has(resolved: string): boolean {
    return this.files.has(resolved);
  }

  /**
   * Bind one file: shares (or opens) the parent-directory watcher and
   * multiplexes its events onto `push`. Returns false when directory
   * watches are unsupported on this platform — snapshot-only mode.
   */
  bind(resolved: string, push: () => Promise<unknown>): boolean {
    if (this.files.has(resolved)) return true; // one bind per path
    const dirPath = path.dirname(resolved);
    let dir = this.dirs.get(dirPath);
    if (!dir) {
      let watcher: fs.FSWatcher;
      try {
        watcher = fs.watch(dirPath, (_event, filename) => {
          this.onDirEvent(dirPath, filename);
        });
      } catch {
        return false; // watch unsupported — snapshot-only mode
      }
      dir = { watcher, files: new Map() };
      this.dirs.set(dirPath, dir);
      watcher.on("error", () => {
        // e.g. inotify limits or the directory vanished: drop the whole
        // dir watch; the client's next data request re-registers it.
        this.closeDir(dirPath);
      });
    }
    const entry: FileEntry = { timer: null, retry: null, push };
    dir.files.set(resolved, entry);
    this.files.set(resolved, { dirPath, entry });
    return true;
  }

  /** Drop one bound file; closes the shared dir watcher when it empties. */
  unbind(resolved: string): void {
    const bound = this.files.get(resolved);
    if (!bound) return;
    this.files.delete(resolved);
    if (bound.entry.timer) clearTimeout(bound.entry.timer);
    if (bound.entry.retry) clearTimeout(bound.entry.retry);
    const dir = this.dirs.get(bound.dirPath);
    if (!dir) return;
    dir.files.delete(resolved);
    if (dir.files.size === 0) this.closeDir(bound.dirPath);
  }

  /** Drop every watcher for the connection — called when the socket closes. */
  closeAll(): void {
    for (const dirPath of [...this.dirs.keys()]) this.closeDir(dirPath);
  }

  private onDirEvent(dirPath: string, filename: string | null): void {
    const dir = this.dirs.get(dirPath);
    if (!dir) return;
    if (!filename) {
      // Some platforms emit null filenames for unrelated directory churn —
      // treat it as a possible hit for every bound file in the directory.
      for (const entry of dir.files.values()) this.schedule(entry);
      return;
    }
    const entry = dir.files.get(path.join(dirPath, filename));
    if (entry) this.schedule(entry);
  }

  private schedule(entry: FileEntry): void {
    if (entry.timer) clearTimeout(entry.timer);
    entry.timer = setTimeout(() => {
      entry.timer = null;
      void this.runPush(entry);
    }, DATA_UPDATE_DEBOUNCE_MS);
  }

  private async runPush(entry: FileEntry): Promise<void> {
    try {
      await entry.push();
    } catch (err: unknown) {
      // Mid-write or removed — the next dir event compensates. During
      // rotation the bound file can be gone between rename and recreate
      // and platforms may coalesce the events: schedule exactly one
      // compensating re-read when we saw ENOENT.
      if (
        (err as NodeJS.ErrnoException | null)?.code === "ENOENT" &&
        !entry.retry
      ) {
        entry.retry = setTimeout(() => {
          entry.retry = null;
          void this.runPush(entry);
        }, ROTATION_RETRY_MS);
      }
    }
  }

  private closeDir(dirPath: string): void {
    const dir = this.dirs.get(dirPath);
    if (!dir) return;
    this.dirs.delete(dirPath);
    for (const [resolved, entry] of dir.files) {
      this.files.delete(resolved);
      if (entry.timer) clearTimeout(entry.timer);
      if (entry.retry) clearTimeout(entry.retry);
    }
    dir.files.clear();
    try {
      dir.watcher.close();
    } catch {
      /* already closed */
    }
  }
}
