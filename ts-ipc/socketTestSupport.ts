import * as fs from "node:fs";
import * as net from "node:net";
import * as os from "node:os";
import * as path from "node:path";
import { test } from "node:test";
import { isWindows } from "./platform.js";

let cached: Promise<boolean> | null = null;

/**
 * Whether this host can listen() on an AF_UNIX path. Windows Node builds
 * reject the bind with EACCES, and locked-down CI sandboxes do the same.
 * Socket-server tests skip with a clear reason on such hosts instead of
 * failing noisily; the Debian dev/CI platform keeps full coverage. Probed
 * once per process and cached - the platform does not change mid-run.
 */
export function unixServerListenSupported(): Promise<boolean> {
  cached ??= probe();
  return cached;
}

async function probe(): Promise<boolean> {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "kervan-sock-probe-"));
  const server = net.createServer();
  const ok = await new Promise<boolean>((resolve) => {
    server.once("error", () => resolve(false));
    server.listen(path.join(dir, "probe.sock"), () => resolve(true));
  });
  await new Promise<void>((resolve) => server.close(() => resolve()));
  fs.rmSync(dir, { recursive: true, force: true });
  return ok;
}

/**
 * test() that skips itself when the host cannot listen on AF_UNIX paths.
 * Use for any test whose fixture binds a unix socket server.
 */
export function unixSocketTest(
  name: string,
  fn: () => void | Promise<void>,
): ReturnType<typeof test> {
  return test(name, async (t) => {
    if (!(await unixServerListenSupported())) {
      return t.skip("host cannot listen() on AF_UNIX paths");
    }
    return fn();
  });
}

/** Run `fn` with `vars` applied to `process.env`, restoring every key after. */
export async function withEnv<T>(
  vars: Record<string, string | undefined>,
  fn: () => Promise<T>,
): Promise<T> {
  const originals = new Map<string, string | undefined>();
  for (const [key, value] of Object.entries(vars)) {
    originals.set(key, process.env[key]);
    if (value === undefined) delete process.env[key];
    else process.env[key] = value;
  }
  try {
    return await fn();
  } finally {
    for (const [key, value] of originals) {
      if (value === undefined) delete process.env[key];
      else process.env[key] = value;
    }
  }
}

/**
 * Run `fn` with both socket roots pinned at `dir`: `KERVAN_SOCKET_DIR` (the
 * per-cwd socket and the discovery/meta root) and - on Linux - `XDG_RUNTIME_DIR`,
 * where the fixed rendezvous socket is rooted *regardless* of the override
 * (mirroring Rust `paths.rs::fixed_socket_path`). On macOS the fixed socket is
 * `<socket_dir>/kervan.sock`, so the override moves it as well.
 *
 * Pinning both keeps a test off the host's real rendezvous, which may well hold
 * a live daemon: the machine a developer pushes from is exactly the kind of
 * host that has one running.
 */
export async function withSocketRoots<T>(
  dir: string,
  fn: () => Promise<T>,
): Promise<T> {
  const vars: Record<string, string> = { KERVAN_SOCKET_DIR: dir };
  if (process.platform === "linux") vars.XDG_RUNTIME_DIR = dir;
  return withEnv(vars, fn);
}

/**
 * Why a test that needs the fixed rendezvous socket relocated into a temp dir
 * cannot run on this host, or `null` when it can.
 *
 * POSIX can be relocated (`withSocketRoots` moves both the fixed socket and
 * the per-cwd fallback). win32 cannot: `resolveConnectPath()` dials the
 * machine-global `\\.\pipe\kervan-kervan.sock`, and a named pipe has no
 * directory component, so no environment seam moves it. A test asserting "no
 * daemon answers" there would really be asserting that the operator is not
 * running one - green on an idle machine, red on a working one.
 */
export function fixedSocketRelocationUnavailable(): string | null {
  return isWindows()
    ? "win32 dials the machine-global \\\\.\\pipe\\kervan-kervan.sock - no env seam relocates a named pipe, so a live daemon on this host answers"
    : null;
}
