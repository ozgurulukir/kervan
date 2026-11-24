/**
 * Kervan Web Gateway — HTTP + WebSocket server that bridges to the daemon via UDS IPC.
 * Usage: cd /your/project && kervan-web [--port 8080]
 */
import * as http from "http";
import * as fs from "fs";
import * as path from "path";
import * as crypto from "crypto";
import { pathToFileURL } from "url";
import { WebSocketServer, WebSocket } from "ws";
import { createLogger } from "kervan-ipc/logger";
import { isHostHeaderAllowed, isOriginAllowed } from "./origin.js";

const logger = createLogger("web");
import { discoverDaemons } from "./discovery.js";
import {
  isMailboxMethod,
  normalizeMailboxResult,
  sanitizeMailboxParams,
} from "./mailboxApi.js";
import {
  closeDataWatchers,
  handleDataAction,
  resolveDataRoot,
  type DataMsg,
} from "./dataChannel.js";
import {
  IpcClient,
  attachControlChannel,
  selectNewestDaemon,
} from "kervan-ipc";
import type { GatewaySessionState } from "kervan-ipc/gateway";
import { loadConfig } from "kervan-ipc/config";
import { isOwnStreamEvent } from "kervan-ipc/gateway";
import {
  createPendingTurnTracker,
  mayForwardTerminalEvent,
} from "./streamOwnership.js";
import { SessionTurnRegistry, terminalStreamType } from "./sessionTurns.js";
import { handleSlashCommand, isSlashCommand } from "./commands.js";
import { handleFormAction, type FormMsg } from "./formChannel.js";
import { isWorkspaceUntrustedError, parseTrustDecision } from "./trustCard.js";
import { grantWorkspaceTrust, trustGrantRemediation } from "./trustGrant.js";
import { isRpcMethodAllowed } from "./rpcAllowlist.js";
import { sanitizeRpcParams } from "./rpcParams.js";
import {
  PendingPermissionTracker,
  derivePermissionRule,
  isPermissionDecision,
} from "./permissionGate.js";
import { securityResponseHeaders } from "./securityHeaders.js";
import { sanitizeAttachments } from "./attachments.js";
import {
  ALLOWED_ROOTS_ENV,
  canonicalizePath,
  isAllowedWorkspace,
  loadAllowedRoots,
} from "./workspaceRoots.js";

/**
 * initialize response. The additive `client_id` is this connection's
 * shared-session id (absent on legacy daemons — see the shared
 * kervan-ipc/gateway ownership gate); same field the telegram gateway
 * consumes since PR #70.
 */
interface WebInitializeResult {
  session_id?: string;
  resumed?: boolean;
  message_count?: number;
  shared?: boolean;
  client_id?: number;
}

// ── SmartUI live data channel ─────────────────────────────────────
// Specs bind live to whitelisted local files (KERVAN_HOME subtree);
// gateway-only feature, the daemon is not involved.
const DATA_ALLOWED_ROOT = resolveDataRoot();

// ─── Server defaults ────────────────────────────────────────────
const DEFAULT_WEB_HOST = "127.0.0.1";
const DEFAULT_WEB_PORT = 8080;

/**
 * How long a websocket-less IPC connection may keep observing an in-flight
 * run (#651 detached observer). Generous — agent turns with long tool calls
 * are legitimate — but bounded, so a wedged daemon cannot pin the connection
 * (and its session-turn record) forever. On cap, the deferred teardown
 * rejects the in-flight submit RPC and the record goes inactive.
 */
const DETACHED_TURN_CAP_MS = 10 * 60_000;

function loadExpectedToken(): string {
  if (process.env.KERVAN_WEB_TOKEN) {
    return process.env.KERVAN_WEB_TOKEN;
  }
  try {
    const cfg = loadConfig();
    const token = cfg.web?.token;
    if (typeof token === "string" && token.length > 0) {
      return token;
    }
  } catch {}
  return crypto.randomBytes(16).toString("hex");
}

/**
 * Build the startup banner. `token` is a parameter so tests can prove that no
 * source (env, config, generated) reaches a log line; it is never interpolated
 * into the output. The operator supplies the token from their own config.
 */
export function startupLogLines(
  host: string,
  port: number,
  token: string,
  cwd: string,
  daemonPid: number,
  publicDir: string,
): string[] {
  const displayHost = host === "0.0.0.0" ? "localhost" : host;
  void token;
  return [
    `\nKervan Web running at http://${displayHost}:${port}/?token=[REDACTED]`,
    `   Address: ${displayHost}:${port}`,
    "   Auth: set KERVAN_WEB_TOKEN or web.token in config, then append the token to the URL above",
    `   Host: ${host} (localhost-only default; use --host 0.0.0.0 for LAN access)`,
    `   CWD: ${cwd}`,
    `   Daemon: pid=${daemonPid}`,
    `   Public: ${publicDir}\n`,
  ];
}

/**
 * Parse the request URL against the Host header. Node's HTTP parser accepts
 * spaces (and other oddities) in header values that `new URL` rejects — a
 * malformed Host must yield `null` (HTTP 400 / socket close), never an
 * uncaught throw inside a listener, which would kill the whole gateway
 * process pre-authentication.
 */
export function parseRequestUrl(
  reqUrl: string | undefined,
  host: string | undefined,
): URL | null {
  try {
    return new URL(reqUrl || "/", `http://${host || "127.0.0.1"}`);
  } catch {
    return null;
  }
}

export function isValidToken(
  providedToken: string | null | undefined,
  expectedToken: string,
): boolean {
  if (!providedToken) return false;
  const providedBuf = Buffer.from(providedToken, "utf-8");
  const expectedBuf = Buffer.from(expectedToken, "utf-8");
  if (providedBuf.length !== expectedBuf.length) return false;
  return crypto.timingSafeEqual(providedBuf, expectedBuf);
}

// ═══════════════════════════════════════════════════════════════
// Daemon discovery
// ═══════════════════════════════════════════════════════════════
// Delegated to ./discovery.js — an importable seam so the fixed-socket meta
// branch and the win32 named-pipe fallback are unit-testable (server.ts runs
// main() at import time). On win32 discovery degrades to the shared
// meta-directory scan and IpcClient.connect maps meta.socket onto the pipe.

// ═══════════════════════════════════════════════════════════════
// Static file server
// ═══════════════════════════════════════════════════════════════
const MIME: Record<string, string> = {
  ".html": "text/html",
  ".css": "text/css",
  ".js": "application/javascript",
  ".json": "application/json",
  ".png": "image/png",
  ".svg": "image/svg+xml",
  ".ico": "image/x-icon",
  ".txt": "text/plain",
  ".woff": "font/woff",
  ".woff2": "font/woff2",
};

function getPublicDir(): string {
  // Try multiple strategies to find the public directory
  // Strategy 1: relative to the script being executed (process.argv[1])
  const scriptPath = process.argv[1];
  if (scriptPath) {
    const candidate = path.join(path.dirname(scriptPath), "..", "public");
    if (fs.existsSync(path.join(candidate, "index.html")))
      return path.resolve(candidate);
  }
  // Strategy 2: import.meta.url
  try {
    const thisFile = decodeURIComponent(new URL(import.meta.url).pathname);
    const candidate = path.join(path.dirname(thisFile), "..", "public");
    if (fs.existsSync(path.join(candidate, "index.html")))
      return path.resolve(candidate);
  } catch {}
  // Strategy 3: __dirname equivalent via cwd
  const candidate = path.join(process.cwd(), "public");
  if (fs.existsSync(path.join(candidate, "index.html")))
    return path.resolve(candidate);
  // Fallback
  logger.error("Cannot find public directory!");
  return path.resolve("public");
}

const PUBLIC_DIR = getPublicDir();

// "/index.html/" and "/index.html%2f" skip a raw pathname compare but
// resolve onto index.html (see serveStatic), so the token gate compares
// resolved paths instead of the raw string.
const resolvesToEntryDocument = (pathname: string): boolean =>
  path.resolve(
    path.join(PUBLIC_DIR, pathname === "/" ? "index.html" : pathname),
  ) === path.resolve(path.join(PUBLIC_DIR, "index.html"));

async function serveStatic(res: http.ServerResponse, urlPath: string) {
  const filePath = path.join(
    PUBLIC_DIR,
    urlPath === "/" ? "index.html" : urlPath,
  );
  const resolved = path.resolve(filePath);
  // Boundary check with an explicit separator so sibling directories such as
  // "public-evil" cannot pass a bare startsWith(PUBLIC_DIR) prefix test.
  if (resolved !== PUBLIC_DIR && !resolved.startsWith(PUBLIC_DIR + path.sep)) {
    res.writeHead(403, securityResponseHeaders());
    res.end("Forbidden");
    return;
  }
  try {
    const data = await fs.promises.readFile(resolved);
    const ext = path.extname(resolved);
    res.writeHead(200, {
      "Content-Type": MIME[ext] || "application/octet-stream",
      ...securityResponseHeaders(),
    });
    res.end(data);
  } catch {
    logger.error(`404: ${resolved}`);
    res.writeHead(404, securityResponseHeaders());
    res.end("Not Found");
  }
}

/**
 * Gates for the HTTP handler. `boundHost` enables the loopback Host-header
 * check (rebinding defense, #468); `expectedToken` enables the token gate
 * on the entry document — the printed entry URL carries `?token=...`, and
 * the page is now gated like the WebSocket upgrade (#468 finding 2).
 * Static subresources (app.js, vendor bundles) stay token-free: they carry
 * no secret and a browser fetches them without the entry URL's query.
 */
export interface HttpGateOptions {
  expectedToken?: string;
  boundHost?: string;
}

export function createHttpHandler(
  serve: (
    res: http.ServerResponse,
    urlPath: string,
  ) => Promise<void> = serveStatic,
  opts: HttpGateOptions = {},
): http.RequestListener {
  return (req, res) => {
    if (req.method !== "GET") {
      res.writeHead(405, securityResponseHeaders());
      res.end();
      return;
    }
    // DNS-rebinding defense: on a loopback bind the Host header must name a
    // loopback host, or the request describes a rebound attacker origin.
    if (
      opts.boundHost !== undefined &&
      !isHostHeaderAllowed(req.headers.host, opts.boundHost)
    ) {
      res.writeHead(403, securityResponseHeaders());
      res.end("Forbidden");
      return;
    }
    // Strip the query string and decode percent-escapes before resolving the
    // file path: the printed entry URL is "/?token=...", which must serve
    // index.html, and "/..%2F.." style escapes must hit the boundary check.
    let pathname: string;
    try {
      pathname = decodeURIComponent(
        new URL(req.url || "/", "http://localhost").pathname,
      );
    } catch {
      res.writeHead(400, securityResponseHeaders());
      res.end("Bad Request");
      return;
    }
    // The entry document is token-gated (same check as the WS upgrade);
    // subresources are not — they carry no secret, and a browser fetches
    // them without the entry URL's query parameter. The gate compares
    // resolved paths so trailing-slash or encoded variants that resolve
    // onto index.html ("/index.html/", "/index.html%2f", "/index.html/.")
    // cannot skip it.
    if (opts.expectedToken && resolvesToEntryDocument(pathname)) {
      const token = new URL(
        req.url || "/",
        "http://localhost",
      ).searchParams.get("token");
      if (!isValidToken(token, opts.expectedToken)) {
        logger.warn(
          `[web-auth] 401 Unauthorized static request for ${pathname} from ${req.socket.remoteAddress}`,
        );
        res.writeHead(401, securityResponseHeaders());
        res.end("Unauthorized: Missing or invalid authentication token.\n");
        return;
      }
    }
    void serve(res, pathname);
  };
}
async function main() {
  const cfg = loadConfig();
  const args = process.argv.slice(2);
  const hostIdx =
    args.indexOf("--host") !== -1
      ? args.indexOf("--host")
      : args.indexOf("--bind");
  const host =
    hostIdx >= 0 && args[hostIdx + 1]
      ? args[hostIdx + 1]
      : (process.env.KERVAN_WEB_HOST ?? cfg.web?.host ?? DEFAULT_WEB_HOST);
  const portIdx = args.indexOf("--port");
  const port =
    portIdx >= 0 && args[portIdx + 1]
      ? parseInt(args[portIdx + 1], 10)
      : (cfg.web?.port ?? DEFAULT_WEB_PORT);
  const cwd = process.cwd();
  const expectedToken = loadExpectedToken();
  const allowedRoots = loadAllowedRoots(
    process.env[ALLOWED_ROOTS_ENV],
    cwd,
    (message) => logger.warn(`[web] ${message}`),
  );
  logger.info(`Allowed workspace roots: ${allowedRoots.join(", ")}`);

  // ── Crash containment (#421) ──
  // One socket error or one malformed header must not kill the gateway and
  // drop every live session. Log loudly and stay up: no supervision exists on
  // the default path (kervan-core never spawns this gateway; only the opt-in
  // systemd unit sets Restart=on-failure).
  process.on("uncaughtException", (err) => {
    logger.error(`UNCAUGHT: ${String(err)}`);
  });
  process.on("unhandledRejection", (err) => {
    logger.error(`UNHANDLED REJECTION: ${String(err)}`);
  });

  // Find daemon
  const daemons = discoverDaemons();
  const daemon = selectNewestDaemon(daemons);
  if (!daemon) {
    logger.error("No Kervan daemon found. Start one first with: kervan");
    process.exit(1);
  }
  logger.info(`Found daemon pid=${daemon.pid} cwd=${daemon.cwd}`);

  // HTTP server — loopback Host check + token-gated entry document (#468).
  const server = http.createServer(
    createHttpHandler(undefined, { expectedToken, boundHost: host }),
  );

  // Surface listen failures (e.g. port already in use) instead of letting the
  // unhandled 'error' event crash with a raw stack trace.
  server.on("error", (err: Error) => {
    logger.error(`Failed to start Kervan Web gateway: ${err.message}`);
    process.exit(1);
  });

  // Malformed client requests (parse errors, aborted connections) must not
  // crash the process — respond 400 and move on.
  server.on("clientError", (err: Error, socket) => {
    logger.warn(`[web] client error: ${err.message}`);
    if (socket.writable) {
      socket.end("HTTP/1.1 400 Bad Request\r\nConnection: close\r\n\r\n");
    }
  });

  // WebSocket server. maxPayload is explicit: browser messages carry JSON
  // actions including base64 image attachments, so 1 MiB would break the
  // feature — 20 MiB covers those while still cutting the ws default (100
  // MiB) by 5x. Oversized frames now emit a controlled 'error' event instead
  // of an unbounded allocation.
  const MAX_WS_PAYLOAD_BYTES = 20 * 1024 * 1024;
  const wss = new WebSocketServer({
    noServer: true,
    maxPayload: MAX_WS_PAYLOAD_BYTES,
  });

  wss.on("error", (err: Error) => {
    logger.error(`[web] websocket server error: ${err.message}`);
  });

  server.on("upgrade", (req, socket, head) => {
    // The upgrade socket has no 'error' listener by default — an ECONNRESET
    // between handshake writes would surface as uncaughtException.
    socket.on("error", (err: Error) => {
      logger.warn(`[web] upgrade socket error: ${err.message}`);
      socket.destroy();
    });
    // DNS-rebinding defense (#468): on a loopback bind the Host header must
    // name a loopback host. The Origin equality check below cannot catch a
    // rebound page — it sends its own domain in BOTH headers — so this is
    // the check that actually rejects the rebinding shape.
    if (!isHostHeaderAllowed(req.headers.host, host)) {
      logger.warn(
        `[web-auth] 403 Forbidden WebSocket upgrade from ${req.socket.remoteAddress} (host: ${req.headers.host})`,
      );
      socket.write(
        "HTTP/1.1 403 Forbidden\r\nContent-Type: text/plain\r\nConnection: close\r\n\r\nForbidden: Non-loopback Host header on a loopback bind.\n",
      );
      socket.destroy();
      return;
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
      socket.write(
        "HTTP/1.1 403 Forbidden\r\nContent-Type: text/plain\r\nConnection: close\r\n\r\nForbidden: Cross-origin WebSocket connections are not allowed.\n",
      );
      socket.destroy();
      return;
    }

    const reqUrl = parseRequestUrl(req.url, req.headers.host);
    if (!reqUrl) {
      logger.warn(
        `[web-auth] 400 Bad Request WebSocket upgrade (malformed URL/Host header) from ${req.socket.remoteAddress}`,
      );
      socket.write(
        "HTTP/1.1 400 Bad Request\r\nContent-Type: text/plain\r\nConnection: close\r\n\r\nBad Request: Malformed request URL or Host header.\n",
      );
      socket.destroy();
      return;
    }
    let token = reqUrl.searchParams.get("token");
    if (!token && req.headers.authorization) {
      const auth = req.headers.authorization;
      if (auth.startsWith("Bearer ")) {
        token = auth.slice(7).trim();
      }
    }
    if (!token && req.headers["x-kervan-token"]) {
      token = req.headers["x-kervan-token"] as string;
    }
    if (!token && req.headers["sec-websocket-protocol"]) {
      token = req.headers["sec-websocket-protocol"] as string;
    }

    if (!isValidToken(token, expectedToken)) {
      logger.warn(
        `[web-auth] 401 Unauthorized WebSocket upgrade attempt from ${req.socket.remoteAddress}`,
      );
      socket.write(
        "HTTP/1.1 401 Unauthorized\r\nContent-Type: text/plain\r\nConnection: close\r\n\r\nUnauthorized: Missing or invalid authentication token.\n",
      );
      socket.destroy();
      return;
    }

    const redactedUrl = (req.url || "").replace(
      /([?&])token=[^&]*/g,
      "$1token=[REDACTED]",
    );
    logger.info(`HTTP upgrade request (authenticated): ${redactedUrl}`);
    wss.handleUpgrade(req, socket, head, (ws) => {
      wss.emit("connection", ws, req);
    });
  });

  /**
   * Trust-card wait loop (Phase 2). The daemon refused `initialize` with a
   * structured `workspace_untrusted` deny, which only happens when the gate
   * is ENABLED (shadow mode never sends it) — and then DROPS the IPC
   * connection (the per-connection gate is fail-closed, not a wait state).
   * The browser has an operator, so instead of dying we park the websocket
   * in card state and wait for one `trustDecision` action: grant full,
   * downgrade to read-only, or deny.
   *
   * A grant runs `trust.add` (via="web") over a FRESH IPC connection — the
   * denied one is already closed by the daemon — which persists to the
   * GLOBAL config and refreshes the daemon's live trust view; the page then
   * reloads and re-handshakes into the now-admitted workspace. That fresh
   * connection completes `initialize` BEFORE `trust.add` (#435: the write
   * stays gated). A deny shows the clean blocked screen. No auto-grant and
   * no grant-by-timeout: the click is always the operator's, and an idle
   * expiry simply closes the socket (the safe default).
   */
  const TRUST_CARD_IDLE_MS = 15 * 60_000;
  async function runTrustCardFlow(
    ws: WebSocket,
    daemonSocket: string,
    grantPath: string,
    session: string,
  ): Promise<void> {
    await new Promise<void>((resolve) => {
      let idleTimer: NodeJS.Timeout | null = null;
      const finish = () => {
        if (idleTimer) clearTimeout(idleTimer);
        ws.removeListener("message", onMessage);
        ws.removeListener("close", onClose);
        resolve();
      };
      const onClose = () => finish();
      const armIdle = () => {
        idleTimer = setTimeout(() => {
          logger.warn(`[trust] card idle timeout (session=${session})`);
          if (ws.readyState === WebSocket.OPEN) ws.close();
          finish();
        }, TRUST_CARD_IDLE_MS);
      };
      const onMessage = async (raw: Buffer) => {
        const choice = parseTrustDecision(raw.toString());
        if (choice === null) return;
        finish();
        if (choice === "deny") {
          logger.warn(`[trust] operator denied workspace (session=${session})`);
          if (ws.readyState === WebSocket.OPEN) {
            ws.send(JSON.stringify({ type: "trustDenied", data: { session } }));
          }
          ws.close();
          return;
        }
        try {
          // #435: the grant rides its own connection (the deny closed the
          // original); `initialize` must come first — trust.add stays gated.
          const res = await grantWorkspaceTrust(new IpcClient(), {
            socketPath: daemonSocket,
            cwd,
            path: grantPath,
            scope: choice,
          });
          logger.info(
            `[trust] granted ${choice} via web card (session=${session}, path=${grantPath}, sha=${String(res?.entry?.path_sha256 || "").slice(0, 12)}…)`,
          );
          if (ws.readyState === WebSocket.OPEN) {
            ws.send(
              JSON.stringify({
                type: "trustGranted",
                data: { scope: choice, entry: res?.entry, session },
              }),
            );
          }
          // The live trust view was refreshed by trust.add; the page reloads
          // and re-handshakes into the now-admitted workspace.
          ws.close();
        } catch (err: any) {
          logger.error(`[trust] trust.add failed: ${err?.message || err}`);
          // #435: a failed grant is a VISIBLE outcome, not a silent loop.
          if (ws.readyState === WebSocket.OPEN) {
            ws.send(
              JSON.stringify({
                type: "trustError",
                data: {
                  session,
                  message: "Trust grant failed; see gateway log.",
                  remediation: trustGrantRemediation(grantPath),
                },
              }),
            );
          }
          ws.close();
        }
      };
      ws.on("message", onMessage);
      ws.on("close", onClose);
      armIdle();
    });
  }

  // Per-session turn state that outlives websocket connections (#651): the
  // browser's busy flag is client-only, so without a server-side record a
  // tab that dropped mid-turn reconnected with a stale busy nothing could
  // contradict. Keyed by shared session id ("home" / "web").
  const sessionTurns = new SessionTurnRegistry();

  wss.on("connection", async (ws: WebSocket, req: http.IncomingMessage) => {
    // A receiver error on this socket (oversized frame per maxPayload,
    // invalid UTF-8, protocol violation) must not reach uncaughtException —
    // log and let the close handler clean up the IPC connection.
    ws.on("error", (err: Error) => {
      logger.warn(`[web] client websocket error: ${err.message}`);
    });

    // Extract cwd from query parameter: ws://host/?cwd=/path/to/project
    const reqUrl = parseRequestUrl(req.url, req.headers.host);
    if (!reqUrl) {
      logger.error("[web] connection with unparseable request URL — closing");
      ws.close();
      return;
    }
    const queryCwd = reqUrl.searchParams.get("cwd");
    const requestedSession = reqUrl.searchParams.get("session");
    // Session ids are gateway-issued. Only the shared `home` session may be
    // requested explicitly; forwarding arbitrary ids would let one tab read
    // another tab's shared session.
    if (requestedSession !== null && requestedSession !== "home") {
      logger.warn("[web-auth] rejected client-supplied session id");
      ws.send(
        JSON.stringify({
          type: "error",
          message:
            "Client-supplied session ids are not accepted; only the shared 'home' session may be requested.",
        }),
      );
      ws.close();
      return;
    }
    const canonicalCwd = canonicalizePath(queryCwd || cwd);
    if (
      canonicalCwd === null ||
      !isAllowedWorkspace(canonicalCwd, allowedRoots)
    ) {
      logger.warn("[web-auth] rejected workspace outside the allowed roots");
      ws.send(
        JSON.stringify({
          type: "error",
          message: "Workspace path is not in the gateway's allowed roots.",
        }),
      );
      ws.close();
      return;
    }
    const wsCwd = canonicalCwd;
    const isHome = requestedSession === "home" || !queryCwd;
    const sharedSessionId = isHome ? "home" : "web";
    logger.info(
      `WebSocket client connected (cwd: ${wsCwd}, session: ${sharedSessionId})`,
    );

    // One navigation state per connection: slash commands construct a
    // fresh GatewayCommandBridge per dispatch, so /projects /home /back
    // only keep their memory if this object outlives each dispatch.
    const sessionState: GatewaySessionState = {
      lastProjectSession: null,
      lastProjectId: null,
      currentSessionId: sharedSessionId,
    };

    // Both connections must share identical init params so the daemon's
    // shared session key (cwd + shared_session_id) matches across both.
    const initParams = {
      cwd: wsCwd,
      settings: {},
      protocol_version: "1",
      shared_session_id: sharedSessionId,
    };

    // Each WS connection gets its own IPC client to the daemon — and thus
    // its own shared-session client id. Two tabs never share a stream.
    const ipc = new IpcClient();
    let initResult: WebInitializeResult;
    try {
      logger.info(`Connecting to daemon socket: ${daemon.socket}`);
      await ipc.connect(daemon.socket);
      logger.info("IPC connected, sending initialize...");
      initResult = await ipc.request<WebInitializeResult>(
        "initialize",
        initParams,
      );
    } catch (err: any) {
      // Workspace trust gate (Phase 2): a structured `workspace_untrusted`
      // deny only arrives when the daemon's gate is ENABLED — shadow mode
      // never blocks. The browser has an operator, so the denial is
      // interactive here: show the trust card and wait for the decision.
      const trustData = isWorkspaceUntrustedError(err);
      if (trustData) {
        const cardPath =
          typeof trustData.canonical_path === "string"
            ? canonicalizePath(trustData.canonical_path)
            : null;
        if (cardPath === null || !isAllowedWorkspace(cardPath, allowedRoots)) {
          logger.warn(
            "[web-auth] refused trust card for an unvalidated workspace",
          );
          ws.send(
            JSON.stringify({
              type: "error",
              message:
                "Workspace is not in the gateway's allowed roots; no trust grant offered.",
            }),
          );
          ws.close();
          return;
        }
        logger.warn(
          `[trust] untrusted workspace (session=${sharedSessionId}, cwd=${wsCwd}): ${cardPath}`,
        );
        if (ws.readyState === WebSocket.OPEN) {
          ws.send(
            JSON.stringify({
              type: "trustCard",
              data: {
                canonical_path: cardPath,
                path_sha256: trustData.path_sha256,
                reason: trustData.reason,
                remediation: trustData.remediation,
                message: `Workspace trust is required for ${cardPath}.`,
                cwd: wsCwd,
                session: sharedSessionId,
              },
            }),
          );
        }
        await runTrustCardFlow(ws, daemon.socket, cardPath, sharedSessionId);
        return;
      }
      logger.error(`IPC init failed: ${err.message}`);
      ws.send(
        JSON.stringify({
          type: "error",
          message: "Failed to connect to daemon; see gateway log.",
        }),
      );
      ws.close();
      return;
    }

    // A daemon that omits client_id cannot tell this tab's stream from
    // another client's; the shared ownership gate would forward everything.
    // Fail the connection closed instead of degrading to accept-all.
    if (typeof initResult?.client_id !== "number") {
      logger.warn(
        "[web-auth] daemon initialize omitted client_id — refusing connection",
      );
      ws.send(
        JSON.stringify({
          type: "error",
          message: "Daemon did not issue a client id; connection refused.",
        }),
      );
      ws.close();
      return;
    }
    let ownClientId: number = initResult.client_id;
    logger.info(
      `Ownership gate ACTIVE (client_id=${ownClientId}, session=${sharedSessionId})`,
    );
    // This tab's in-flight turns (submit/compact RPCs not yet resolved) —
    // guards terminal stream events, mirroring telegram's pending-resolver
    // check. A counter, not a boolean: the RPC lifetimes can overlap (a
    // compact rejected as "session busy" settles while the submit it
    // interrupted is still streaming) and the guard must outlive every
    // in-flight RPC.
    const pendingTurns = createPendingTurnTracker();
    // The daemon's outstanding permission asks, as seen on THIS tab's own
    // stream (#468): the only legitimate source for a durable allow rule —
    // the browser never gets to supply one.
    const pendingPermissions = new PendingPermissionTracker();

    // Assigned once the control channel exists (below); until then a daemon
    // drop during the attach await has nothing extra to tear down.
    let teardownIpc = () => {};
    // Stream tap unsubscribe for a tab that attached while a run streams on
    // another connection (#651) — assigned with the init reply.
    let unsubscribeTurnStream: () => void = () => {};

    const notifyDaemonDown = (err: Error) => {
      // Daemon loss also ends the detached-observer wait (#651): nothing
      // left to observe, release the connection now.
      teardownIpc();
      if (ws.readyState === WebSocket.OPEN) {
        logger.error(`[web] daemon IPC disconnected: ${err.message}`);
        ws.send(
          JSON.stringify({
            type: "error",
            message: "Daemon disconnected; see gateway log.",
          }),
        );
        ws.close();
      }
    };

    // Forward daemon stream events to browser (per-tab response stream).
    // Ownership gate (port of telegram PR #70): a shared-session daemon fans
    // every run's stream to ALL connected IPC clients. Keep only events
    // produced by THIS tab's own run — foreign-tab and untagged background
    // events are dropped. Global consumers (team/* DAG visualizer,
    // catalog/event) below stay unfiltered on purpose.
    ipc.onNotification("stream/event", (params) => {
      if (!isOwnStreamEvent(params, ownClientId)) return;
      // Track the daemon's permission asks so an `allow_always` can be
      // honored with a GATEWAY-DERIVED rule (#468) — see the permission
      // action below. Browser-supplied rules are ignored outright.
      const p = params as {
        type?: unknown;
        tool_use_id?: unknown;
        tool_name?: unknown;
      } | null;
      if (p?.type === "permission_request") {
        pendingPermissions.record(p.tool_use_id, p.tool_name);
      }
      // Response guard: never hand a terminal event (result/error) to a tab
      // with no run in flight — it would reset the tab's streaming state
      // mid-turn (telegram's pending-resolver check, adapted to web).
      if (
        !mayForwardTerminalEvent(params, ownClientId, pendingTurns.hasPending())
      ) {
        logger.info(
          `[ownership] dropped terminal stream event with no in-flight turn (client_id=${ownClientId})`,
        );
        return;
      }
      // #651: the terminal settles THIS connection's own run. When the tab
      // is gone, the outcome must survive for the next init; when the tab
      // sees the event itself, it needs no carried outcome.
      const terminal = terminalStreamType(p?.type);
      if (terminal && pendingTurns.hasPending()) {
        sessionTurns.recordTerminal(
          sharedSessionId,
          terminal,
          ws.readyState !== WebSocket.OPEN,
        );
      }
      const frame = JSON.stringify({ type: "stream", data: params });
      if (ws.readyState === WebSocket.OPEN) {
        ws.send(frame);
      }
      // A tab that (re)attached while a run streams on THIS connection
      // receives the run here (#651): its own IPC client never sees the
      // run's events (foreign ownership stamp), so the origin taps them out.
      sessionTurns.broadcast(sharedSessionId, frame);
    });

    // The daemon reassigns this connection's client id when the shared
    // session switches projects (scm_projects_switch). Web is THE
    // project-switching client. The notification is written through the same
    // ordered socket BEFORE the switch RPC response, so updating here is
    // race-free (audit F5 in the telegram port).
    ipc.onNotification("client_id_changed", (params) => {
      const next = (params as { client_id?: number } | null)?.client_id;
      if (typeof next === "number") {
        logger.info(
          `Daemon switched this connection to client_id=${next} (session=${sharedSessionId})`,
        );
        ownClientId = next;
      }
    });

    // Forward team execution events for live task DAG visualizer
    const teamMethods = [
      "team/started",
      "team/wave_started",
      "team/agent_progress",
      "team/agent_completed",
      "team/wave_paused",
      "team/wave_completed",
      "team/artifact_saved",
      "team/artifact_conflict",
      "team/error",
      "team/completed",
    ];
    for (const method of teamMethods) {
      ipc.onNotification(method, (params) => {
        if (ws.readyState === WebSocket.OPEN) {
          ws.send(JSON.stringify({ type: "teamEvent", method, data: params }));
        }
      });
    }

    // Forward catalog events for live graph & freshness updates
    ipc.onNotification("catalog/event", (params) => {
      if (ws.readyState === WebSocket.OPEN) {
        ws.send(JSON.stringify({ type: "catalogEvent", data: params }));
      }
    });
    ipc.onDisconnect(notifyDaemonDown);

    // Abort/permission ride a dedicated control channel — the daemon's
    // serial main-connection loop is parked while a turn is in flight.
    const control = await attachControlChannel({
      socketPath: daemon.socket,
      initParams,
      fallbackClient: ipc,
      onDisconnect: notifyDaemonDown,
    });

    // IPC teardown, deferred when a turn is still streaming at ws close
    // (#651 detached observer). Idempotent — daemon loss, ws close and the
    // run-settle path all funnel here.
    let ipcTornDown = false;
    let detachedCapTimer: NodeJS.Timeout | null = null;
    teardownIpc = () => {
      if (ipcTornDown) return;
      ipcTornDown = true;
      if (detachedCapTimer) {
        clearTimeout(detachedCapTimer);
        detachedCapTimer = null;
      }
      ipc.disconnect();
      control.close();
    };
    // When this connection is only the detached observer of a run and its
    // own dispatch has settled (the submit RPC's finally), release what the
    // close deferred. Gated on THIS connection's counter — another tab's
    // in-flight run on the shared session is none of its business.
    const maybeReleaseDetached = () => {
      if (ws.readyState !== WebSocket.OPEN && !pendingTurns.hasPending()) {
        teardownIpc();
      }
    };

    // Handle messages from browser
    ws.on("message", async (raw: Buffer) => {
      let msg: { action: string; [k: string]: unknown };
      try {
        msg = JSON.parse(raw.toString());
      } catch {
        return;
      }

      try {
        switch (msg.action) {
          case "submit": {
            const prompt = typeof msg.prompt === "string" ? msg.prompt : "";
            if (isSlashCommand(prompt)) {
              await handleSlashCommand({
                prompt,
                ipc,
                control,
                ws,
                sessionId: sharedSessionId,
                sessionState,
              });
              break;
            }

            const submitParams: Record<string, unknown> = {
              prompt,
            };
            const attachments = sanitizeAttachments(msg.attachments);
            if (attachments) submitParams.attachments = attachments;
            // A submit spans a whole agent turn — no timeout (0 disables).
            pendingTurns.begin();
            sessionTurns.begin(sharedSessionId);
            try {
              const result = await ipc.request(
                "submitMessage",
                submitParams,
                0,
              );
              if (ws.readyState === WebSocket.OPEN) {
                ws.send(JSON.stringify({ type: "submitDone", data: result }));
              }
            } finally {
              pendingTurns.end();
              sessionTurns.end(sharedSessionId);
              maybeReleaseDetached();
            }
            break;
          }
          case "abort": {
            // Via the control channel — see attachControlChannel.
            await control.request("abort");
            ws.send(JSON.stringify({ type: "abortDone" }));
            break;
          }
          case "compact": {
            // Compaction summarizes the whole context with an LLM call —
            // no timeout (0 disables). It can emit stream events of its own,
            // so it counts as a pending turn for the response guard.
            pendingTurns.begin();
            sessionTurns.begin(sharedSessionId);
            try {
              const result = await ipc.request("compact", undefined, 0);
              if (ws.readyState === WebSocket.OPEN) {
                ws.send(JSON.stringify({ type: "compactDone", data: result }));
              }
            } finally {
              pendingTurns.end();
              sessionTurns.end(sharedSessionId);
              maybeReleaseDetached();
            }
            break;
          }
          case "rpc": {
            // RPC passthrough: { action: 'rpc', method: '...', params: {...} }
            // Strictly allowlisted — never a mutation pass-through to the
            // daemon's full RPC surface (see rpcAllowlist.ts; the mailbox
            // action below has the same fail-closed shape).
            const rpcMethod: unknown = msg.method;
            if (
              typeof rpcMethod !== "string" ||
              !isRpcMethodAllowed(rpcMethod)
            ) {
              // The frontend reads failures from msg.data.error; echo the
              // method in the same shape. Log value is client-controlled —
              // strip control chars and truncate to prevent log forgery.
              const rejected = String(rpcMethod)
                .replace(/[^\x20-\x7e]/g, "")
                .slice(0, 80);
              logger.warn(`[web-auth] rejected rpc method: ${rejected}`);
              ws.send(
                JSON.stringify({
                  type: "rpcResult",
                  method: rejected,
                  data: { error: "Unsupported rpc method" },
                }),
              );
              break;
            }
            // #468 finding 5: rebuild params key-by-key against the
            // per-method schema (rpcParams.ts) before forwarding — unknown
            // keys are dropped, malformed params are rejected HERE, at the
            // gateway, not at the daemon.
            const sanitized = sanitizeRpcParams(rpcMethod, msg.params);
            if (!sanitized.ok) {
              logger.warn(`[web-auth] rejected rpc params: ${sanitized.error}`);
              ws.send(
                JSON.stringify({
                  type: "rpcResult",
                  method: rpcMethod,
                  data: { error: sanitized.error },
                }),
              );
              break;
            }
            // Passthrough target is daemon-defined; duration unknown → no timeout.
            const result = await ipc.request(rpcMethod, sanitized.params, 0);
            ws.send(
              JSON.stringify({
                type: "rpcResult",
                method: rpcMethod,
                data: result,
              }),
            );
            break;
          }
          case "mailbox": {
            // Read-only mailbox oversight: { action: 'mailbox', method: 'mailbox.*', params?: {...} }
            // Strictly whitelisted — never a mutation pass-through.
            if (!isMailboxMethod(msg.method)) {
              ws.send(
                JSON.stringify({
                  type: "mailboxResult",
                  method: msg.method,
                  error: "Unsupported mailbox method",
                }),
              );
              break;
            }
            const method = msg.method;
            const sanitized = sanitizeMailboxParams(method, msg.params);
            if (!sanitized.ok) {
              ws.send(
                JSON.stringify({
                  type: "mailboxResult",
                  method,
                  error: sanitized.error,
                }),
              );
              break;
            }
            // Daemon-defined read; duration unknown → no timeout.
            const mailboxData = await ipc.request(method, sanitized.params, 0);
            // Defensive normalization: daemon responses are untrusted, and the
            // browser renders whatever passes this boundary.
            const warnings: string[] = [];
            const normalized = normalizeMailboxResult(
              method,
              mailboxData,
              warnings,
            );
            for (const warning of warnings) logger.warn(warning);
            ws.send(
              JSON.stringify({
                type: "mailboxResult",
                method,
                data: normalized,
              }),
            );
            break;
          }
          case "data": {
            // SmartUI live binding: read/watch a whitelisted file
            void handleDataAction(DATA_ALLOWED_ROOT, ws, msg as DataMsg);
            break;
          }
          case "form": {
            // SmartUI form round-trip (#159): validate the correlated
            // submission, forward it as the same chat prompt the agent
            // already consumes, and echo formAck outcomes for the inline
            // feedback. Fire-and-forget — the terminal ack lands when the
            // daemon settles the submitMessage RPC (a whole agent turn).
            void handleFormAction(
              {
                ipc,
                beginTurn: () => {
                  pendingTurns.begin();
                  sessionTurns.begin(sharedSessionId);
                },
                endTurn: () => {
                  pendingTurns.end();
                  sessionTurns.end(sharedSessionId);
                  maybeReleaseDetached();
                },
              },
              ws,
              msg as FormMsg,
            );
            break;
          }
          case "permission": {
            // #468 finding 5: the browser supplies only {tool_use_id,
            // decision}. A durable rule for `allow_always` is derived from
            // the daemon's OWN pending permission_request (tracked on the
            // stream above) — any client-supplied rule is ignored, and an
            // allow_always without a matching pending ask fails closed.
            const toolUseId =
              typeof msg.tool_use_id === "string" ? msg.tool_use_id : "";
            if (!toolUseId || !isPermissionDecision(msg.decision)) {
              ws.send(
                JSON.stringify({
                  type: "error",
                  message: "Malformed permission decision",
                }),
              );
              break;
            }
            const decision = msg.decision as string;
            let rule: string | undefined;
            if (decision === "allow_always") {
              const pending = pendingPermissions.take(toolUseId);
              const derived = derivePermissionRule(pending?.toolName);
              if (!pending || !derived) {
                logger.warn(
                  `[web-auth] refused allow_always without a daemon pending ask (tool_use_id redacted)`,
                );
                ws.send(
                  JSON.stringify({
                    type: "error",
                    message:
                      "No pending permission request for this tool_use_id; durable allow refused",
                  }),
                );
                break;
              }
              rule = derived;
            }
            // Via the control channel so the gate resolves mid-turn
            // instead of auto-denying.
            await control.request("permissionResponse", {
              tool_use_id: toolUseId,
              decision,
              rule,
            });
            break;
          }
          default:
            ws.send(
              JSON.stringify({
                type: "error",
                message: `Unknown action: ${msg.action}`,
              }),
            );
        }
      } catch (err: any) {
        logger.error(`[web] message handler failed: ${err?.message || err}`);
        ws.send(
          JSON.stringify({
            type: "error",
            message: "Internal error; see gateway log.",
          }),
        );
      }
    });

    ws.on("close", () => {
      logger.info("WebSocket client disconnected");
      closeDataWatchers(ws);
      unsubscribeTurnStream();
      // Only an in-flight dispatch of THIS connection justifies staying
      // attached: another tab's run on the shared session is observed by
      // that tab's own connection, and a socket-less observer for it would
      // only add a stray cap timer.
      if (ipcTornDown || !pendingTurns.hasPending()) {
        teardownIpc();
        return;
      }
      // Detached observer (#651): a run is still streaming on this IPC
      // connection. The daemon drops a run whose writer is gone, so tearing
      // down now would kill it mid-flight AND leave no terminal outcome for
      // the next init — the exact stale-busy-on-reconnect shape. Keep the
      // connection attached so the run finishes and `recordTerminal` caps
      // the session record; the settle path or daemon loss releases it. The
      // cap bounds a wedged daemon.
      detachedCapTimer = setTimeout(() => {
        logger.warn(
          `[web] detached turn cap elapsed (session=${sharedSessionId}); releasing IPC`,
        );
        // A tab that reattached onto this run must not stay busy on an
        // outcome the gateway can no longer observe — settle it with a
        // synthetic terminal error (its stream handler clears the flag).
        sessionTurns.broadcast(
          sharedSessionId,
          JSON.stringify({
            type: "stream",
            data: {
              type: "error",
              code: "detached_turn_cap",
              message:
                "The gateway stopped observing this turn (10m cap); its final state is unknown.",
            },
          }),
        );
        sessionTurns.releaseSinks(sharedSessionId);
        teardownIpc();
      }, DETACHED_TURN_CAP_MS);
      detachedCapTimer.unref();
    });

    // Every handler is wired; only now tell the browser we are ready. It
    // replies to "init" immediately (session tokens, history tail) and the
    // WebSocket discards events emitted while no listener is attached.
    //
    // #651: attachView + subscribe + the init send are ONE synchronous
    // block — a stream notification cannot interleave, so a tab never
    // misses a terminal that lands between the reconcile check and the
    // stream tap. `turn_active`/`turn_outcome` are the gateway's
    // authoritative per-session turn state; the client reconciles its busy
    // flag from them instead of trusting its in-memory queryStartTime.
    const turnView = sessionTurns.attachView(sharedSessionId);
    if (turnView.active) {
      unsubscribeTurnStream = sessionTurns.subscribe(
        sharedSessionId,
        (frame) => {
          if (ws.readyState === WebSocket.OPEN) ws.send(frame);
        },
      );
    }
    logger.info("Initialize done, sending to browser");
    ws.send(
      JSON.stringify({
        type: "init",
        data: {
          ...initResult,
          turn_active: turnView.active,
          turn_outcome: turnView.outcome,
        },
        cwd: wsCwd,
        daemon: { pid: daemon.pid },
      }),
    );
  });

  server.listen(port, host, () => {
    for (const line of startupLogLines(
      host,
      port,
      expectedToken,
      cwd,
      daemon.pid,
      PUBLIC_DIR,
    )) {
      logger.info(line);
    }
  });
}

const isMainEntry = (() => {
  try {
    return (
      Boolean(process.argv[1]) &&
      import.meta.url === pathToFileURL(fs.realpathSync(process.argv[1])).href
    );
  } catch {
    return false;
  }
})();

if (isMainEntry) {
  main().catch((err) => {
    logger.error(`Fatal: ${err}`);
    process.exit(1);
  });
}
