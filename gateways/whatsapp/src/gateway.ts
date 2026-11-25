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
  isOwnStreamEvent,
  type ControlChannel,
} from "kervan-ipc";
import {
  isWorkspaceUntrustedError,
  workspaceUntrustedMessage,
} from "kervan-ipc/trust";
import { createLogger } from "kervan-ipc/logger";
import { SessionManager } from "./session.js";
import {
  NO_STATE_ROOT,
  pidFilePath,
  prepareStateRoot,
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

const logger = createLogger("whatsapp");

const SHUTDOWN_TIMEOUT_MS = 10_000;
/** Characters of the raw tool input shown when no description is available. */
const TOOL_INPUT_PREVIEW_CHARS = 200;
/** Cap for tool error output shown in chat. */
const TOOL_OUTPUT_PREVIEW_CHARS = 500;
/** Maximum outbound message chunks sent in a single reply fan-out (#534). */
const MAX_OUTBOUND_CHUNKS = 20;

export interface GatewayOptions {
  configPath?: string;
  pidFile?: string;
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
  /** Explicit `--pid-file` override; otherwise the state root decides. */
  private pidFileOverride: string | null;

  private senderTracker: SenderTracker;
  private permissionManager: PermissionManager;
  private mediaHandler: MediaHandler;

  // Active sender for stream handler (simplification for single-active-sender model)
  private activeSender: string | null = null;
  // Senders waiting for the active slot to be released (#534)
  private waitingSenders = new Set<string>();
  // Active Baileys socket reference
  private sock: any = null;
  // Processing flags: signals processQueue when result/error is complete
  private processingFlags = new Set<string>();
  /** Per-sender turn-completion deferreds, resolved by `finishTurn`. */
  private turnResolvers = new Map<string, () => void>();
  // This connection's shared-session client id (null = legacy daemon).
  private ownClientId: number | null = null;
  // Reply target pinned at turn start so an inbound group message from the
  // same phone cannot retarget an in-flight DM turn (#470).
  private turnTargets = new Map<string, { jid: string; isGroup: boolean }>();
  // Per-turn watchdog handles; released on any terminal path.
  private turnWatchdogs = new Map<string, ReturnType<typeof setTimeout>>();
  /** Hard upper bound for a single turn before the slot is force-released. */
  turnWatchdogMs = 10 * 60 * 1000;

  constructor(options?: GatewayOptions) {
    this.configPath = options?.configPath ?? defaultConfigPath();
    // Path resolution (and refusal) happens in prepareRun(), not here (#705).
    this.pidFileOverride = options?.pidFile ?? null;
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
  private prepareRun(seams: StateRootSeams): { logFile: string | null } {
    const logFile = prepareStateRoot(seams);
    const authDir = requireAuthDir(seams);
    this.pidFile = this.pidFileOverride ?? pidFilePath(seams);
    this.session = new SessionManager(
      authDir,
      this.config.phoneNumber ?? undefined,
      this.config.proxy ?? undefined,
    );
    return { logFile };
  }

  /** 4.1 — Start: config → Baileys init → daemon discover → message loop. */
  async start(seams: StateRootSeams = {}): Promise<void> {
    logger.info("WhatsApp Gateway starting...");

    // Load config
    this.config = loadWhatsAppConfig(this.configPath);
    this.mediaHandler.setMaxMediaSizeMb(this.config.mediaMaxSizeMb);

    if (!this.config.enabled) {
      // An empty `configPath` = no state root, so the loader used the default
      // (`enabled: false`): "disabled in configuration" would hide the cause.
      if (!this.configPath) {
        logger.error(NO_STATE_ROOT);
        process.exit(1);
      }
      logger.info(
        "WhatsApp is disabled in configuration (whatsapp.enabled = false). Exiting.",
      );
      process.exit(0);
    }

    // From here the gateway holds state; prepareRun() resolves all of it once.
    const { logFile } = this.prepareRun(seams);

    // Validate allowlist entries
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

    // Watch config for hot-reload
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

    // Initialize Baileys session with phone number from config
    logger.info("Initializing WhatsApp connection...");
    const sock = await this.session.initialize();
    this.sock = sock;

    // Discover and connect to daemon (with sharedSessionId)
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
    // Abort/permission must not wait behind an in-flight turn on the serial
    // main connection — deliver them via the dedicated control channel,
    // joining the same session the main connection just initialized.
    this.control = await attachControlChannel({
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

    // Set gateway info for /gateway management command
    setGatewayInfo({
      pid: process.pid,
      startTime: Date.now(),
      logFile: logFile ?? "",
      name: "WhatsApp",
    });

    // Print registered commands
    logger.info(
      `Registered ${COMMAND_REGISTRY ? Object.keys(COMMAND_REGISTRY).length : 0} commands.`,
    );

    // Set up daemon stream event handler (4.3 — outbound)
    this.setupStreamHandler(sock);

    // Set up daemon disconnect handler
    client.onDisconnect(() => {
      if (!this.shuttingDown) {
        logger.warn("Daemon connection lost. Attempting reconnect...");
        void this.reconnectDaemon(sock);
      }
    });

    // Set up inbound message handler (4.2)
    this.setupInboundHandler(sock);

    // Write PID file (4.5)
    this.writePidFile();

    // Last-resort containment: log unexpected throws and stay up (deploy/systemd).
    installGatewayErrorHandlers(logger);

    // Set up graceful shutdown (4.4)
    this.setupShutdownHandlers(sock);

    logger.info("WhatsApp Gateway is ready.");
  }

  /**
   * 4.2 — Inbound: WhatsApp msg → dedup → allowlist → rate limit → queue → submitMessage RPC.
   * Handles text, image, document, permission replies, and commands.
   */
  private setupInboundHandler(sock: any): void {
    sock.ev.on("messages.upsert", async (m: any) => {
      if (this.shuttingDown) return;
      const messages = m.messages || [];

      // The event buffer invokes this listener without awaiting it, so a
      // throw here becomes an unhandled rejection — one malformed payload
      // must not take the whole gateway down. Each message is contained
      // individually; the failure is logged and the rest of the batch is
      // still processed.
      for (const msg of messages) {
        try {
          await this.processIncomingMessage(sock, msg);
        } catch (err: any) {
          logger.error(`Inbound message handler error: ${err?.message ?? err}`);
        }
      }
    });
  }

  /** Dedup → policy → allowlist → rate limit → queue → submitMessage RPC. */
  private async processIncomingMessage(sock: any, msg: any): Promise<void> {
    // Dedup check
    const msgId = msg.key?.id;
    if (msgId && this.messageQueue.isDuplicate(msgId)) return;

    // Skip broadcasts only (allow fromMe for self-testing)
    if (msg.key?.remoteJid === "status@broadcast") return;

    // Baileys 7+ uses LID addressing by default. The real phone-number JID
    // is in `remoteJidAlt` (for DMs) or `participantAlt` (for groups).
    const rawJid = msg.key?.remoteJid;
    if (!rawJid) return;
    // Use rawJid (LID) for sending replies — Baileys requires it.
    const replyJid = rawJid;
    const isGroup = rawJid.endsWith("@g.us");

    // Policy check
    if (isGroup && this.config.groupPolicy === "ignore") return;
    if (!isGroup && this.config.dmPolicy === "ignore") return;

    // Determine sender phone — prefer phone-number JID over LID for allowlist matching
    const senderJid = isGroup
      ? (msg.key as any).participantAlt || msg.key.participant || rawJid
      : (msg.key as any).remoteJidAlt || rawJid;
    const senderPhone = normalizeJid(senderJid);

    // Trace inbound for diagnostics
    const previewText =
      msg.message?.conversation ?? msg.message?.extendedTextMessage?.text ?? "";
    logger.info(
      `📥 inbound: replyJid=${replyJid} senderJid=${senderJid} senderPhone=${senderPhone} group=${isGroup} text="${String(previewText).slice(0, 60)}"`,
    );

    // Allowlist check
    if (!isAllowed(senderPhone, this.config.allowFrom)) {
      logger.info(
        `  ↳ rejected by allowlist (allowFrom=${JSON.stringify(this.config.allowFrom)})`,
      );
      return;
    }

    // Rate limit check
    if (!this.rateLimiter.tryConsume(senderPhone)) {
      logger.info(`Rate limited: ${senderPhone}`);
      try {
        await sock.sendMessage(replyJid, {
          text: "⏳ Rate limit exceeded. Please wait.",
        });
      } catch {}
      return;
    }

    // Register sender → JID mapping (use replyJid so outbound replies go to the right place)
    this.senderTracker.registerSender(senderPhone, replyJid, isGroup);

    // Mark message as read
    if (msg.key && typeof sock.readMessages === "function") {
      try {
        await sock.readMessages([msg.key]);
      } catch (err: any) {
        logger.warn(`Failed to mark message as read: ${err.message}`);
      }
    }

    // ── Document message handling ──
    if (
      msg.message?.documentMessage ||
      msg.message?.documentWithCaptionMessage
    ) {
      if (this.config.mediaEnabled && this.ipcClient?.connected) {
        try {
          const docId = await this.mediaHandler.handleDocument(
            sock,
            msg,
            this.ipcClient,
          );
          if (docId) {
            // Document uploaded successfully, send docId as message text to daemon
            this.messageQueue.enqueue(
              senderPhone,
              `[Document uploaded, id: ${docId}]`,
              this.config.maxQueueSize,
            );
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
            // Image downloaded, send path as message content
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
    const text =
      msg.message?.conversation || msg.message?.extendedTextMessage?.text || "";
    if (!text) return;

    // Permission reply check (before command check). Right after a
    // request resolved, a keyword is acknowledged as a late reply so it
    // never leaks into the model as a chat prompt.
    if (this.ipcClient?.connected) {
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

    // Command check
    if (text.startsWith("/")) {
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

    // Normal message → queue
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
      }
    });
  }

  /** Pin the reply target for the in-flight turn (#470). */
  private pinTurnTarget(sender: string, jid: string, isGroup: boolean): void {
    this.turnTargets.set(sender, { jid, isGroup });
  }

  /** Reply target for the active turn; falls back to the tracker for legacy callers. */
  private replyTargetFor(sender: string): string | null {
    return (
      this.turnTargets.get(sender)?.jid ?? this.senderTracker.getJid(sender)
    );
  }

  /** Clear the processing flag + watchdog (unblocks the queue wait). */
  private clearProcessing(sender: string): void {
    this.processingFlags.delete(sender);
    const watchdog = this.turnWatchdogs.get(sender);
    if (watchdog) clearTimeout(watchdog);
    this.turnWatchdogs.delete(sender);
  }

  /** Full turn cleanup: flag, watchdog, pinned target and active slot. */
  private finishTurn(sender: string): void {
    this.clearProcessing(sender);
    this.turnTargets.delete(sender);
    // Release the queue's turn waiter directly instead of letting it poll the
    // processing flag every 100ms (#609).
    const resolve = this.turnResolvers.get(sender);
    this.turnResolvers.delete(sender);
    resolve?.();
    if (this.activeSender === sender) {
      this.activeSender = null;
      this.retryWaitingSenders();
    }
  }

  /** Retry senders that were parked while another turn held the active slot (#534). */
  private retryWaitingSenders(): void {
    if (this.waitingSenders.size === 0) return;
    const waiters = [...this.waitingSenders];
    this.waitingSenders.clear();
    for (const sender of waiters) {
      if (this.messageQueue.hasQueued(sender)) {
        void this.processQueue(sender, this.sock);
      }
    }
  }

  /** Start the hard per-turn watchdog that releases a lost slot (#470). */
  private startWatchdog(sender: string, sock: any): void {
    const watchdog = setTimeout(() => {
      void (async () => {
        if (!this.processingFlags.has(sender)) return;
        const jid = this.replyTargetFor(sender);
        this.finishTurn(sender);
        if (jid) {
          try {
            await sock.sendMessage(jid, {
              text: "⚠️ Turn response was lost — the session has been released. Please retry.",
            });
          } catch {}
        }
      })();
    }, this.turnWatchdogMs);
    watchdog.unref?.();
    this.turnWatchdogs.set(sender, watchdog);
  }

  /** Process queued messages for a sender, one at a time (JID via tracker). */
  private async processQueue(sender: string, sock: any): Promise<void> {
    if (this.messageQueue.isProcessing(sender)) return;
    this.messageQueue.startProcessing(sender);

    try {
      while (this.messageQueue.hasQueued(sender)) {
        const entry = this.messageQueue.peek(sender);
        if (!entry) break;

        // Single-slot rule: never steal the active slot from a sender whose
        // turn is still in flight (e.g. parked on a permission prompt) — that
        // sender's stream events would be dropped and its queue wedged forever.
        if (this.activeSender !== null && this.activeSender !== sender) {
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

        // Pin the reply target at turn start: an inbound group message from the
        // same phone must NOT retarget this in-flight turn (#470).
        const state = this.senderTracker.getState(sender);
        this.pinTurnTarget(sender, state?.jid ?? "", state?.isGroup ?? false);
        this.senderTracker.clearAccumulator(sender);
        this.activeSender = sender;
        this.processingFlags.add(sender);
        this.startWatchdog(sender, sock);

        const imagePaths = [
          ...entry.text.matchAll(/\[Image path: ([^\]]+)\]/g),
        ].map((m) => m[1]);
        try {
          if (this.ipcClient?.connected) {
            await this.ipcClient.request("submitMessage", {
              prompt: entry.text,
              sender: sender,
            });
          }
          // Keep activeSender/processingFlags until terminal result/error or watchdog (#470).
        } catch (err: any) {
          logger.error(`submitMessage RPC error for ${sender}: ${err.message}`);
          const jid = this.replyTargetFor(sender);
          if (jid) {
            try {
              await sock.sendMessage(jid, {
                text: formatError("RPC_ERROR", err.message),
              });
            } catch {}
          }
          this.finishTurn(sender);
          continue;
        } finally {
          for (const p of imagePaths) this.mediaHandler.cleanup(p);
        }

        // Wait for the result event to complete before processing next
        await this.waitForResult(sender);
        this.finishTurn(sender);
      }
    } finally {
      this.messageQueue.finishProcessing(sender);
    }
  }

  /**
   * Wait for the daemon to emit a result/error event for the current
   * interaction. `finishTurn` resolves the deferred directly; the watchdog is
   * the backstop for a lost terminal event. No polling timer (#609).
   */
  private waitForResult(sender: string): Promise<void> {
    if (!this.processingFlags.has(sender)) return Promise.resolve();
    return new Promise((resolve) => {
      // `processQueue` serialises turns per sender, so a second waiter should
      // be unreachable; release any stale one rather than orphaning it.
      this.turnResolvers.get(sender)?.();
      this.turnResolvers.set(sender, resolve);
    });
  }

  /**
   * 4.3 — Outbound: daemon stream/event → accumulate assistant_chunk → send WhatsApp on result.
   * Integrates SenderTracker, PermissionManager, MediaHandler.
   */
  private setupStreamHandler(sock: any): void {
    if (!this.ipcClient) return;

    this.ipcClient.onNotification("stream/event", async (params: unknown) => {
      // Notification callbacks are invoked without awaiting, so a throw
      // here becomes an unhandled rejection — contain the whole event and
      // keep the gateway alive (mirrors the inbound-handler containment).
      try {
        await this.handleStreamEvent(sock, params);
      } catch (err: any) {
        logger.error(`stream/event handler error: ${err?.message ?? err}`);
      }
    });
  }

  /** Accumulate assistant_chunk → send WhatsApp on result (#470 slotting). */
  private async handleStreamEvent(sock: any, params: unknown): Promise<void> {
    // Shared session fans every run's stream to all clients: drop events
    // stamped with another connection's id (#470).
    if (!isOwnStreamEvent(params, this.ownClientId)) return;
    const event = params as Record<string, unknown>;
    if (!event || typeof event !== "object") return;

    const sender = this.activeSender;
    if (!sender) return;

    // Use the reply target pinned at turn start, not the mutable sender
    // record (an inbound group message can overwrite the tracker's jid).
    const jid = this.replyTargetFor(sender);

    switch (event.type) {
      case "assistant_chunk": {
        const content = (event as { content: string }).content || "";
        this.senderTracker.accumulate(sender, content);
        break;
      }

      case "tool_use": {
        const toolName =
          (event as { tool_name: string }).tool_name || "unknown";
        if (jid) {
          try {
            await sock.sendMessage(jid, { text: formatToolUse(toolName) });
          } catch {}
        }
        break;
      }

      case "tool_result": {
        const tr = event as { is_error: boolean; output: unknown };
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
        // Detect file paths in tool output and send them
        if (!tr.is_error && typeof tr.output === "string" && jid) {
          const filePaths = this.mediaHandler.detectFilePaths(tr.output);
          for (const fp of filePaths) {
            try {
              await this.mediaHandler.sendFile(sock, jid, fp);
            } catch (err) {
              logger.error(`Failed to send file ${fp}: ${err}`);
            }
          }
        }
        break;
      }

      case "permission_request": {
        const pr = event as {
          tool_use_id: string;
          tool_name: string;
          input?: unknown;
          description?: string;
          ask_timeout_secs?: number;
          target_path?: string;
        };
        if (jid) {
          // Mirror the daemon's exact auto-deny window for this ask
          // (fallback = the daemon default, for malformed/old-daemon
          // events).
          const timeoutSecs = Math.max(1, pr.ask_timeout_secs ?? 300);
          // The daemon event carries the raw tool `input`, not a
          // description — render a truncated preview so the user isn't
          // approving blind.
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
          try {
            await sock.sendMessage(jid, { text });
          } catch {}
          this.permissionManager.registerRequest(
            sender,
            pr.tool_use_id,
            pr.tool_name,
            pr.description || "",
            async (phone, toolUseId, reason) => {
              // Timeout/supersede must deny with the daemon too — otherwise
              // the gate stays parked until its own auto-deny and the
              // turn hangs. The daemon's own auto-deny always fires first
              // (its timer starts before ours), so notify the user for a
              // real expiry regardless of whether the deny lands.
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
        const err = event as { code: string; message: string };
        // Release the slot before any network I/O: a slow/failed send must
        // never keep the single active slot wedged.
        this.senderTracker.clearAccumulator(sender);
        this.finishTurn(sender);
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

      case "result": {
        const accumulated = this.senderTracker.getAccumulated(sender);
        // Snapshot + release the slot before network I/O so a slow send
        // cannot keep the turn wedged and drop later events.
        this.senderTracker.clearAccumulator(sender);
        this.finishTurn(sender);
        if (accumulated.length > 0 && jid) {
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
              logger.error(
                `Failed to send result chunk: ${err?.message ?? err}`,
              );
            }
          }
          if (sendFailures > 0) {
            // A silently gapped answer reads as a complete one — mark the
            // loss on the last chunk that did get through.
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
        // Check for file paths in the result
        if (jid) {
          const filePaths = this.mediaHandler.detectFilePaths(accumulated);
          for (const fp of filePaths) {
            try {
              await this.mediaHandler.sendFile(sock, jid, fp);
            } catch (err) {
              logger.error(`Failed to send result file ${fp}: ${err}`);
            }
          }
        }
        break;
      }
    }
  }

  /**
   * 4.4 — Graceful shutdown: SIGTERM/SIGINT, save auth, close UDS, 10s force exit.
   */
  private setupShutdownHandlers(_sock: any): void {
    const shutdown = async (signal: string) => {
      if (this.shuttingDown) return;
      this.shuttingDown = true;
      logger.info(`\nShutdown initiated (${signal}).`);

      // Force exit after timeout
      const forceTimer = setTimeout(() => {
        logger.warn("Shutdown timeout exceeded (10s). Force exiting.");
        process.exit(1);
      }, SHUTDOWN_TIMEOUT_MS);
      forceTimer.unref();

      // Clean up PermissionManager timers
      this.permissionManager.cleanup();
      // Clean up MediaHandler temp files
      this.mediaHandler.cleanupAll();

      try {
        // Save auth state and disconnect WhatsApp
        await this.session.disconnect();
        logger.info("WhatsApp session saved and disconnected.");
      } catch (err) {
        logger.error(`Error disconnecting WhatsApp: ${err}`);
      }

      try {
        // Close UDS connection
        if (this.ipcClient) {
          await this.ipcClient.disconnect();
          logger.info("Daemon connection closed.");
        }
      } catch (err) {
        logger.error(`Error disconnecting daemon: ${err}`);
      }

      // Stop config watcher
      if (this.configWatcher) {
        this.configWatcher.close();
      }

      // Remove PID file
      this.removePidFile();

      clearTimeout(forceTimer);
      logger.info(`Shutdown complete (${signal}).`);
      process.exit(0);
    };

    process.on("SIGTERM", () => shutdown("SIGTERM"));
    process.on("SIGINT", () => shutdown("SIGINT"));
  }

  /** Reconnect after connection loss, backing off up to `reconnectMaxMs`. */
  private async reconnectDaemon(sock: any): Promise<void> {
    this.sock = sock;
    const maxMs = this.config.reconnectMaxMs || 300_000;
    await runReconnectLoop({
      baseMs: 5_000,
      maxMs,
      log: logger,
      sleep: (ms) => new Promise((r) => setTimeout(r, ms)),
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
        this.control = await attachControlChannel({
          socketPath: info.socket,
          initParams: buildDaemonInitParams(info, this.config.sharedSessionId),
          fallbackClient: client,
        });
        setDaemonMetrics({
          reconnectCount: this.daemonConnector.reconnectCount,
          lastConnectAt: this.daemonConnector.lastConnectAt,
        });
        this.setupStreamHandler(sock);
        client.onDisconnect(() => {
          if (!this.shuttingDown) {
            logger.warn("Daemon connection lost. Reconnecting...");
            void this.reconnectDaemon(sock);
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

// Only start when invoked directly (mirrors the Telegram guard): importing the
// module in a test must not run main(), which would process.exit on a disabled
// config and silently skip every test in this file.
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
