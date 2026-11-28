// Refusing a WebSocket *after* the handshake, in a way the client can act on.
//
// A gateway refusal that happens inside `wss.on("connection")` looks, to the
// browser, like a successful connection that then dies: `onopen` fires, the
// error frame arrives, the socket closes. `onopen` is where the client zeroes
// its reconnect budget, so a bare `close()` here made a permanent refusal
// indistinguishable from a transient drop — and a tab with a workspace the
// gateway will never accept retried at base delay forever (#779: 18,755
// rejections in 16.7 h for one deleted directory).
//
// The close code is the only channel that survives that ordering, so every
// refusal the client cannot retry away carries one, and `public/reconnect.js`
// classifies on it. Both sides must agree: `wsReject.test.ts` parses the
// client's table and compares it with these constants, because two halves
// disagreeing is the entire bug.
//
// The rule for choosing a code is the one thing to get right here. A refusal
// the OPERATOR can fix but the CLIENT cannot — a deleted workspace, a refused
// trust card, a denied trust grant, a daemon too old to issue a client id — is
// still terminal: the tab parks behind a click-to-retry control instead of
// hammering the gateway. A refusal that outlasts its cause by itself (the
// daemon restarting, a socket the heartbeat gave up on) stays bare and keeps
// the bounded backoff.

import type { RejectionLog } from "./rejectionLog.js";

/** Only the shared `home` session may be requested explicitly. */
export const CLOSE_SESSION_NOT_ALLOWED = 4401;

/** The requested workspace is not (or no longer) inside the allowed roots. */
export const CLOSE_WORKSPACE_NOT_ALLOWED = 4403;

/** The operator answered the trust card with Deny: this tab stays closed. */
export const CLOSE_TRUST_DENIED = 4404;

/** The daemon cannot support this tab (no client id ⇒ no stream ownership). */
export const CLOSE_DAEMON_INCOMPATIBLE = 4405;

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
// with and the key it logs under. The raw client-supplied value is that key —
// two spellings of one dead target are one storm, and the path is what the
// operator matches against their own tab.

const WORKSPACE_REFUSAL: Refusal = {
  code: CLOSE_WORKSPACE_NOT_ALLOWED,
  reason: "workspace-not-allowed",
  message: "Workspace path is not in the gateway's allowed roots.",
  logMessage: "[web-auth] rejected workspace outside the allowed roots",
};

const TRUST_CARD_REFUSAL: Refusal = {
  code: CLOSE_WORKSPACE_NOT_ALLOWED,
  reason: "workspace-not-allowed",
  message:
    "Workspace is not in the gateway's allowed roots; no trust grant offered.",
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

/** Refuse a trust card whose workspace is outside the gateway's roots. */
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
