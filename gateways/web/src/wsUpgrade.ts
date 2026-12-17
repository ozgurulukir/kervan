import type * as http from "http";
import type { Duplex } from "stream";
import type { WebSocketServer } from "ws";
import { createLogger } from "kervan-ipc/logger";
import { isHostHeaderAllowed, isOriginAllowed } from "./origin.js";
import { parseRequestUrl } from "./server.js";
import {
  createAuthGate,
  type AuthGate,
  type CredentialKind,
} from "./authSession.js";
import { readSessionCookie } from "./sessionCookie.js";
import { loggable, type RejectionLog } from "./rejectionLog.js";

const logger = createLogger("web");

export interface UpgradeGateOptions {
  host: string;
  expectedToken: string;
  maxClients?: number;
  authGate?: AuthGate;
  /** Throttles token-guess refusals like the HTTP auth surface (#1224 review). */
  rejectionLog?: RejectionLog;
}

function rejectUpgrade(
  socket: Duplex,
  status: string,
  body: string,
  retryAfterSeconds?: number,
): void {
  socket.write(
    `HTTP/1.1 ${status}\r\nContent-Type: text/plain\r\nConnection: close\r\n` +
      (retryAfterSeconds === undefined
        ? ""
        : `Retry-After: ${retryAfterSeconds}\r\n`) +
      `\r\n${body}\n`,
  );
  socket.destroy();
}

/** Query/Bearer/protocol carry the master token; only the cookie is a session. */
function extractUpgradeToken(
  reqUrl: URL,
  headers: http.IncomingHttpHeaders,
): { value: string | null; kind: CredentialKind } {
  const query = reqUrl.searchParams.get("token");
  if (query) return { value: query, kind: "master" };
  if (headers.authorization?.startsWith("Bearer ")) {
    return { value: headers.authorization.slice(7).trim(), kind: "master" };
  }
  if (headers["x-kervan-token"]) {
    return { value: headers["x-kervan-token"] as string, kind: "master" };
  }
  if (headers["sec-websocket-protocol"]) {
    return {
      value: headers["sec-websocket-protocol"] as string,
      kind: "master",
    };
  }
  return { value: readSessionCookie(headers.cookie), kind: "session" };
}

export function createUpgradeHandler(
  wss: WebSocketServer,
  opts: UpgradeGateOptions,
): (req: http.IncomingMessage, socket: Duplex, head: Buffer) => void {
  const maxClients = opts.maxClients ?? 32;
  const gate = opts.authGate ?? createAuthGate(opts.expectedToken);
  return (req, socket, head) => {
    socket.on("error", (err: Error) => {
      logger.warn(`[web] upgrade socket error: ${err.message}`);
      socket.destroy();
    });
    if (!isHostHeaderAllowed(req.headers.host, opts.host)) {
      logger.warn(
        `[web-auth] 403 Forbidden WebSocket upgrade from ${req.socket.remoteAddress} (host: ${req.headers.host})`,
      );
      return rejectUpgrade(
        socket,
        "403 Forbidden",
        "Forbidden: Non-loopback Host header on a loopback bind.",
      );
    }
    if (
      !isOriginAllowed(
        req.headers.origin as string | undefined,
        req.headers.host,
      )
    ) {
      logger.warn(
        `[web-auth] 403 Forbidden WebSocket upgrade from ${req.socket.remoteAddress} (origin: ${req.headers.origin})`,
      );
      return rejectUpgrade(
        socket,
        "403 Forbidden",
        "Forbidden: Cross-origin WebSocket connections are not allowed.",
      );
    }
    const reqUrl = parseRequestUrl(req.url, req.headers.host);
    if (!reqUrl) {
      logger.warn(
        `[web-auth] 400 Bad Request WebSocket upgrade (malformed URL/Host header) from ${req.socket.remoteAddress}`,
      );
      return rejectUpgrade(
        socket,
        "400 Bad Request",
        "Bad Request: Malformed request URL or Host header.",
      );
    }
    const { value, kind } = extractUpgradeToken(reqUrl, req.headers);
    const decision = gate.authorize(value, kind, req.socket.remoteAddress);
    if (!decision.ok) {
      const throttled = decision.status === 429;
      const address = loggable(req.socket.remoteAddress ?? "unknown", 40);
      const message =
        `[web-auth] ${decision.status} WebSocket upgrade refusal from ${address}` +
        (throttled ? " (throttled)" : "");
      // A wrong-token guess storm on the handshake must collapse like the
      // HTTP auth surface, not append one journal line per attempt.
      if (opts.rejectionLog) {
        opts.rejectionLog.log(`upgrade@${address}`, message);
      } else {
        logger.warn(message);
      }
      const retryAfterSeconds = throttled
        ? Math.ceil((decision.retryAfterMs ?? 0) / 1000)
        : undefined;
      return rejectUpgrade(
        socket,
        throttled ? "429 Too Many Requests" : "401 Unauthorized",
        throttled
          ? "Too Many Requests: token attempts throttled. Retry later."
          : "Unauthorized: Missing or invalid authentication token.",
        retryAfterSeconds,
      );
    }
    if (wss.clients.size >= maxClients) {
      return rejectUpgrade(
        socket,
        "429 Too Many Requests",
        "Too Many Requests: WebSocket connection limit reached.",
      );
    }
    const redactedUrl = (req.url || "").replace(
      /([?&])token=[^&]*/g,
      "$1token=[REDACTED]",
    );
    logger.info(`HTTP upgrade request (authenticated): ${redactedUrl}`);
    wss.handleUpgrade(req, socket, head, (ws) => {
      wss.emit("connection", ws, req);
    });
  };
}
