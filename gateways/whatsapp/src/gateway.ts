/**
 * WhatsApp Gateway — main process.
 * Orchestrates config load, Baileys init, daemon discovery, message loop, and PID lifecycle.
 * Hardware AES-256-CBC on Zhaoxin/VIA CPUs is patched via `_aes_cbc_shim.js` (`src/cryptoPatch.ts`).
 */
import * as fs from "fs";
import {
  defaultConfigPath,
  loadWhatsAppConfig,
  validateAllowFrom,
  watchConfig,
  type WhatsAppConfig,
} from "./config.js";
import { isAllowed, validateE164, normalizeJid } from "./allowlist.js";
import { RateLimiter } from "./rateLimiter.js";
import {
  formatForWhatsApp,
  splitMessage,
  formatToolUse,
  formatError,
} from "./formatter.js";
import { MessageQueue } from "./messageQueue.js";
import { runReconnectLoop } from "./reconnect.js";
import { createDaemonConnector, type DaemonInfo } from "./daemon.js";
import { IpcClient } from "kervan-ipc/client";
import {
  attachControlChannel,
  buildDaemonInitParams,
  installGatewayErrorHandlers,
  type ControlChannel,
} from "kervan-ipc";
import { TurnBusyError, TurnSession, type TurnEvent } from "kervan-ipc/gateway";
import {
  isWorkspaceUntrustedError,
  workspaceUntrustedMessage,
} from "kervan-ipc/trust";
import { createLogger } from "kervan-ipc/logger";
import { SessionManager } from "./session.js";
import {
  pidFilePath,
  prepareStateRoot,
  refuseNoStateRoot,
  removePidFileAt,
  requireAuthDir,
  writePidFileAt,
  type StateRootSeams,
} from "./stateRoot.js";
import { SenderTracker } from "./senderTracker.js";
import { LATE_PERMISSION_ACK, PermissionManager } from "./permission.js";
import {
  parseCommand,
  isRegisteredCommand,
  dispatchCommand,
  COMMAND_REGISTRY,
  setGatewayInfo,
  setDaemonMetrics,
  setDaemonInfo,
} from "./commands.js";
import { MediaHandler } from "./media.js";
import { handleQuotedMedia, quotedMessage } from "./quotedMedia.js";
import { SocketBindingRegistry } from "./socketBindings.js";

const logger = createLogger("whatsapp");

const SHUTDOWN_TIMEOUT_MS = 10_000;
/** Characters of the raw tool input shown when no description is available. */
const TOOL_INPUT_PREVIEW_CHARS = 200;
/** Cap for tool error output shown in chat. */
const TOOL_OUTPUT_PREVIEW_CHARS = 500;
/** Maximum outbound message chunks sent in a single reply fan-out (#534). */
const MAX_OUTBOUND_CHUNKS = 20;
/** Idle-turn watchdog for the shared TurnSession (#959). */
const TURN_WATCHDOG_MS = 10 * 60 * 1000;
/** Notice sent when a turn is lost (watchdog release or RPC backstop). */
const TURN_LOST_TEXT =
  "⚠️ Turn response was lost — the session has been released. Please retry.";
/**
 * Pre-flight submit failure when no daemon connection exists: the turn
 * was never submitted, so its entry can safely requeue (#1040). The
 * message is the identity check in `processQueue` — keep them in sync.
 */
const NOT_CONNECTED_MESSAGE = "Not connected to the daemon";
/** One-per-outage notice for messages requeued across a disconnect (#1040). */
const DISCONNECT_QUEUED_TEXT =
  "⏳ Daemon connection lost — your message is queued and will be sent when it returns.";
/** Bound a quoted-media I/O seam so one stalled download cannot wedge the batch. */
const QUOTED_MEDIA_TIMEOUT_MS = 30_000;
export async function boundedQuotedMedia<T>(
  work: Promise<T>,
  label: string,
  onLate?: (value: T) => void,
  timeoutMs = QUOTED_MEDIA_TIMEOUT_MS,
): Promise<T | null> {
  let timer: NodeJS.Timeout | undefined;
  let timedOut = false;
  // Observe a late success so a temp file written after the deadline is not
  // orphaned; the race still resolves at the deadline.
  void work.then(
    (value) => {
      if (timedOut && value != null) onLate?.(value);
    },
    () => {},
  );
  try {
    return await Promise.race([
      work,
      new Promise<null>((resolve) => {
        timer = setTimeout(() => {
          timedOut = true;
          logger.warn(`${label} timed out after ${timeoutMs}ms`);
          resolve(null);
        }, timeoutMs);
      }),
    ]);
  } finally {
    if (timer) clearTimeout(timer);
  }
}

export interface GatewayOptions {
  configPath?: string;
}

export interface StartSeams extends StateRootSeams {
  connect?: () => Promise<{ sock: any; client: IpcClient }>;
  attachControl?: typeof attachControlChannel;
  installErrorHandlers?: typeof installGatewayErrorHandlers;
  setupShutdown?: (sock: any) => void;
}

/** Test seams for the daemon reconnect loop (#1201). */
export interface ReconnectSeams {
  sleep?: (ms: number) => Promise<void>;
  attachControl?: typeof attachControlChannel;
}

export class WhatsAppGateway {
  private config!: WhatsAppConfig;
  private configWatcher: fs.FSWatcher | null = null;
  /** Baileys session; created in `start()` once the config checks pass. */
  private session!: SessionManager;
  private daemonConnector: ReturnType<typeof createDaemonConnector>;
  private ipcClient: IpcClient | null = null;
  private control: ControlChannel | null = null;
  private daemonInfo: DaemonInfo | null = null;
  private rateLimiter: RateLimiter;
  private messageQueue: MessageQueue;
  private shuttingDown = false;
  private configPath: string;
  /** Pid file path, or `null` with no state root (resolved in `prepareRun`). */
  private pidFile: string | null = null;

  private senderTracker: SenderTracker;
  private permissionManager: PermissionManager;
  private mediaHandler: MediaHandler;

  // Senders waiting for the active slot to be released (#534)
  private waitingSenders = new Set<string>();
  // Deferred retries drain from their own loop's `finally` (#1040).
  private deferredRetrySenders = new Set<string>();
  private sock: any = null;
  private socketBindings = new SocketBindingRegistry();
  private ownClientId: number | null = null; // null = legacy daemon
  // Reply target pinned at turn start so an inbound group message from the
  // same phone cannot retarget an in-flight DM turn (#470).
  private turnTargets = new Map<string, { jid: string; isGroup: boolean }>();
  /**
   * Shared turn-session state machine (#959): single active turn,
   * chunk accumulation, RPC backstop, idle watchdog. Created lazily
   * (and reset on reconnect) so tests can drive `processQueue`
   * without a full connect.
   */
  private turnSession: TurnSession<string> | null = null;
  /** Socket captured by `setupStreamHandler` for `onEvent` sends. */
  private streamSock: any = null;
  /** One notice per outage: reset only after a submit resolves, so a flicker
   *  cannot re-arm it; each outage notifies once (#1040). */
  private disconnectNoticeSent = false;
  /** Attachments of the submitting entry. Invariant: `submitTurn` snapshots
   *  this synchronously under the single active slot; a queued-mode caller
   *  must pass the entry explicitly instead of relying on this field. */
  private currentEntry: {
    attachments?: unknown[];
    imagePaths: string[];
  } | null = null;

  constructor(options?: GatewayOptions) {
    this.configPath = options?.configPath ?? defaultConfigPath();
    // Path resolution (and refusal) happens in prepareRun(), not here (#705).
    this.daemonConnector = createDaemonConnector();
    this.rateLimiter = new RateLimiter();
    this.messageQueue = new MessageQueue();
    this.senderTracker = new SenderTracker();
    this.permissionManager = new PermissionManager(this.senderTracker);
    this.mediaHandler = new MediaHandler();
  }

  /** Everything the run needs from the state root, resolved **once** (#705):
   *  refuse, adopt a pre-#705 credential dir, open the log `/gateway` reports,
   *  pin the pid file, and build the session on that credential dir. The seams
   *  are honoured, so a test drives this without touching the operator home. */
  private prepareRun(
    seams: StateRootSeams,
    config: WhatsAppConfig,
  ): { logFile: string | null } {
    const logFile = prepareStateRoot(seams);
    const authDir = requireAuthDir(seams);
    this.pidFile = pidFilePath(seams);
    this.session = new SessionManager(
      authDir,
      config.phoneNumber ?? undefined,
      config.proxy ?? undefined,
    );
    this.session.onSocketReplaced((sock) => this.rebindSocketHandlers(sock));
    return { logFile };
  }

  /** 4.1 — Start: config → prepareRun → connect → publishRunState. */
  async start(seams: StartSeams = {}): Promise<void> {
    logger.info("WhatsApp Gateway starting...");

    this.config = loadWhatsAppConfig(this.configPath);
    this.mediaHandler.setMaxMediaSizeMb(this.config.mediaMaxSizeMb);

    if (!this.config.enabled) {
      // Empty configPath means no state root; the default `enabled: false` would hide that.
      if (!this.configPath) refuseNoStateRoot(seams);
      logger.info(
        "WhatsApp is disabled in configuration (whatsapp.enabled = false). Exiting.",
      );
      (seams.exit ?? process.exit)(0);
    }

    const { logFile } = this.prepareRun(seams, this.config);

    const validAllow = validateAllowFrom(this.config);
    for (const entry of this.config.allowFrom) {
      if (!validateE164(entry)) {
        logger.warn(`Invalid E.164 number in allowFrom, skipping: ${entry}`);
      }
    }
    this.config.allowFrom = validAllow;

    if (validAllow.length === 0) {
      throw new Error(
        "Cannot start WhatsApp gateway because allowFrom is empty or invalid. To fix, set at least one E.164 number in config.json.",
      );
    }

    this.configWatcher = watchConfig(this.configPath, (newConfig) => {
      const validAllow = validateAllowFrom(newConfig);
      if (validAllow.length === 0) {
        logger.warn(
          "Ignoring config reload because allowFrom is empty or invalid.",
        );
        return;
      }
      logger.info("Config reloaded.");
      this.config = { ...newConfig, allowFrom: validAllow };
      this.mediaHandler.setMaxMediaSizeMb(this.config.mediaMaxSizeMb);
    });

    const { sock, client } = await (seams.connect
      ? seams.connect()
      : this.connect(seams));
    this.publishRunState(this.sock ?? sock, client, logFile, seams);
    logger.info("WhatsApp Gateway is ready.");
  }

  /** Initialize Baileys session, connect to daemon, and attach control channel. */
  private async connect(
    seams: StartSeams = {},
  ): Promise<{ sock: any; client: IpcClient }> {
    logger.info("Initializing WhatsApp connection...");
    const sock = await this.session.initialize();
    this.sock = sock;
    logger.info("Discovering Kervan daemon...");
    const { client, info, clientId } =
      await this.daemonConnector.discoverAndConnect(
        60_000,
        5_000,
        this.config.sharedSessionId,
      );
    this.ipcClient = client;
    this.daemonInfo = info;
    this.ownClientId = clientId;
    this.watchClientIdChanges(client);
    setDaemonInfo({
      pid: info.pid,
      session_id: info.session_id,
      cwd: info.cwd,
    });
    this.control = await (seams.attachControl ?? attachControlChannel)({
      socketPath: info.socket,
      initParams: buildDaemonInitParams(info, this.config.sharedSessionId),
      fallbackClient: client,
    });
    setDaemonMetrics({
      reconnectCount: this.daemonConnector.reconnectCount,
      lastConnectAt: this.daemonConnector.lastConnectAt,
    });
    logger.info(
      `Connected to daemon pid=${info.pid} session=${info.session_id}`,
    );
    return { sock, client };
  }

  /** Publish gateway info, wire stream/inbound/disconnect/shutdown handlers, and write PID file. */
  private publishRunState(
    sock: any,
    client: IpcClient,
    logFile: string | null,
    seams: StartSeams = {},
  ): void {
    setGatewayInfo({
      pid: process.pid,
      startTime: Date.now(),
      logFile: logFile ?? "",
      name: "WhatsApp",
    });
    logger.info(
      `Registered ${COMMAND_REGISTRY ? Object.keys(COMMAND_REGISTRY).length : 0} commands.`,
    );
    // Baileys may have replaced the socket while daemon discovery ran; always
    // wire the current one, never the value captured by the caller.
    const current = this.sock ?? sock;
    this.setupStreamHandler(current);
    client.onDisconnect(() => {
      if (!this.shuttingDown) {
        logger.warn("Daemon connection lost. Attempting reconnect...");
        void this.reconnectDaemon();
      }
    });
    this.setupInboundHandler(current);
    this.writePidFile();
    (seams.installErrorHandlers ?? installGatewayErrorHandlers)(logger);
    (seams.setupShutdown ?? ((s) => this.setupShutdownHandlers(s)))(current);
  }

  /** A fresh Baileys socket replaces the old emitter: dispose the old inbound
   *  binding and point outbound turn sends at the new socket. The daemon
   *  stream subscription is IPC-side; it is (re)bound when a daemon client
   *  connects, not when the Baileys emitter is replaced. */
  private rebindSocketHandlers(sock: any): void {
    this.sock = sock;
    this.streamSock = sock;
    this.setupInboundHandler(sock);
  }

  /** 4.2 — Inbound pipeline: WhatsApp msg → queue → daemon. */
  private setupInboundHandler(sock: any): void {
    const inbound = async (m: any) => {
      if (this.shuttingDown) return;
      const messages = m.messages || [];

      // An unawaited listener throw becomes an unhandled rejection: contain
      // each batch entry individually.
      for (const msg of messages) {
        try {
          await this.processIncomingMessage(sock, msg);
        } catch (err: any) {
          logger.error(`Inbound message handler error: ${err?.message ?? err}`);
        }
      }
    };
    this.socketBindings.bindInbound(sock, "messages.upsert", inbound);
  }

  /** Dedup → policy → allowlist → rate limit → queue → submitMessage RPC. */
  private async processIncomingMessage(sock: any, msg: any): Promise<void> {
    const msgId = msg.key?.id;
    if (msgId && this.messageQueue.isDuplicate(msgId)) return;

    if (msg.key?.remoteJid === "status@broadcast") return;

    // Baileys 7+ uses LID addressing by default. The real phone-number JID
    // is in `remoteJidAlt` (for DMs) or `participantAlt` (for groups).
    const rawJid = msg.key?.remoteJid;
    if (!rawJid) return;
    // Use rawJid (LID) for sending replies — Baileys requires it.
    const replyJid = rawJid;
    const isGroup = rawJid.endsWith("@g.us");

    if (isGroup && this.config.groupPolicy === "ignore") return;
    if (!isGroup && this.config.dmPolicy === "ignore") return;

    // Determine sender phone — prefer phone-number JID over LID for allowlist matching
    const senderJid = isGroup
      ? (msg.key as any).participantAlt || msg.key.participant || rawJid
      : (msg.key as any).remoteJidAlt || rawJid;
    const senderPhone = normalizeJid(senderJid);

    const previewText =
      msg.message?.conversation ?? msg.message?.extendedTextMessage?.text ?? "";
    logger.info(
      `📥 inbound: replyJid=${replyJid} senderJid=${senderJid} senderPhone=${senderPhone} group=${isGroup} text="${String(previewText).slice(0, 60)}"`,
    );

    if (!isAllowed(senderPhone, this.config.allowFrom)) {
      logger.info(
        `  ↳ rejected by allowlist (allowFrom=${JSON.stringify(this.config.allowFrom)})`,
      );
      return;
    }

    if (!this.rateLimiter.tryConsume(senderPhone)) {
      logger.info(`Rate limited: ${senderPhone}`);
      try {
        await sock.sendMessage(replyJid, {
          text: "⏳ Rate limit exceeded. Please wait.",
        });
      } catch {}
      return;
    }

    this.senderTracker.registerSender(senderPhone, replyJid, isGroup);

    if (msg.key && typeof sock.readMessages === "function") {
      try {
        await sock.readMessages([msg.key]);
      } catch (err: any) {
        logger.warn(`Failed to mark message as read: ${err.message}`);
      }
    }

    const text =
      msg.message?.conversation || msg.message?.extendedTextMessage?.text || "";
    const quoted = quotedMessage(msg);

    // ── Document message handling ──
    if (
      msg.message?.documentMessage ||
      msg.message?.documentWithCaptionMessage
    ) {
      if (this.config.mediaEnabled && this.ipcClient?.connected) {
        try {
          const doc = await this.mediaHandler.handleDocument(
            sock,
            msg,
            this.ipcClient,
          );
          if (doc) {
            // Refusals are answered, never swallowed (#967).
            const enqueued = this.messageQueue.enqueue(
              senderPhone,
              `[Document uploaded: ${doc.fileName}]`,
              this.config.maxQueueSize,
              [doc.attachment],
            );
            if (!enqueued) {
              logger.warn(
                `Document queue full for ${senderPhone} — entry dropped, sender answered`,
              );
              try {
                await sock.sendMessage(replyJid, {
                  text: "⚠️ Document queue is full, please try again later.",
                });
              } catch {}
              return;
            }
            if (!this.messageQueue.isProcessing(senderPhone)) {
              this.processQueue(senderPhone, sock);
            }
          }
        } catch (err: any) {
          logger.error(`Document handling error: ${err.message}`);
        }
      }
      return;
    }

    // ── Image message handling ──
    if (msg.message?.imageMessage) {
      if (this.config.mediaEnabled) {
        try {
          const imagePath = await this.mediaHandler.handleImage(sock, msg);
          if (imagePath) {
            const caption =
              msg.message.imageMessage.caption || "Please describe this image";
            this.messageQueue.enqueue(
              senderPhone,
              `${caption}\n[Image path: ${imagePath}]`,
              this.config.maxQueueSize,
            );
            if (!this.messageQueue.isProcessing(senderPhone)) {
              this.processQueue(senderPhone, sock);
            }
          }
        } catch (err: any) {
          logger.error(`Image handling error: ${err.message}`);
        }
      }
      return;
    }

    // ── Text message ──
    // A no-caption reply still carries a quoted payload; keep it alive so the
    // quoted-media path below can attach it or send an explicit notice.
    if (!text && !quoted) return;

    // Permission reply check (before command check). Right after a
    // request resolved, a keyword is acknowledged as a late reply so it
    // never leaks into the model as a chat prompt.
    if (text && this.ipcClient?.connected) {
      const permissionReply = await this.permissionManager.handleResponse(
        senderPhone,
        text,
        // Via the control channel so the gate resolves mid-turn.
        this.control!,
      );
      if (permissionReply === "late") {
        try {
          await sock.sendMessage(replyJid, { text: LATE_PERMISSION_ACK });
        } catch {}
        return;
      }
      if (permissionReply) {
        try {
          await sock.sendMessage(replyJid, {
            text: permissionReply.delivered
              ? "✅ Done."
              : "⚠️ This request has expired.",
          });
        } catch {}
        return;
      }
    }

    if (text && text.startsWith("/")) {
      const parsed = parseCommand(text);
      if (parsed && isRegisteredCommand(parsed.name)) {
        try {
          const result = await dispatchCommand({
            ipcClient: this.ipcClient!,
            control: this.control!,
            args: text,
            sender: senderPhone,
            jid: replyJid,
            isPrivateChat: !isGroup,
            sock,
          });
          if (result) {
            const chunks = splitMessage(result);
            for (const chunk of chunks) {
              try {
                await sock.sendMessage(replyJid, { text: chunk });
              } catch (err: any) {
                logger.error(
                  `Failed to send command-result chunk: ${err?.message ?? err}`,
                );
              }
            }
          }
        } catch (err: any) {
          try {
            await sock.sendMessage(replyJid, {
              text: formatError("COMMAND_ERROR", err.message),
            });
          } catch {}
        }
        return;
      } else if (parsed) {
        try {
          await sock.sendMessage(replyJid, {
            text: `❓ Unknown command ${parsed.name}\nSend /help to see all commands`,
          });
        } catch {}
        return;
      }
    }

    // ── Quoted media (reply to an image/file) ──
    // Keep the common no-quote path synchronous: the inbound event emitter
    // does not await this listener, and command replies must stay in the same
    // microtask as the message (existing gateway tests pin this).
    if (
      quoted &&
      (await handleQuotedMedia(msg, text, {
        enabled: this.config.mediaEnabled,
        downloadImage: async (w) => {
          try {
            return await boundedQuotedMedia(
              this.mediaHandler.handleImage(sock, w),
              "Quoted image download",
              (path) => {
                if (path) this.mediaHandler.cleanup(path);
              },
            );
          } catch (err: any) {
            logger.error(`Quoted media download error: ${err?.message ?? err}`);
            return null;
          }
        },
        uploadDocument: async (w) => {
          if (!this.ipcClient?.connected) return null;
          try {
            return await boundedQuotedMedia(
              this.mediaHandler.handleDocument(sock, w, this.ipcClient),
              "Quoted document upload",
              () => {
                logger.warn(
                  "Quoted document upload finished after the timeout; its daemon asset was not attached to any turn",
                );
              },
            );
          } catch (err: any) {
            logger.error(`Quoted media upload error: ${err?.message ?? err}`);
            return null;
          }
        },
        submit: (entry) => {
          const accepted = this.messageQueue.enqueue(
            senderPhone,
            entry.prompt,
            this.config.maxQueueSize,
            entry.attachments,
          );
          if (accepted && !this.messageQueue.isProcessing(senderPhone)) {
            this.processQueue(senderPhone, sock);
          }
          return accepted;
        },
        notify: async (notice) => {
          try {
            await sock.sendMessage(replyJid, { text: notice });
          } catch {}
        },
        cleanupImage: (p) => this.mediaHandler.cleanup(p),
      }))
    ) {
      return;
    }

    const enqueued = this.messageQueue.enqueue(
      senderPhone,
      text,
      this.config.maxQueueSize,
    );
    if (!enqueued) {
      try {
        await sock.sendMessage(replyJid, {
          text: "⚠️ Message queue is full, please try again later.",
        });
      } catch {}
      return;
    }
    if (!this.messageQueue.isProcessing(senderPhone)) {
      this.processQueue(senderPhone, sock);
    }
  }

  /** Track reassignment of this connection's client id on /project switch. */
  private watchClientIdChanges(client: IpcClient): void {
    client.onNotification("client_id_changed", (params: unknown) => {
      const next = (params as { client_id?: number } | null)?.client_id;
      if (typeof next === "number") {
        logger.info(`Daemon switched this connection to client_id=${next}`);
        this.ownClientId = next;
        this.turnSession?.setClientId(next);
      }
    });
  }

  /** Pin the reply target for the in-flight turn (#470). */
  private pinTurnTarget(sender: string, jid: string, isGroup: boolean): void {
    this.turnTargets.set(sender, { jid, isGroup });
  }

  /** Reply target for the active turn; falls back to the tracker for legacy callers. */
  private replyTargetFor(sender: string): string | null {
    // `pinTurnTarget` stores "" when the tracker had no jid yet; "" must
    // fall through to the tracker, not shadow it (`??` kept the "").
    return (
      this.turnTargets.get(sender)?.jid ||
      this.senderTracker.getJid(sender) ||
      null
    );
  }

  /** Retry senders that were parked while another turn held the active slot (#534). */
  private retryWaitingSenders(): void {
    if (this.waitingSenders.size === 0) return;
    for (const sender of [...this.waitingSenders]) {
      if (this.messageQueue.isProcessing(sender)) {
        // This sender's loop is still settling (e.g. awaiting the
        // disconnect notice below): consuming the marker now would
        // lose the retry — `processQueue` early-returns on
        // `isProcessing`. Keep the marker; the loop's `finally`
        // drains deferred senders after `finishProcessing`.
        this.deferredRetrySenders.add(sender);
        continue;
      }
      this.waitingSenders.delete(sender);
      if (this.messageQueue.hasQueued(sender)) {
        void this.processQueue(sender, this.sock);
      }
    }
  }

  /** Shared turn session (#959), created on first use; `submit` reads
   *  the live `ipcClient`/`currentEntry` so reconnects/tests work. */
  private ensureTurnSession(): TurnSession<string> {
    if (!this.turnSession) {
      this.turnSession = new TurnSession<string>({
        submit: (text, key) => this.submitTurn(text, key),
        watchdogMs: TURN_WATCHDOG_MS,
        ownClientId: this.ownClientId,
        flushNotifications: async () => {
          await this.ipcClient?.flushNotifications?.("stream/event");
        },
        onEvent: (key, event) => {
          void this.handleTurnEvent(key, event).catch((err: any) => {
            logger.error(`stream/event handler error: ${err?.message ?? err}`);
          });
        },
        // Feishu parity: probe daemon-busy at the idle deadline so a silent
        // long tool run survives; abort in onWatchdog (5_000 is a hint).
        isTurnBusy: async () =>
          (await this.control?.call("session.info", undefined, 5_000))
            ?.turn_busy === true,
        onWatchdog: (key) => {
          logger.warn(`Turn for sender=${key} timed out — releasing slot`);
          void this.control?.request("abort").catch(() => {});
          void this.notifyTurnLost(key);
        },
      });
    }
    return this.turnSession;
  }

  /** Dispose any pending turn and start fresh on (re)connect: a turn
   *  pending on the dead connection settles `disposed` instead of
   *  correlating against the new daemon's events. */
  private resetTurnSession(): void {
    this.turnSession?.dispose();
    this.turnSession = null;
    this.ensureTurnSession();
  }

  /** `submitMessage` RPC for one turn; cleans up its image files once
   *  the request was actually attempted. */
  private async submitTurn(text: string, key: string): Promise<unknown> {
    const entry = this.currentEntry;
    let attempted = false;
    try {
      if (!this.ipcClient?.connected) {
        // Fail fast instead of parking the slot until the watchdog (#959).
        // `processQueue` recognises this pre-flight failure and requeues
        // the entry instead of dropping it (#1040) — so the image files
        // must survive: cleanup below runs only after an attempt.
        throw new Error(NOT_CONNECTED_MESSAGE);
      }
      attempted = true;
      const result = await this.ipcClient.request("submitMessage", {
        prompt: text,
        sender: key,
        // undefined for text-only entries; JSON drops the key (#967).
        attachments: entry?.attachments,
      });
      // The submit reached the daemon: any earlier outage is over.
      // Reset on resolve, not on the connected check — a flicker
      // (check passes, request throws "Not connected") must not
      // re-arm a second notice for the same outage.
      this.disconnectNoticeSent = false;
      return result;
    } finally {
      if (attempted) {
        for (const p of entry?.imagePaths ?? []) this.mediaHandler.cleanup(p);
      }
    }
  }

  /** Watchdog notification: the idle turn was released as lost. */
  private async notifyTurnLost(sender: string): Promise<void> {
    const jid = this.replyTargetFor(sender);
    if (!jid || !this.streamSock) return;
    try {
      await this.streamSock.sendMessage(jid, { text: TURN_LOST_TEXT });
    } catch {}
  }

  /** Process queued messages for a sender, one at a time. Admission
   *  stays in `MessageQueue`; turn lifecycle is `TurnSession`'s (#959). */
  private async processQueue(sender: string, sock: any): Promise<void> {
    if (this.messageQueue.isProcessing(sender)) return;
    this.messageQueue.startProcessing(sender);

    try {
      while (this.messageQueue.hasQueued(sender)) {
        const entry = this.messageQueue.peek(sender);
        if (!entry) break;

        const turnSession = this.ensureTurnSession();
        // Single-slot rule: never steal the active slot from a sender whose
        // turn is still in flight (e.g. parked on a permission prompt) — that
        // sender's stream events would be dropped and its queue wedged forever.
        if (
          turnSession.activeKey !== null &&
          turnSession.activeKey !== sender
        ) {
          this.waitingSenders.add(sender);
          const busyJid = this.senderTracker.getJid(sender);
          if (busyJid) {
            try {
              await sock.sendMessage(busyJid, {
                text: "⏳ Another session is being processed, please try again later.",
              });
            } catch {}
          }
          break;
        }

        this.messageQueue.dequeue(sender);

        let parked = false;
        // Entry returns to the queue (slot lost / daemon unreachable):
        // its attachment-budget charge stays held (#1040). Every other
        // path settles the charge in `finally` below.
        let requeued = false;
        let turnEntry: {
          attachments?: unknown[];
          imagePaths: string[];
        } | null = null;
        try {
          // Pin the reply target so an inbound group message cannot retarget
          // the in-flight turn (#470).
          const state = this.senderTracker.getState(sender);
          this.pinTurnTarget(sender, state?.jid ?? "", state?.isGroup ?? false);

          const imagePaths = [
            ...entry.text.matchAll(/\[Image path: ([^\]]+)\]/g),
          ].map((m) => m[1]);
          turnEntry = { attachments: entry.attachments, imagePaths };
          this.currentEntry = turnEntry;
          const result = await turnSession.run(sender, entry.text);
          // Slot released on settle, before this send (#470 parity).
          // Retry parked senders now (slot is free), not after the chunked
          // answer send; `finally` guards currentEntry by identity.
          this.retryWaitingSenders();
          const jid = this.replyTargetFor(sender);
          if (result.text.length > 0 && jid) {
            await this.sendResultText(sock, jid, result.text);
          }
        } catch (err) {
          if (err instanceof TurnBusyError) {
            this.messageQueue.unshift(entry);
            requeued = true;
            this.waitingSenders.add(sender);
            parked = true;
          } else {
            const reason = (err as Error & { turnReason?: string }).turnReason;
            const jid = this.replyTargetFor(sender);
            if (
              reason === "rpc_error" &&
              (err as Error).message === NOT_CONNECTED_MESSAGE
            ) {
              // Pre-flight failure: the turn was never submitted, so
              // requeueing cannot duplicate execution. Park the sender
              // until reconnect (setupStreamHandler retries waiting
              // senders) and notify once per outage (#1040) instead of
              // dropping each queued message with its own RPC_ERROR.
              this.messageQueue.unshift(entry);
              requeued = true;
              parked = true;
              this.waitingSenders.add(sender);
              logger.warn(
                `Daemon disconnected; message for ${sender} requeued until reconnect`,
              );
              if (jid && !this.disconnectNoticeSent) {
                this.disconnectNoticeSent = true;
                try {
                  await sock.sendMessage(jid, {
                    text: DISCONNECT_QUEUED_TEXT,
                  });
                } catch {}
              }
            } else if (jid && reason === "rpc_error") {
              try {
                await sock.sendMessage(jid, {
                  text: formatError("RPC_ERROR", (err as Error).message),
                });
              } catch {}
            } else if (
              jid &&
              (reason === "backstop" || reason === "disposed")
            ) {
              // Backstop/disposed drops the dequeued message: notice
              // instead of silence. Unlike the pre-flight disconnect
              // above, the turn WAS submitted — its outcome on the dead
              // connection is unknown, so requeueing could execute the
              // prompt twice. Drop-and-notice is deliberate (#1040).
              try {
                await sock.sendMessage(jid, { text: TURN_LOST_TEXT });
              } catch {}
            }
            // terminal/watchdog notices already sent by the hooks.
          }
        } finally {
          if (turnEntry && this.currentEntry === turnEntry) {
            this.currentEntry = null;
          }
          this.turnTargets.delete(sender);
          if (!requeued) this.messageQueue.settleEntry(entry);
        }
        if (parked) break;
        this.retryWaitingSenders();
      }
    } finally {
      this.messageQueue.finishProcessing(sender);
      // A reconnect retry that arrived while this loop was settling
      // (marker retained by `retryWaitingSenders`) drains now that
      // `isProcessing` is clear; without this the parked sender stalls
      // until the next inbound message or reconnect.
      if (this.deferredRetrySenders.delete(sender)) {
        this.waitingSenders.delete(sender);
        if (this.messageQueue.hasQueued(sender)) {
          void this.processQueue(sender, this.sock ?? sock);
        }
      }
    }
  }

  /** Wire `stream/event` into the turn session (filtering,
   *  accumulation, settle); transport notices stay in handleTurnEvent. */
  private setupStreamHandler(sock: any): void {
    this.streamSock = sock;
    this.resetTurnSession();
    if (!this.ipcClient) return;

    this.socketBindings.bindStream(
      this.ipcClient.onNotification("stream/event", (params: unknown) => {
        this.turnSession?.handleStreamEvent(params);
      }),
    );
    // (Re)connect: resume senders parked across a daemon outage (#1040).
    // Entries requeued by the pre-flight disconnect path were never
    // submitted, so draining them now cannot duplicate a turn. A sender
    // whose old loop is still settling keeps its marker as a deferred
    // retry and drains from that loop's `finally` instead.
    this.retryWaitingSenders();
  }

  /** Transport notices for one turn event. Chunk/result settle in
   *  `TurnSession`; `error` is sent here (runner drops the code). */
  private async handleTurnEvent(
    sender: string,
    event: TurnEvent,
  ): Promise<void> {
    const sock = this.streamSock;
    if (!sock) return;
    // Use the reply target pinned at turn start, not the mutable sender
    // record (an inbound group message can overwrite the tracker's jid).
    const jid = this.replyTargetFor(sender);

    switch (event.type) {
      case "tool_use": {
        const toolName =
          (event as unknown as { tool_name: string }).tool_name || "unknown";
        if (jid) {
          try {
            await sock.sendMessage(jid, { text: formatToolUse(toolName) });
          } catch {}
        }
        break;
      }

      case "tool_result": {
        const tr = event as unknown as { is_error: boolean; output: unknown };
        if (tr.is_error && jid) {
          const raw =
            typeof tr.output === "string"
              ? tr.output
              : JSON.stringify(tr.output);
          const output =
            raw.length > TOOL_OUTPUT_PREVIEW_CHARS
              ? raw.slice(0, TOOL_OUTPUT_PREVIEW_CHARS) + "..."
              : raw;
          try {
            await sock.sendMessage(jid, {
              text: formatError("TOOL_ERROR", output),
            });
          } catch {}
        }
        break;
      }

      case "permission_request": {
        const pr = event as unknown as {
          tool_use_id: string;
          tool_name: string;
          input?: unknown;
          description?: string;
          ask_timeout_secs?: number;
          target_path?: string;
        };
        if (jid) {
          const timeoutSecs = Math.max(1, pr.ask_timeout_secs ?? 300);
          const desc =
            pr.description ||
            JSON.stringify(pr.input ?? {}).slice(0, TOOL_INPUT_PREVIEW_CHARS);
          const text = this.permissionManager.formatPermissionRequest(
            pr.tool_use_id,
            pr.tool_name,
            desc,
            timeoutSecs,
            pr.target_path,
          );
          // Register BEFORE the send settles (Feishu parity): awaiting it
          // would let a slow send outlive the turn and supersede the next
          // turn's request with a stale registration.
          void sock
            .sendMessage(jid, { text })
            .catch((err: unknown) =>
              logger.error(
                `permission prompt send failed: ${err instanceof Error ? err.message : String(err)}`,
              ),
            );
          this.permissionManager.registerRequest(
            sender,
            pr.tool_use_id,
            pr.tool_name,
            pr.description || "",
            async (phone, toolUseId, reason) => {
              try {
                await this.control!.request("permissionResponse", {
                  tool_use_id: toolUseId,
                  decision: "deny",
                });
              } catch {}
              if (reason === "timeout") {
                const j = this.replyTargetFor(phone);
                if (j) {
                  try {
                    await sock.sendMessage(j, {
                      text: "⏰ Permission request timed out, auto-denied.",
                    });
                  } catch {}
                }
              }
            },
            timeoutSecs * 1000,
          );
        }
        break;
      }

      case "error": {
        const err = event as unknown as { code: string; message: string };
        if (jid) {
          try {
            await sock.sendMessage(jid, {
              text: formatError(
                err.code || "ERROR",
                err.message || "Unknown error",
              ),
            });
          } catch {}
        }
        break;
      }

      default:
        // assistant_chunk / result: TurnSession accumulates and settles.
        break;
    }
  }

  /** Format and send a settled turn's answer, chunk-loss sentinel included. */
  private async sendResultText(
    sock: any,
    jid: string,
    accumulated: string,
  ): Promise<void> {
    const formatted = formatForWhatsApp(accumulated);
    const chunks = splitMessage(formatted);
    const toSend = chunks.slice(0, MAX_OUTBOUND_CHUNKS);
    if (chunks.length > MAX_OUTBOUND_CHUNKS) {
      toSend[toSend.length - 1] +=
        `\n\n_[Output truncated; ${MAX_OUTBOUND_CHUNKS} of ${chunks.length} chunks sent]_`;
    }
    let sendFailures = 0;
    for (const chunk of toSend) {
      try {
        await sock.sendMessage(jid, { text: chunk });
      } catch (err: any) {
        sendFailures++;
        logger.error(`Failed to send result chunk: ${err?.message ?? err}`);
      }
    }
    if (sendFailures > 0) {
      try {
        await sock.sendMessage(jid, {
          text: `_[Failed to send ${sendFailures} of ${toSend.length} chunks]_`,
        });
      } catch (err: any) {
        logger.error(
          `Failed to deliver chunk-loss sentinel: ${err?.message ?? err}`,
        );
      }
    }
  }

  /** 4.4 — Graceful shutdown with a 10s force exit. */
  private setupShutdownHandlers(_sock: any): void {
    const shutdown = async (signal: string) => {
      if (this.shuttingDown) return;
      this.shuttingDown = true;
      logger.info(`\nShutdown initiated (${signal}).`);

      const forceTimer = setTimeout(() => {
        logger.warn("Shutdown timeout exceeded (10s). Force exiting.");
        process.exit(1);
      }, SHUTDOWN_TIMEOUT_MS);
      forceTimer.unref();

      this.permissionManager.cleanup();
      // Settle any pending turn so its awaiter rejects instead of hanging.
      this.turnSession?.dispose();
      this.mediaHandler.cleanupAll();

      try {
        await this.session.disconnect();
        logger.info("WhatsApp session saved and disconnected.");
      } catch (err) {
        logger.error(`Error disconnecting WhatsApp: ${err}`);
      }

      try {
        if (this.ipcClient) {
          await this.ipcClient.disconnect();
          logger.info("Daemon connection closed.");
        }
      } catch (err) {
        logger.error(`Error disconnecting daemon: ${err}`);
      }

      if (this.configWatcher) {
        this.configWatcher.close();
      }

      this.removePidFile();

      clearTimeout(forceTimer);
      logger.info(`Shutdown complete (${signal}).`);
      process.exit(0);
    };

    process.on("SIGTERM", () => shutdown("SIGTERM"));
    process.on("SIGINT", () => shutdown("SIGINT"));
  }

  /** Reconnect after connection loss, backing off up to `reconnectMaxMs`.
   *  The Baileys socket is owned by `rebindSocketHandlers`; a stale socket
   *  captured by an older onDisconnect closure must never replace it. */
  private async reconnectDaemon(seams: ReconnectSeams = {}): Promise<void> {
    const maxMs = this.config.reconnectMaxMs || 300_000;
    await runReconnectLoop({
      baseMs: 5_000,
      maxMs,
      log: logger,
      sleep: seams.sleep ?? ((ms) => new Promise((r) => setTimeout(r, ms))),
      onExhausted: () => {
        this.permissionManager.cleanup();
        this.mediaHandler.cleanupAll();
        this.removePidFile();
        process.exit(1);
      },
      connect: async () => {
        const res = await this.daemonConnector.discoverAndConnect(
          60_000,
          5_000,
          this.config.sharedSessionId,
        );
        const { client, info, clientId } = res;
        this.ipcClient = client;
        this.daemonInfo = info;
        this.ownClientId = clientId;
        this.watchClientIdChanges(client);
        setDaemonInfo({
          pid: info.pid,
          session_id: info.session_id,
          cwd: info.cwd,
        });
        await this.control?.close();
        this.control = (await (seams.attachControl ?? attachControlChannel)({
          socketPath: info.socket,
          initParams: buildDaemonInitParams(info, this.config.sharedSessionId),
          fallbackClient: client,
        })) as typeof this.control;
        setDaemonMetrics({
          reconnectCount: this.daemonConnector.reconnectCount,
          lastConnectAt: this.daemonConnector.lastConnectAt,
        });
        // Re-subscribe the new IPC client to stream events and drain senders
        // parked by the outage. Inbound Baileys bindings stay on this.sock.
        this.setupStreamHandler(this.sock);
        client.onDisconnect(() => {
          if (!this.shuttingDown) {
            logger.warn("Daemon connection lost. Reconnecting...");
            void this.reconnectDaemon();
          }
        });
        logger.info(`Reconnected to daemon pid=${info.pid}`);
      },
    });
  }

  /** 4.5 — Write the pid file into the state root (#705) */
  private writePidFile(): void {
    if (!this.pidFile) return; // unreachable: start() refuses a rootless host
    writePidFileAt(this.pidFile, {
      pid: process.pid,
      phone: this.session?.getPhoneNumber() ?? null,
      daemon_session_id: this.daemonInfo?.session_id ?? null,
      started_at: new Date().toISOString(),
    });
  }

  private removePidFile(): void {
    if (this.pidFile) removePidFileAt(this.pidFile);
  }

  /**
   * Stop the gateway with a reason.
   */
  async stop(reason: string): Promise<void> {
    logger.info(`Stopping gateway: ${reason}`);
    process.emit("SIGTERM" as any);
  }
}

// ── Entry point ──
async function main() {
  const gateway = new WhatsAppGateway();
  try {
    await gateway.start();
  } catch (err) {
    // Structured workspace-trust deny: fail closed with the operator-facing
    // remediation — no inline approval on a messaging surface.
    const trustDeny = isWorkspaceUntrustedError(err);
    if (trustDeny) {
      logger.error(workspaceUntrustedMessage(trustDeny));
    } else {
      logger.error(`Gateway failed to start: ${err}`);
    }
    process.exit(1);
  }
}

// Only start when invoked directly: importing in a test must not run main()/process.exit.
function entryFileUrl(entryPath: string): string {
  try {
    return new URL(`file://${fs.realpathSync(entryPath)}`).href;
  } catch {
    return new URL(`file://${entryPath}`).href;
  }
}
const invokedDirectly =
  !!process.argv[1] &&
  import.meta.url === entryFileUrl(process.argv[1]) &&
  !process.env.NODE_TEST_CONTEXT;
if (invokedDirectly) {
  main().catch((err) => {
    logger.error(`Gateway failed: ${err.message}`);
    process.exit(1);
  });
}
