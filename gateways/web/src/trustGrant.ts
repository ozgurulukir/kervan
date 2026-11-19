/**
 * Web trust-card grant handshake (issue #435).
 *
 * The card's grant used to open a fresh IPC connection and send `trust.add`
 * as the FIRST frame. The daemon refuses anything before the handshake —
 * `lc_validate_initialize` answers `Expected 'initialize' as first request`
 * and drops the connection (`kervan-core/src/ipc/lifecycle.rs`) — and
 * `trust.add` is deliberately pinned behind `initialize`
 * (`kervan-core/src/recovery.rs`, `session_and_workspace_methods_stay_gated`).
 * So the grant could never land: the socket closed, the browser reconnected,
 * and the same card was asked again forever.
 *
 * The fix is the honest one: handshake first, then the write, on ONE
 * connection. The `initialize` uses the documented gate-exempt `home`
 * session:
 *
 *   - `kervan-core/src/main.rs` skips the workspace gate entirely when
 *     `init_shared_session_id == Some("home")` (`TrustScopeStatus::Unchecked`);
 *   - the same file substitutes the daemon's own private workspace
 *     (`startup::home_directory()`) for a `home` session's cwd, so the `cwd`
 *     we send is never opened as a workspace.
 *
 * This connection therefore never asks the gate to trust the very path it is
 * about to grant: no Rust change, and no widening of the recovery allowlist.
 */

import type { TrustChoice } from "./trustCard.js";

/** Only the methods this flow needs — injected so a fake can drive it. */
export interface TrustGrantIpc {
  connect(socketPath: string): Promise<void>;
  request<T = unknown>(method: string, params?: unknown): Promise<T>;
  disconnect(): Promise<void>;
}

/** The shared session id the daemon exempts from the workspace trust gate. */
export const TRUST_GRANT_SESSION = "home";

/** Scopes the card can send — `deny` never reaches this module. */
export type TrustGrantScope = Exclude<TrustChoice, "deny">;

/** Subset of the daemon's `trust.add` result the gateway logs/forwards. */
export interface TrustGrantEntry {
  canonical_path?: string;
  path_sha256?: string;
  scope?: string;
  via?: string;
}

export interface TrustGrantResponse {
  success?: boolean;
  entry?: TrustGrantEntry;
  enabled?: boolean;
  warning?: string | null;
}

export interface GrantWorkspaceTrustOptions {
  /** Daemon socket for the short-lived grant connection. */
  socketPath: string;
  /** The workspace the operator approved (canonical path from the deny). */
  path: string;
  /** The operator's explicit card choice; forwarded verbatim. */
  scope: TrustGrantScope;
  /** Daemon default workspace — required by `initialize`, inert for `home`. */
  cwd: string;
}

/** Human remediation shown when the card's grant fails. */
export function trustGrantRemediation(workspacePath: string): string {
  return (
    `run \`kervan trust add '${workspacePath}'\` then ` +
    "`kervan config reload` on the host"
  );
}

/**
 * Grant `path` with `scope` over ONE connection:
 * `initialize` (gate-exempt `home`) -> `trust.add` (`via="web"`) -> close.
 *
 * Disconnects on every exit path — success, a refused `initialize`, a refused
 * `trust.add` — so a failed grant never leaks a connection, and a close error
 * never masks the grant outcome.
 */
export async function grantWorkspaceTrust(
  ipc: TrustGrantIpc,
  opts: GrantWorkspaceTrustOptions,
): Promise<TrustGrantResponse> {
  try {
    await ipc.connect(opts.socketPath);

    // 1. The handshake comes FIRST — nothing else is accepted before it, and
    //    the `home` session keeps this connection outside the trust gate.
    await ipc.request("initialize", {
      cwd: opts.cwd,
      settings: {},
      protocol_version: "1",
      shared_session_id: TRUST_GRANT_SESSION,
    });

    // 2. Only now is the gated write reachable at all.
    const res = await ipc.request<TrustGrantResponse>("trust.add", {
      path: opts.path,
      scope: opts.scope,
      via: "web",
    });

    await disconnectQuietly(ipc);
    return res;
  } catch (err) {
    await disconnectQuietly(ipc);
    throw err;
  }
}

/** Best-effort close: the grant outcome is the signal, not the disconnect. */
async function disconnectQuietly(ipc: TrustGrantIpc): Promise<void> {
  try {
    await ipc.disconnect();
  } catch {
    /* a close error must never mask a successful or failed grant */
  }
}
