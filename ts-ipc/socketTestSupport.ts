import * as fs from "node:fs";
import * as net from "node:net";
import * as os from "node:os";
import * as path from "node:path";
import { test } from "node:test";

let cached: Promise<boolean> | null = null;

/**
 * Whether this host can listen() on an AF_UNIX path. Windows Node builds
 * reject the bind with EACCES, and locked-down CI sandboxes do the same.
 * Socket-server tests skip with a clear reason on such hosts instead of
 * failing noisily; the Debian dev/CI platform keeps full coverage. Probed
 * once per process and cached — the platform does not change mid-run.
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
