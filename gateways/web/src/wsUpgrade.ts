import type * as http from "http";
import type { Duplex } from "stream";
import type { WebSocketServer } from "ws";
import { createLogger } from "kervan-ipc/logger";
import { isHostHeaderAllowed, isOriginAllowed } from "./origin.js";
import { isValidToken, parseRequestUrl } from "./server.js";
import { readSessionCookie } from "./sessionCookie.js";

const logger = createLogger("web");

export interface UpgradeGateOptions {
  host: string;
  expectedToken: string;
  maxClients?: number;
}

function rejectUpgrade(socket: Duplex, status: string, body: string): void {
  socket.write(
    `HTTP/1.1 ${status}\r\nContent-Type: text/plain\r\nConnection: close\r\n\r\n${body}\n`,
  );
  socket.destroy();
}

function extractUpgradeToken(
  reqUrl: URL,
  headers: http.IncomingHttpHeaders,
): string | null {
  let token = reqUrl.searchParams.get("token");
  if (!token && headers.authorization?.startsWith("Bearer ")) {
    token = headers.authorization.slice(7).trim();
  }
  if (!token && headers["x-kervan-token"]) {
    token = headers["x-kervan-token"] as string;
  }
  if (!token && headers["sec-websocket-protocol"]) {
    token = headers["sec-websocket-protocol"] as string;
  }
  if (!token) {
    token = readSessionCookie(headers.cookie);
  }
  return token;
}

export function createUpgradeHandler(
  wss: WebSocketServer,
  opts: UpgradeGateOptions,
): (req: http.IncomingMessage, socket: Duplex, head: Buffer) => void {
  const maxClients = opts.maxClients ?? 32;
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
    const token = extractUpgradeToken(reqUrl, req.headers);
    if (!isValidToken(token, opts.expectedToken)) {
      logger.warn(
        `[web-auth] 401 Unauthorized WebSocket upgrade attempt from ${req.socket.remoteAddress}`,
      );
      return rejectUpgrade(
        socket,
        "401 Unauthorized",
        "Unauthorized: Missing or invalid authentication token.",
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
