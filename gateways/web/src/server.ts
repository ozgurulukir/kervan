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
import { isHostHeaderAllowed } from "./origin.js";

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
  type ControlChannel,
  type InitializeResult,
  type IpcMethodMap,
  type SubmitMessageParams,
} from "kervan-ipc";
import type { GatewaySessionState } from "kervan-ipc/gateway";
import { kervanHomeOpt, loadConfig } from "kervan-ipc/config";
import { isOwnStreamEvent } from "kervan-ipc/gateway";
import {
  createPendingTurnTracker,
  mayForwardTerminalEvent,
} from "./streamOwnership.js";
import { SessionTurnRegistry, terminalStreamType } from "./sessionTurns.js";
import {
  BUSY_SETTLE_MESSAGES,
  daemonTurnState,
  isBusyRefusal,
  watchOrphanTurn,
} from "./orphanTurn.js";
import { resolveTurnInit } from "./turnInit.js";
import { armDetachedCap } from "./detachedObserver.js";
import { handleSlashCommand, isSlashCommand } from "./commands.js";
import { handleFormAction, type FormMsg } from "./formChannel.js";
import {
  createDaemonConfigLogger,
  isWorkspaceUntrustedError,
  parseTrustDecision,
  trustCardFrame,
} from "./trustCard.js";
import { grantWorkspaceTrust, trustGrantRemediation } from "./trustGrant.js";
import { handleRpcAction, type RpcIpcTarget } from "./wsDispatch.js";
import {
  PendingPermissionTracker,
  derivePermissionRule,
  isPermissionDecision,
} from "./permissionGate.js";
import { securityResponseHeaders } from "./securityHeaders.js";
import {
  readSessionCookie,
  requestIsSecure,
  serializeSessionCookie,
} from "./sessionCookie.js";
import { PUBLIC_DIR, serveStatic, type StaticServe } from "./staticServe.js";
import { hardenSocket, startHeartbeat } from "./wsTransport.js";
import { createRejectionLog, type RejectionLog } from "./rejectionLog.js";
import {
  admitCwd,
  refuseDaemonIncompatible,
  refuseSession,
  refuseTrustCard,
  refuseTrustDenied,
} from "./wsReject.js";
import { createUpgradeHandler } from "./wsUpgrade.js";
export { createUpgradeHandler } from "./wsUpgrade.js";
import { createShutdownHandler } from "./gracefulShutdown.js";
import { sanitizeAttachments } from "./attachments.js";
import {
  canonicalizePath,
  isAllowedWorkspace,
  resolveGatewayRoots,
} from "./workspaceRoots.js";
import { logStartupIdentity } from "./buildIdentity.js";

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

// "/index.html/" and "/index.html%2f" skip a raw pathname compare but
// resolve onto index.html (see serveStatic), so the token gate compares
// resolved paths instead of the raw string.
const resolvesToEntryDocument = (pathname: string): boolean =>
  path.resolve(
    path.join(PUBLIC_DIR, pathname === "/" ? "index.html" : pathname),
  ) === path.resolve(path.join(PUBLIC_DIR, "index.html"));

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
  serve: StaticServe = serveStatic,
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
    // A browser cannot read the status of a refused WebSocket handshake, so
    // app.js probes this route after a pre-open close to tell a rotated or
    // revoked token (drop it, stop retrying) from a restarting daemon
    // (retry). It must remain a real, token-gated path: a nonexistent route
    // 404s and the probe's 401 branch becomes unreachable (#675 item 2).
    // The pathname is decoded before this check, so an encoded variant
    // ("/api%2Fauth") is gated here rather than falling through to static
    // serving — keep any future path-normalisation step on this side of it.
    if (pathname === "/api/auth") {
      const query = new URL(req.url || "/", "http://localhost").searchParams;
      const hdr = req.headers.authorization;
      const fromHdr = hdr?.startsWith("Bearer ") ? hdr.slice(7).trim() : null;
      // `||`, not `??`: an empty `?token=` must fall back to the header and
      // then the session cookie instead of shadowing a valid credential.
      const q = query.get("token");
      const fromCookie = readSessionCookie(req.headers.cookie);
      // Auth disabled: there is nothing to fail, so answer like a valid token.
      if (
        opts.expectedToken &&
        !isValidToken(q || fromHdr || fromCookie, opts.expectedToken)
      ) {
        logger.warn(
          `[web-auth] 401 Unauthorized auth probe from ${req.socket.remoteAddress}`,
        );
        res.writeHead(401, securityResponseHeaders());
        res.end("Unauthorized: Missing or invalid authentication token.\n");
        return;
      }
      res.writeHead(204, securityResponseHeaders());
      res.end();
      return;
    }
    // The entry document is token-gated (same check as the WS upgrade);
    // subresources are not — they carry no secret, and a browser fetches
    // them without the entry URL's query parameter. The gate compares
    // resolved paths so trailing-slash or encoded variants that resolve
    // onto index.html ("/index.html/", "/index.html%2f", "/index.html/.")
    // cannot skip it.
    let entryHeaders: http.OutgoingHttpHeaders | undefined;
    if (opts.expectedToken && resolvesToEntryDocument(pathname)) {
      const queryToken = new URL(
        req.url || "/",
        "http://localhost",
      ).searchParams.get("token");
      const token = queryToken ?? "";
      const tokenValid = isValidToken(token, opts.expectedToken);
      // #731/#733: the address-bar scrub leaves a reload with no query token,
      // so the session cookie authenticates reloads (as well as /api/auth and
      // the WebSocket upgrade). An explicit query token still wins over the
      // cookie so a stale URL token fails closed rather than silently reusing
      // an older session.
      const authenticated =
        queryToken !== null
          ? tokenValid
          : isValidToken(
              readSessionCookie(req.headers.cookie),
              opts.expectedToken,
            );
      if (!authenticated) {
        logger.warn(
          `[web-auth] 401 Unauthorized static request for ${pathname} from ${req.socket.remoteAddress}`,
        );
        res.writeHead(401, securityResponseHeaders());
        res.end("Unauthorized: Missing or invalid authentication token.\n");
        return;
      }
      if (tokenValid) {
        entryHeaders = {
          "Set-Cookie": serializeSessionCookie(token, requestIsSecure(req)),
        };
      }
    }
    void serve(res, pathname, req, entryHeaders);
  };
}
/**
 * Name a refused submit on the socket that made it. The daemon allows one submitter
 * per session (`session busy`, -32001: another tab, or a `smartui` button) and the
 * refusal produces no stream event at all, so the client cannot tell it from a slow
 * model. The generic catch below flattens it into "Internal error; see gateway log.",
 * which is both untruthful for a deliberate refusal and unusable for the operator.
 */
function rejectSubmit(ws: WebSocket, err: unknown): void {
  if (ws.readyState !== WebSocket.OPEN) return;
  // The daemon's own text stays off the wire, like the generic handler's: the
  // browser needs to know it was REFUSED and which situation it was in, not the
  // provider's string (which would ride into the markdown export). The CODE is the
  // protocol — -32001 is the one-submitter refusal — with the prose a fallback, and
  // a failure with no code named as never having reached the daemon at all.
  const code = (err as { code?: unknown } | null)?.code;
  // `busy` is the CLIENT's predicate: the prose above is a fallback for a
  // daemon that answered without a code, and the browser must not have to
  // re-derive the classification from a string.
  const busy = isBusyRefusal(err);
  const message = busy
    ? "Another turn is already running in this session"
    : code === undefined
      ? "The gateway could not reach the daemon, so the submit never arrived"
      : "The submit was refused by the daemon";
  const payload: Record<string, unknown> = {
    type: "submitRejected",
    message,
    action: "submit",
    busy,
  };
  if (typeof code === "number") payload.code = code;
  ws.send(JSON.stringify(payload));
}

/**
 * Every pre-init refusal looks the same to the browser: one error frame naming
 * the reason, then the socket goes away.
 */
function failInit(ws: WebSocket, message: string): void {
  ws.send(JSON.stringify({ type: "error", message }));
  ws.close();
}

/**
 * How long the `init` frame may wait on the daemon's turn probe. It is a hint, not
 * the answer the page is built from: `session.info` can park behind a compaction,
 * and past this the probe is "unknown" and the browser keeps its own guess.
 */
const TURN_PROBE_TIMEOUT_MS = 3_000;

/** The team-run notifications the live DAG visualizer draws. */
const TEAM_EVENT_METHODS = [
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

/** Relay them to this tab, as `teamEvent` frames. */
function forwardTeamEvents(
  ipc: Pick<ConnectionIpc, "onNotification">,
  ws: WebSocket,
): void {
  for (const method of TEAM_EVENT_METHODS) {
    ipc.onNotification(method, (params) => {
      if (ws.readyState === WebSocket.OPEN) {
        ws.send(JSON.stringify({ type: "teamEvent", method, data: params }));
      }
    });
  }
}

/** Stop every per-socket turn hook and empty the set. */
function stopTurnHooks(stops: Set<() => void>): void {
  for (const stop of stops) stop();
  stops.clear();
}

/**
 * A refused tab is told "a turn is running" and is then on its own: the run
 * belongs to another socket (or died with the previous gateway process), so no
 * terminal frame will reach it and the composer would stay locked until the
 * page reconnects (#741 review). Watch the daemon and settle it.
 */
export function watchBusySettle(
  ipc: Pick<ConnectionIpc, "request">,
  ws: WebSocket,
  intervalMs?: number,
): () => void {
  return watchOrphanTurn({
    poll: async () => (await daemonTurnState(ipc, TURN_PROBE_TIMEOUT_MS)).busy,
    send: (frame) => {
      if (ws.readyState === WebSocket.OPEN) ws.send(frame);
    },
    isLive: () => ws.readyState === WebSocket.OPEN,
    intervalMs,
    ...BUSY_SETTLE_MESSAGES,
  });
}

/**
 * The IPC surface one connection lifecycle needs. A factory is injected so a
 * harness can drive the post-handshake refusal routing over a real WebSocket
 * with a fake IPC client and no daemon (#786).
 */
export interface ConnectionIpc {
  connect(socketPath: string): Promise<void>;
  /**
   * Keyed-only (#1014): literal method names check params/results
   * against `IpcMethodMap`. A string overload here would silently
   * accept wrongly-typed params at keyed sites by falling back to it,
   * so the two genuinely dynamic dispatch sites (mailbox forwarder,
   * wsDispatch rpc) cast explicitly at the call instead.
   */
  request<M extends keyof IpcMethodMap>(
    method: M,
    params?: IpcMethodMap[M]["params"],
    timeoutMs?: number,
  ): Promise<IpcMethodMap[M]["result"]>;
  onNotification(method: string, handler: (params: unknown) => void): void;
  onDisconnect(handler: (error: Error) => void): void;
  disconnect(): Promise<void>;
}

/**
 * String-typed request for genuinely dynamic dispatch — the mailbox
 * forwarder, whose method names are serde aliases (`mailbox.*`), not
 * `IpcMethodMap` keys. The cast lives here so `ConnectionIpc` itself
 * stays keyed-only; the result is normalized from `unknown` by callers.
 */
function dynamicIpcRequest(
  ipc: ConnectionIpc,
  method: string,
  params: unknown,
): Promise<unknown> {
  // Bound: `request` reads `this.socket`, so extracting it unbound throws
  // (`this` is the wrapper/undefined, never the client).
  const request = ipc.request.bind(ipc) as unknown as (
    method: string,
    params?: unknown,
    timeoutMs?: number,
  ) => Promise<unknown>;
  return request(method, params, 0);
}

/** The control-channel surface the lifecycle needs (keyed, #1005). */
export interface ConnectionControl {
  request: ControlChannel["request"];
  close(): Promise<void> | void;
}

/** Everything a connection needs from the gateway's bootstrap. */
export interface ConnectionHandlerDeps {
  log: {
    info(message: string): void;
    warn(message: string): void;
    error(message: string): void;
  };
  rejectionLog: RejectionLog;
  /** cwd used when the tab did not ask for one. */
  cwd: string;
  allowedRoots: readonly string[];
  daemon: { socket: string; pid: number };
  sessionTurns: SessionTurnRegistry;
  /** Factory for the per-connection IPC client (a fake in the harness). */
  makeIpc: () => ConnectionIpc;
  /** Control-channel attacher, injected for the same reason. */
  attachControl: (opts: {
    socketPath: string;
    initParams: Record<string, unknown>;
    fallbackClient: ConnectionIpc;
    onDisconnect?: (error: Error) => void;
  }) => Promise<ConnectionControl>;
}

/**
 * Build the `wss.on("connection")` handler. Extracted from main() (#786) so
 * every post-handshake refusal (cwd, session, trust card, daemon mismatch) is
 * reachable from a test that accepts a real `ws` connection.
 */
export function createConnectionHandler(
  deps: ConnectionHandlerDeps,
): (ws: WebSocket, req: http.IncomingMessage) => Promise<void> {
  const { log, rejectionLog, cwd, allowedRoots, daemon, sessionTurns } = deps;
  const logConfigAlignment = createDaemonConfigLogger();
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
  async function runTrustCardFlow(
    ws: WebSocket,
    daemonSocket: string,
    grantPath: string,
    session: string,
  ): Promise<void> {
    const TRUST_CARD_IDLE_MS = 15 * 60_000;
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
          log.warn(`[trust] card idle timeout (session=${session})`);
          if (ws.readyState === WebSocket.OPEN) ws.close();
          finish();
        }, TRUST_CARD_IDLE_MS);
      };
      const onMessage = async (raw: Buffer) => {
        const choice = parseTrustDecision(raw.toString());
        if (choice === null) return;
        finish();
        if (choice === "deny") {
          if (ws.readyState === WebSocket.OPEN) {
            ws.send(JSON.stringify({ type: "trustDenied", data: { session } }));
          }
          // Terminal: the operator answered, and re-asking the same question
          // every retry is the #779 loop with a modal attached. The code rides
          // on top of the `trustDenied` frame above.
          refuseTrustDenied(ws, rejectionLog, cwd);
          return;
        }
        try {
          // #435: the grant rides its own connection (the deny closed the
          // original); `initialize` must come first — trust.add stays gated.
          const res = await grantWorkspaceTrust(deps.makeIpc(), {
            socketPath: daemonSocket,
            cwd,
            path: grantPath,
            scope: choice,
          });
          log.info(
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
          log.error(`[trust] trust.add failed: ${err?.message || err}`);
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

  return async (ws: WebSocket, req: http.IncomingMessage) => {
    // A receiver error on this socket (oversized frame per maxPayload,
    // invalid UTF-8, protocol violation) must not reach uncaughtException —
    // log and let the close handler clean up the IPC connection.
    hardenSocket(ws, { warn: (m) => log.warn(m) });
    ws.on("error", (err: Error) =>
      log.warn(`[web] client websocket error: ${err.message}`),
    );
    // Extract cwd from query parameter: ws://host/?cwd=/path/to/project
    const reqUrl = parseRequestUrl(req.url, req.headers.host);
    if (!reqUrl) {
      log.error("[web] connection with unparseable request URL — closing");
      ws.close();
      return;
    }
    const queryCwd = reqUrl.searchParams.get("cwd");
    const requestedSession = reqUrl.searchParams.get("session");
    // Session ids are gateway-issued. Only the shared `home` session may be
    // requested explicitly; forwarding arbitrary ids would let one tab read
    // another tab's shared session.
    if (requestedSession !== null && requestedSession !== "home") {
      refuseSession(ws, rejectionLog, requestedSession);
      return;
    }
    // Which refusal applies — gone vs. outside the roots — is decided in wsReject,
    // because the two need different fixes and must not share a log line (#784).
    const wsCwd = admitCwd(ws, rejectionLog, queryCwd || cwd, allowedRoots);
    if (wsCwd === null) return;
    const isHome = requestedSession === "home" || !queryCwd;
    const sharedSessionId = isHome ? "home" : "web";
    // The turn record's key (#741 review): the daemon's `session_id`, adopted at
    // init below, because a cwd is only a guess at it. `runKey` is the key the
    // dispatch in flight began under, so a `/projects` switch cannot orphan it.
    let turnKey = `${wsCwd}\u0000${sharedSessionId}`;
    let runKey = turnKey;
    log.info(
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
    const ipc = deps.makeIpc();
    let initResult: InitializeResult;
    try {
      log.info(`Connecting to daemon socket: ${daemon.socket}`);
      await ipc.connect(daemon.socket);
      log.info("IPC connected, sending initialize...");
      initResult = await ipc.request("initialize", initParams);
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
          // Permanent either way, so a retry would be offered the same card and
          // refused the same way (#779 rule). The frame says "not validated"
          // rather than "outside the roots", because `cardPath === null` (the
          // path vanished between the daemon's gate check and this realpath) is
          // not an outside-roots failure — the #784 misdirection, one branch on.
          const refusedCard = cardPath || trustData.canonical_path || wsCwd;
          refuseTrustCard(ws, rejectionLog, refusedCard);
          return;
        }
        log.warn(
          `[trust] untrusted workspace (session=${sharedSessionId}, cwd=${wsCwd}): ${cardPath}`,
        );
        if (ws.readyState === WebSocket.OPEN) {
          ws.send(trustCardFrame(trustData, cardPath, wsCwd, sharedSessionId));
        }
        await runTrustCardFlow(ws, daemon.socket, cardPath, sharedSessionId);
        return;
      }
      log.error(`IPC init failed: ${err.message}`);
      failInit(ws, "Failed to connect to daemon; see gateway log.");
      return;
    }

    // A daemon that omits client_id cannot tell this tab's stream from
    // another client's; the shared ownership gate would forward everything.
    // Fail the connection closed instead of degrading to accept-all.
    if (typeof initResult?.client_id !== "number") {
      // Permanent for this daemon build: retrying cannot make it issue a
      // client id, and `onopen` has already reset the tab's retry budget, so a
      // bare close here is the #779 loop again (#779 rule).
      refuseDaemonIncompatible(ws, rejectionLog);
      return;
    }
    let ownClientId: number = initResult.client_id;
    // The daemon NAMES the session in its initialize reply, so the turn record is
    // filed under the truth rather than a cwd guess `/projects` invalidates
    // (#741 review) — adopted before the message handler is wired below.
    if (initResult.session_id) turnKey = initResult.session_id;
    logConfigAlignment(initResult, kervanHomeOpt(), log);
    // `busy` for the init frame is bounded, and a daemon too old to name itself
    // in initialize still gets one chance to name it here.
    const probe = await daemonTurnState(ipc, TURN_PROBE_TIMEOUT_MS);
    if (!initResult.session_id && probe.sessionId) turnKey = probe.sessionId;
    log.info(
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
    // Every hook this socket armed against a turn: the stream tap of a run it
    // reattached onto, and the settle watch a refusal armed. One set, because
    // a new submit on this socket owns the turn now and both would otherwise
    // fire a terminal into it (#741 review).
    const turnStops = new Set<() => void>();

    const notifyDaemonDown = (err: Error) => {
      // Daemon loss also ends the detached-observer wait (#651): nothing
      // left to observe, release the connection now.
      teardownIpc();
      if (ws.readyState === WebSocket.OPEN) {
        log.error(`[web] daemon IPC disconnected: ${err.message}`);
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
        log.info(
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
          runKey,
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
      sessionTurns.broadcast(runKey, frame);
    });

    // The daemon reassigns this connection's client id when the shared
    // session switches projects (scm_projects_switch). Web is THE
    // project-switching client. The notification is written through the same
    // ordered socket BEFORE the switch RPC response, so updating here is
    // race-free (audit F5 in the telegram port).
    ipc.onNotification("client_id_changed", (params) => {
      const next = (params as { client_id?: number } | null)?.client_id;
      if (typeof next === "number") {
        log.info(
          `Daemon switched this connection to client_id=${next} (session=${sharedSessionId})`,
        );
        ownClientId = next;
        // A switch moves this connection to another SESSION, not just another
        // client id (#741 review): the record has to move with it, or a live run
        // this gateway dispatched reads as one it never saw.
        void daemonTurnState(ipc, TURN_PROBE_TIMEOUT_MS).then((p) => {
          if (p.sessionId) turnKey = p.sessionId;
          else
            log.warn(
              "[web] could not re-key this connection after a project switch; its turn record stays on the previous session",
            );
        });
      }
    });

    forwardTeamEvents(ipc, ws);

    // Forward catalog events for live graph & freshness updates
    ipc.onNotification("catalog/event", (params) => {
      if (ws.readyState === WebSocket.OPEN) {
        ws.send(JSON.stringify({ type: "catalogEvent", data: params }));
      }
    });
    ipc.onDisconnect(notifyDaemonDown);

    // Abort/permission ride a dedicated control channel — the daemon's
    // serial main-connection loop is parked while a turn is in flight.
    const control = await deps.attachControl({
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
    // One way to start and finish a dispatch (#741 review): its own run
    // supersedes the last one's hooks.
    /** The key the form channel's dispatch began under (it reports no id). */
    let formRunId = turnKey;
    const beginRun = () => {
      stopTurnHooks(turnStops);
      pendingTurns.begin();
      sessionTurns.begin((runKey = turnKey));
      return runKey;
    };
    // Settles the key its OWN dispatch began under (#741 review): dispatches can
    // overlap, so reading `runKey` here would drain a live run and strand the other.
    const endRun = (key: string) => {
      pendingTurns.end();
      sessionTurns.end(key);
      maybeReleaseDetached();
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

            const submitParams: SubmitMessageParams = {
              prompt,
            };
            const attachments = sanitizeAttachments(msg.attachments);
            if (attachments) submitParams.attachments = attachments;
            // A submit spans a whole agent turn — no timeout (0 disables).
            const runId = beginRun();
            try {
              const result = await ipc.request(
                "submitMessage",
                submitParams,
                0,
              );
              if (ws.readyState === WebSocket.OPEN) {
                ws.send(JSON.stringify({ type: "submitDone", data: result }));
              }
            } catch (err) {
              rejectSubmit(ws, err);
              if (isBusyRefusal(err)) turnStops.add(watchBusySettle(ipc, ws));
            } finally {
              endRun(runId);
            }
            break;
          }
          case "abort": {
            // Nothing left to observe: the operator ended the turn.
            stopTurnHooks(turnStops);
            // Via the control channel — see attachControlChannel.
            await control.request("abort");
            ws.send(JSON.stringify({ type: "abortDone" }));
            break;
          }
          case "compact": {
            // Compaction summarizes the whole context with an LLM call —
            // no timeout (0 disables). It can emit stream events of its own,
            // so it counts as a pending turn for the response guard.
            const runId = beginRun();
            try {
              const result = await ipc.request("compact", undefined, 0);
              if (ws.readyState === WebSocket.OPEN) {
                ws.send(JSON.stringify({ type: "compactDone", data: result }));
              }
            } finally {
              endRun(runId);
            }
            break;
          }
          case "rpc": {
            await handleRpcAction({
              method: msg.method,
              params: msg.params,
              // Bound for the same reason as dynamicIpcRequest: the wrapper
              // object is not the client, so an unbound reference loses `this`.
              ipc: {
                request: ipc.request.bind(ipc) as RpcIpcTarget["request"],
              },
              ws,
              warn: (m) => log.warn(m),
            });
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
            const mailboxData = await dynamicIpcRequest(
              ipc,
              method,
              sanitized.params,
            );
            // Defensive normalization: daemon responses are untrusted, and the
            // browser renders whatever passes this boundary.
            const warnings: string[] = [];
            const normalized = normalizeMailboxResult(
              method,
              mailboxData,
              warnings,
            );
            for (const warning of warnings) log.warn(warning);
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
            // SmartUI live binding; a null root (no state root, #669) is refused by the channel.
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
                  formRunId = beginRun();
                },
                endTurn: () => endRun(formRunId),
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
                log.warn(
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
        log.error(`[web] message handler failed: ${err?.message || err}`);
        ws.send(
          JSON.stringify({
            type: "error",
            message: "Internal error; see gateway log.",
          }),
        );
      }
    });

    ws.on("close", () => {
      log.info("WebSocket client disconnected");
      closeDataWatchers(ws);
      stopTurnHooks(turnStops);
      // Only an in-flight dispatch of THIS connection justifies staying
      // attached: another tab's run on the shared session is observed by
      // that tab's own connection, and a socket-less observer for it would
      // only add a stray cap timer.
      if (ipcTornDown || !pendingTurns.hasPending()) {
        teardownIpc();
        return;
      }
      // Detached observer (#651): a run is still streaming on this IPC
      // connection, and the daemon drops a run whose writer is gone, so tearing
      // down now would kill it mid-flight and leave no terminal outcome for the
      // next init. Keep it attached (capped) and let the cap settle it.
      detachedCapTimer = armDetachedCap(
        {
          key: runKey,
          turns: sessionTurns,
          release: teardownIpc,
          session: sharedSessionId,
          warn: (m) => log.warn(m),
        },
        DETACHED_TURN_CAP_MS,
      );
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
    // #741: a gateway that restarted mid-turn has no record for this session,
    // and an empty registry would report the run as finished — the daemon's own
    // answer (asked above, before any dispatch could arrive) is what
    // `resolveTurnInit` falls back to. Attach/tap/init-send stay one synchronous
    // block (see turnInit.ts); this line only reads what was already awaited.
    const daemonBusy = sessionTurns.isActive(turnKey) ? null : probe.busy;
    const turnInit = resolveTurnInit({
      turns: sessionTurns,
      sessionId: turnKey,
      daemonBusy,
      send: (frame) => {
        if (ws.readyState === WebSocket.OPEN) ws.send(frame);
      },
      isLive: () => ws.readyState === WebSocket.OPEN,
      probe: async () =>
        (await daemonTurnState(ipc, TURN_PROBE_TIMEOUT_MS)).busy,
      warn: (m) => log.warn(m),
    });
    turnStops.add(turnInit.stop);
    log.info("Initialize done, sending to browser");
    // The daemon probe above widened this window: a tab that closed meanwhile
    // must not get a send on a dead socket, and the tap/watch armed for it must
    // not outlive it.
    if (ws.readyState !== WebSocket.OPEN) return stopTurnHooks(turnStops);
    ws.send(
      JSON.stringify({
        type: "init",
        data: {
          ...initResult,
          turn_active: turnInit.active,
          turn_outcome: turnInit.outcome,
        },
        cwd: wsCwd,
        daemon: { pid: daemon.pid },
      }),
    );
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
  const allowedRoots = resolveGatewayRoots(
    args,
    cfg.web?.allowed_roots,
    cwd,
    (message) => logger.warn(`[web] ${message}`),
  );
  // Which build is running, and whether the modules on disk postdate this
  // process — the half-upgrade signature (#952) — logged beside the roots the
  // same build enforces.
  logStartupIdentity(
    import.meta.url,
    (m) => logger.info(m),
    (m) => logger.warn(m),
  );
  logger.info(`Allowed workspace roots: ${allowedRoots.join(", ")}`);
  // A tab that cannot know retrying is hopeless retries once per second
  // (#779): one line per value per minute, suppressed count folded in.
  const rejectionLog = createRejectionLog({ warn: (m) => logger.warn(m) });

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
  const MAX_WS_CLIENTS = 32;
  server.maxConnections = 128;
  const wss = new WebSocketServer({
    noServer: true,
    maxPayload: MAX_WS_PAYLOAD_BYTES,
  });

  wss.on("error", (err: Error) => {
    logger.error(`[web] websocket server error: ${err.message}`);
  });
  // The sweep terminates unresponsive sockets (close 1006); it must stop
  // before the shutdown drain so it cannot race the deliberate 1012 closes.
  const stopHeartbeat = startHeartbeat(wss, { warn: (m) => logger.warn(m) });

  server.on(
    "upgrade",
    createUpgradeHandler(wss, {
      host,
      expectedToken,
      maxClients: MAX_WS_CLIENTS,
    }),
  );

  // Per-session turn state that outlives websocket connections (#651): the
  // browser's busy flag is client-only, so without a server-side record a
  // tab that dropped mid-turn reconnected with a stale busy nothing could
  // contradict. Keyed by shared session id ("home" / "web").
  const sessionTurns = new SessionTurnRegistry();

  const handleConnection = createConnectionHandler({
    log: logger,
    rejectionLog,
    cwd,
    allowedRoots,
    daemon,
    sessionTurns,
    makeIpc: () => new IpcClient(),
    attachControl: (opts) =>
      attachControlChannel({
        ...opts,
        // The real client satisfies the injected surface; only the unused
        // `call` member makes the structural cast necessary at this seam.
        fallbackClient: opts.fallbackClient as IpcClient,
      }),
  });
  wss.on("connection", (ws, req) => {
    void handleConnection(ws, req);
  });

  // A deliberate stop must drain sockets with a transient close code and
  // report success to systemd (#787). No IPC teardown here: a turn may still
  // be in flight, and the reconnect re-derives its state from `init`.
  createShutdownHandler({
    wss,
    httpServer: server,
    log: logger,
    exit: (code) => process.exit(code),
    register: (signal, handler) => process.on(signal, handler),
    beforeDrain: stopHeartbeat,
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
