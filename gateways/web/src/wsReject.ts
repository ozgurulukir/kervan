// Refusing a WebSocket *after* the handshake, in a way the client can act on.
//
// Inside `wss.on("connection")` a refusal looks like a successful connection
// that dies: `onopen` fires, the error frame arrives, the socket closes.
// `onopen` zeroes the client's reconnect budget, so a bare `close()` made a
// permanent refusal indistinguishable from a transient drop — a tab with a
// workspace the gateway will never accept retried at base delay forever
// (#779: 18,755 rejections in 16.7 h for one deleted directory).
//
// The close code survives that ordering, so every non-retryable refusal carries
// one and `public/reconnect.js` classifies on it. `wsReject.test.ts` parses the
// client's table and compares it with these constants: two halves disagreeing
// is the bug. `/quit` belongs to the same contract — its `1000` means "do not
// reconnect" only with its reason (#783) — so it is registered here too.
//
// OPERATOR-fixable refusals (deleted workspace, trust card, denied grant, old
// daemon) are terminal: the tab parks behind click-to-retry rather than
// hammering the gateway. Refusals that outlast their cause (daemon restart,
// heartbeat timeout) stay bare and keep bounded backoff.

import type { RejectionLog } from "./rejectionLog.js";
import {
  canonicalizePath,
  isAllowedWorkspace,
  isSensitiveWorkspace,
  kervanStateRootOpt,
} from "./workspaceRoots.js";

/** Only the shared `home` session may be requested explicitly. */
export const CLOSE_SESSION_NOT_ALLOWED = 4401;

/**
 * The requested workspace cannot be opened: it is gone, or it is outside the
 * allowed roots. One code, because the client's remedy is the same (the tab
 * parks, the operator decides) — the two are told apart in the log line the
 * operator greps, and in the error frame (which the park label later replaces)
 * (#784).
 */
export const CLOSE_WORKSPACE_NOT_ALLOWED = 4403;

/** Cause-specific close reasons for 4403 so the browser renders an accurate hint. */
export const WORKSPACE_OUTSIDE_ROOTS_REASON =
  "workspace-not-allowed:outside-roots";
export const WORKSPACE_MISSING_REASON = "workspace-not-allowed:missing";
export const WORKSPACE_TRUST_CARD_REASON = "workspace-not-allowed:trust-card";
/**
 * Inside a root but private by policy: a dot-directory or the state root
 * (#941). Distinct from `outside-roots`, whose hint tells the operator to
 * widen the roots — that would not help here.
 */
export const WORKSPACE_SENSITIVE_REASON = "workspace-not-allowed:sensitive";

/** The operator answered the trust card with Deny: this tab stays closed. */
export const CLOSE_TRUST_DENIED = 4404;

/** The daemon cannot support this tab (no client id ⇒ no stream ownership). */
export const CLOSE_DAEMON_INCOMPATIBLE = 4405;

// ── Not a refusal, but the same contract ──
//
// `/quit` is the operator asking for the close, so retrying it is as wrong as
// retrying a refusal (#783: the tab came straight back). It is a plain `1000`
// though — the same code a browser reports when a proxy hangs up or a page is
// put away — so the code alone cannot decide, and the pair (code, reason) is
// what the client classifies on. Both halves must ship the same reason string,
// which is why it lives here beside the codes `public/closeCodes.js` is kept in
// step with instead of being spelled out at the `close()` call.
export const CLOSE_QUIT = 1000;

/** The reason sent with {@link CLOSE_QUIT}; the client gates `1000` on it. */
export const QUIT_REASON = "Quit requested";

export interface RefusableSocket {
  send(data: string): void;
  close(code?: number, reason?: string): void;
}

/**
 * One refusal reason: the frame the browser reads (when it gets one), the code
 * it classifies on, and the line the operator reads.
 */
export interface Refusal {
  code: number;
  reason: string;
  message: string;
  logMessage: string;
}

/**
 * Send the human-readable error frame, then close with a classifiable code.
 *
 * The frame comes first and its failure is swallowed: a socket that died
 * between the handshake and this call must not take the gateway down, and the
 * close code is what actually drives the client.
 */
export function rejectSocket(ws: RefusableSocket, refusal: Refusal): void {
  try {
    ws.send(JSON.stringify({ type: "error", message: refusal.message }));
  } catch {
    // Already closed: the close below is still the signal that matters.
  }
  closeWithCode(ws, refusal);
}

/** Close with the refusal's code, without sending a frame of our own. */
export function closeWithCode(ws: RefusableSocket, refusal: Refusal): void {
  try {
    ws.close(refusal.code, refusal.reason);
  } catch {
    // `close()` throws only on an invalid code/reason; ours are constants.
  }
}

/** Log a refusal under `key` (throttled), then close it with its code. */
export function refuse(
  ws: RefusableSocket,
  refusal: Refusal,
  log: RejectionLog,
  key: string,
): void {
  log.log(key, refusal.logMessage);
  rejectSocket(ws, refusal);
}

// ── The refusals ──
//
// Each helper owns both halves of its refusal's identity: the code it closes
// with and the key it logs under. The raw client-supplied value is that key, so
// the path is what the operator matches against their own tab. The key is not
// canonicalised: one dead directory spelled three ways (`/x`, `/x/`, `//x`) is
// three keys with three windows. What bounds the total is `rejectionLog.ts`'s
// rate — one line per key per window plus one overflow line per window — which
// is a ceiling on lines per minute in the long run, not on any given minute.

const WORKSPACE_REFUSAL: Refusal = {
  code: CLOSE_WORKSPACE_NOT_ALLOWED,
  reason: WORKSPACE_OUTSIDE_ROOTS_REASON,
  // Config knobs only: the frame is browser-visible, host paths are not (#941).
  message:
    "Workspace path is not in the gateway's allowed roots. Set KERVAN_WEB_ALLOWED_ROOTS or web.allowed_roots on the host, then retry.",
  logMessage: "[web-auth] rejected workspace outside the allowed roots",
};

/** A private directory is refused even under a $HOME launcher default (#941). */
const SENSITIVE_WORKSPACE_REFUSAL: Refusal = {
  code: CLOSE_WORKSPACE_NOT_ALLOWED,
  reason: WORKSPACE_SENSITIVE_REASON,
  message:
    "Workspace is a private directory; choose a normal project folder outside the Kervan state root.",
  logMessage: "[web-auth] refused private or state directory as workspace",
};

/**
 * The path cannot be resolved at all: the directory was deleted or renamed, or
 * the tab asked for a `?cwd=` that never existed.
 *
 * Separate from {@link WORKSPACE_REFUSAL} because the two point the operator at
 * different fixes — recreate the folder versus change `web.allowed_roots` — and
 * "outside the allowed roots" for a path that is plainly inside them sends the
 * operator to the config for nothing (#784: measured on the #779 deployment,
 * where the only allowed root was `/home/op` and the refused paths were its
 * children).
 */
const MISSING_WORKSPACE_REFUSAL: Refusal = {
  code: CLOSE_WORKSPACE_NOT_ALLOWED,
  reason: WORKSPACE_MISSING_REASON,
  message: "Workspace path does not exist or cannot be resolved on the host.",
  logMessage:
    "[web-auth] rejected workspace that does not exist or cannot be resolved",
};

const TRUST_CARD_REFUSAL: Refusal = {
  code: CLOSE_WORKSPACE_NOT_ALLOWED,
  reason: WORKSPACE_TRUST_CARD_REASON,
  // Not "outside the allowed roots": this refusal also covers a card path that
  // no longer resolves, and naming one cause sends the operator to fix the
  // other (#784). "Validated" is true of both.
  message: "Workspace is not validated by the gateway; no trust grant offered.",
  logMessage: "[web-auth] refused trust card for an unvalidated workspace",
};

const SESSION_REFUSAL: Refusal = {
  code: CLOSE_SESSION_NOT_ALLOWED,
  reason: "session-not-allowed",
  message:
    "Client-supplied session ids are not accepted; only the shared 'home' session may be requested.",
  logMessage: "[web-auth] rejected client-supplied session id",
};

const DAEMON_INCOMPATIBLE_REFUSAL: Refusal = {
  code: CLOSE_DAEMON_INCOMPATIBLE,
  reason: "daemon-incompatible",
  message:
    "Daemon did not issue a client id; connection refused. This gateway needs a daemon that supports per-client stream ownership.",
  logMessage:
    "[web-auth] daemon initialize omitted client_id — refusing connection",
};

/**
 * The operator denied the trust card. The `trustDenied` frame already told the
 * browser what happened, so this adds only the code — without it the tab
 * re-handshakes and asks the same question again every second (#779).
 */
export function refuseTrustDenied(
  ws: RefusableSocket,
  log: RejectionLog,
  workspace: string,
): void {
  log.log(
    `trust:${workspace}`,
    "[trust] workspace trust denied by the operator",
  );
  closeWithCode(ws, {
    code: CLOSE_TRUST_DENIED,
    reason: "trust-denied",
    message: "",
    logMessage: "",
  });
}

/** Refuse a client-supplied session id. */
export function refuseSession(
  ws: RefusableSocket,
  log: RejectionLog,
  requestedSession: string,
): void {
  refuse(ws, SESSION_REFUSAL, log, `session:${requestedSession}`);
}

/** Refuse a workspace outside the allowed roots. `requested` is the raw path. */
export function refuseWorkspace(
  ws: RefusableSocket,
  log: RejectionLog,
  requested: string,
): void {
  refuse(ws, WORKSPACE_REFUSAL, log, `cwd:${requested}`);
}

/**
 * Refuse a workspace path that does not resolve. `requested` is the raw path:
 * it is both the log key and the only spelling of the target that exists.
 */
export function refuseMissingWorkspace(
  ws: RefusableSocket,
  log: RejectionLog,
  requested: string,
): void {
  refuse(ws, MISSING_WORKSPACE_REFUSAL, log, `cwd:${requested}`);
}

/**
 * The canonical path this connection may use, or `null` after refusing it.
 *
 * The single place that decides *which* workspace refusal applies: an
 * unresolvable path is gone, a resolvable one outside `allowedRoots` is
 * forbidden, and a private one is refused even inside them (#941). They share
 * a close code and differ only in the reason and sentence the operator reads —
 * the one line #784 was filed about — so the choice is made here, where a test
 * can drive it through a fake socket, rather than inline in the connection
 * handler where nothing could.
 */
export function admitCwd(
  ws: RefusableSocket,
  log: RejectionLog,
  requested: string,
  allowedRoots: readonly string[],
): string | null {
  const canonical = canonicalizePath(requested);
  if (canonical === null) {
    refuseMissingWorkspace(ws, log, requested);
    return null;
  }
  const stateRoot = kervanStateRootOpt();
  if (isSensitiveWorkspace(canonical, stateRoot)) {
    refuse(ws, SENSITIVE_WORKSPACE_REFUSAL, log, `cwd:${requested}`);
    return null;
  }
  if (!isAllowedWorkspace(canonical, allowedRoots, stateRoot)) {
    refuseWorkspace(ws, log, requested);
    return null;
  }
  return canonical;
}

/** Refuse a trust card the gateway cannot validate: outside the roots, or gone. */
export function refuseTrustCard(
  ws: RefusableSocket,
  log: RejectionLog,
  workspace: string,
): void {
  refuse(ws, TRUST_CARD_REFUSAL, log, `card:${workspace}`);
}

/** Refuse a daemon that cannot name a client id (permanent for that build). */
export function refuseDaemonIncompatible(
  ws: RefusableSocket,
  log: RejectionLog,
): void {
  refuse(ws, DAEMON_INCOMPATIBLE_REFUSAL, log, "daemon:client_id");
}
