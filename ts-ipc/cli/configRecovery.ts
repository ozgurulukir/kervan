import { IpcClient } from "../client.js";
import { connectUntilClosed } from "../platform.js";

/**
 * `config.reload` over the daemon socket **without** the `initialize`
 * handshake (#370).
 *
 * The per-connection workspace trust gate refuses `initialize` for an
 * untrusted or moved workspace, which used to make the documented remedy
 * unreachable: the reload was only available as an in-session slash command,
 * so a refused workspace could only be recovered by restarting the daemon.
 * `config.reload` touches daemon-wide config only, so the daemon serves it
 * before the handshake (`kervan-core/src/recovery.rs`); this module is the
 * client half — it must never send `initialize`, or it would reintroduce the
 * deadlock.
 */

export type ConfigReloadOutcome =
  | { status: "reloaded"; nonReloadableIgnored: string[] }
  /** No daemon is listening: nothing to reload, the next start reads the file. */
  | { status: "no-daemon" }
  /**
   * The daemon answered "Expected 'initialize' as first request": it predates
   * #370, so it cannot serve the recovery RPC yet.
   */
  | { status: "stale-daemon"; message: string }
  | { status: "error"; message: string };

/** Minimal client surface, injectable so the tests can drive a fake daemon. */
export interface RecoveryClient {
  connect(socketPath: string): Promise<void>;
  request<T = unknown>(method: string, params?: unknown): Promise<T>;
  disconnect(): Promise<void>;
}

interface ConfigReloadResponse {
  success?: boolean;
  non_reloadable_ignored?: string[];
}

export async function reloadDaemonConfig(
  socketPath: string,
  client: RecoveryClient = new IpcClient({ requestTimeoutMs: 30_000 }),
): Promise<ConfigReloadOutcome> {
  try {
    if (!(await connectUntilClosed(client, socketPath))) {
      return { status: "no-daemon" };
    }
  } catch (err) {
    return {
      status: "error",
      message: err instanceof Error ? err.message : String(err),
    };
  }

  try {
    // Deliberately no `initialize`: the gate lives there.
    const res = await client.request<ConfigReloadResponse>("config.reload", {});
    const ignored = Array.isArray(res?.non_reloadable_ignored)
      ? res.non_reloadable_ignored
      : [];
    return { status: "reloaded", nonReloadableIgnored: ignored };
  } catch (err) {
    const message = err instanceof Error ? err.message : String(err);
    if (message.includes("Expected 'initialize'")) {
      return { status: "stale-daemon", message };
    }
    return { status: "error", message };
  } finally {
    await Promise.resolve(client.disconnect()).catch(() => {});
  }
}
