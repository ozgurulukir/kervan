/** Baileys Session Manager (v7.x); QR or pairing code via --pairing. */
import * as fs from "fs";
import * as path from "path";
import * as readline from "readline";
import { createLogger } from "kervan-ipc/logger";
import { retryDelayMs, type SessionLifecycleState } from "kervan-ipc/gateway";
import {
  notifySocketReplacement,
  type SocketReplacementHandler,
} from "./socketBindings.js";
// Single source of truth for reconnect backoff and lifecycle states.
export { retryDelayMs };
export type { SessionLifecycleState };

const runtimeLogger = createLogger("whatsapp");
const log = (level: "info" | "warn" | "error", args: unknown[]) =>
  runtimeLogger[level](args.map(String).join(" "));

let makeWASocket: any;
let useMultiFileAuthState: any;
let DisconnectReason: any;
let Browsers: any;
let fetchLatestBaileysVersion: any;
async function loadDeps() {
  const baileys = await import("@whiskeysockets/baileys");
  makeWASocket = baileys.makeWASocket ?? baileys.default;
  useMultiFileAuthState = baileys.useMultiFileAuthState;
  DisconnectReason = baileys.DisconnectReason;
  Browsers = baileys.Browsers;
  fetchLatestBaileysVersion = baileys.fetchLatestBaileysVersion;
}
const MAX_RETRIES = 5;
const usePairingMode = process.argv.includes("--pairing");

const logger = {
  level: "warn" as const,
  info: (...args: any[]) => log("info", args),
  warn: (...args: any[]) => log("warn", ["[Baileys warn]", ...args]),
  error: (...args: any[]) => log("error", ["[Baileys error]", ...args]),
  debug: () => {},
  trace: () => {},
  fatal: (...args: any[]) => log("error", ["[Baileys fatal]", ...args]),
  child: () => logger,
} as any;

function secureAuthDirectory(authDir: string): void {
  rejectSymlinkedPathPrefix(authDir);
  const directory = fs.lstatSync(authDir);
  if (!directory.isDirectory() || directory.isSymbolicLink()) {
    throw new Error("WhatsApp auth path must be a real directory");
  }
  fs.chmodSync(authDir, 0o700);
  for (const entry of fs.readdirSync(authDir, { withFileTypes: true })) {
    const entryPath = path.join(authDir, entry.name);
    if (entry.isSymbolicLink()) {
      throw new Error("WhatsApp auth directory contains a symbolic link");
    }
    if (entry.isFile()) fs.chmodSync(entryPath, 0o600);
  }
}
function rejectSymlinkedPathPrefix(target: string): void {
  let current = path.resolve(target);
  while (true) {
    try {
      if (fs.lstatSync(current).isSymbolicLink()) {
        throw new Error("WhatsApp auth path contains a symbolic link");
      }
    } catch (error: any) {
      if (error?.code !== "ENOENT") throw error;
    }
    const parent = path.dirname(current);
    if (parent === current) return;
    current = parent;
  }
}

function prompt(question: string): Promise<string> {
  const rl = readline.createInterface({
    input: process.stdin,
    output: process.stdout,
  });
  return new Promise((resolve) => {
    rl.question(question, (answer) => {
      rl.close();
      resolve(answer.trim());
    });
  });
}

function displayQR(qr: string) {
  try {
    import("qrcode-terminal")
      .then((mod: any) => {
        const qt = mod.default ?? mod;
        if (typeof qt.generate === "function") {
          qt.generate(qr, { small: true });
        } else {
          printQRAsURL(qr);
        }
      })
      .catch(() => printQRAsURL(qr));
  } catch {
    printQRAsURL(qr);
  }
}

function printQRAsURL(_qr: string) {
  runtimeLogger.info(
    `\n📷 Open this URL in browser to get QR code, then scan with WhatsApp:\n`,
  );
  runtimeLogger.info(
    "QR data was not written to logs. Use terminal QR output instead.",
  );
}

export class SessionManager {
  private sock: any = null;
  private phoneNumber: string | null = null;
  private _isConnected = false;
  private authDir: string;
  private pairingPhone: string | null;
  private proxyUrl: string | null = null;
  private proxyAgent: any = undefined;
  private initializePromise: Promise<any> | null = null;
  private retryTimer: ReturnType<typeof setTimeout> | null = null;
  private connectionGeneration = 0;
  private lifecycleGeneration = 0;
  private pendingReject: ((reason?: unknown) => void) | null = null;
  private stopping = false;
  private lifecycleState: SessionLifecycleState = "idle";
  private boundSocket: unknown = null;
  private socketReplacedHandler: SocketReplacementHandler | null = null;

  /** authDir is resolved once by requireAuthDir; never re-resolve here. */
  constructor(authDir: string, pairingPhone?: string, proxyUrl?: string) {
    this.authDir = authDir;
    this.pairingPhone = pairingPhone ?? null;
    this.proxyUrl = proxyUrl ?? null;
  }

  private async initProxy(): Promise<void> {
    if (this.proxyUrl && !this.proxyAgent) {
      try {
        const mod = await import("socks-proxy-agent");
        const SocksProxyAgent = mod.SocksProxyAgent || (mod as any).default;
        this.proxyAgent = new SocksProxyAgent(this.proxyUrl);
        runtimeLogger.info("Using configured proxy.");
      } catch (err: any) {
        runtimeLogger.warn(`Failed to create proxy agent: ${err.message}`);
      }
    }
  }

  async initialize(): Promise<any> {
    if (this._isConnected && this.sock) return this.sock;
    if (this.initializePromise) return this.initializePromise;

    if (this.retryTimer) {
      clearTimeout(this.retryTimer);
      this.retryTimer = null;
    }
    this.stopping = false;
    this.lifecycleState = "connecting";
    const lifecycleGeneration = ++this.lifecycleGeneration;
    const initialization = this.initializeInternal(lifecycleGeneration);
    this.initializePromise = initialization;
    try {
      return await initialization;
    } catch (error) {
      if (this.lifecycleGeneration === lifecycleGeneration && !this.stopping) {
        const state = this.getLifecycleState();
        if (state !== "logged_out") this.lifecycleState = "idle";
      }
      throw error;
    } finally {
      if (this.initializePromise === initialization) {
        this.initializePromise = null;
      }
    }
  }
  private async initializeInternal(lifecycleGeneration: number): Promise<any> {
    await loadDeps();
    if (lifecycleGeneration !== this.lifecycleGeneration || this.stopping) {
      throw new Error("WhatsApp initialization was stopped");
    }
    await this.initProxy();
    let waVersion: number[] | undefined;
    try {
      const latest = await fetchLatestBaileysVersion();
      if (latest?.version) waVersion = latest.version;
    } catch (err: any) {
      runtimeLogger.warn(
        `Could not fetch latest WhatsApp version: ${err.message}`,
      );
    }
    if (lifecycleGeneration !== this.lifecycleGeneration || this.stopping) {
      throw new Error("WhatsApp initialization was stopped");
    }
    rejectSymlinkedPathPrefix(this.authDir);
    try {
      const existing = fs.lstatSync(this.authDir);
      if (existing.isSymbolicLink() || !existing.isDirectory()) {
        throw new Error("WhatsApp auth path must be a real directory");
      }
    } catch (error: any) {
      if (error?.code !== "ENOENT") throw error;
    }
    fs.mkdirSync(this.authDir, { recursive: true, mode: 0o700 });
    secureAuthDirectory(this.authDir);
    const { state, saveCreds } = await useMultiFileAuthState(this.authDir);
    if (lifecycleGeneration !== this.lifecycleGeneration || this.stopping) {
      throw new Error("WhatsApp initialization was stopped");
    }
    const hasAuth =
      fs.existsSync(path.join(this.authDir, "creds.json")) &&
      state.creds?.registered;

    return new Promise((resolve, reject) => {
      let retries = 0;
      let pairingRequested = false;
      let settled = false;

      const settleReject = (reason?: unknown) => {
        if (settled) return;
        settled = true;
        this.pendingReject = null;
        reject(
          reason instanceof Error
            ? reason
            : new Error(String(reason ?? "WhatsApp initialization failed")),
        );
      };

      this.pendingReject = settleReject;
      const startSocket = () => {
        if (this.stopping || lifecycleGeneration !== this.lifecycleGeneration) {
          settleReject(new Error("WhatsApp initialization was stopped"));
          return;
        }

        const generation = ++this.connectionGeneration;
        const browserConfig = Browsers
          ? Browsers.ubuntu("Chrome")
          : ["Kervan", "Chrome", "22.04"];

        const sock = makeWASocket({
          auth: state,
          browser: browserConfig,
          connectTimeoutMs: 60_000,
          logger,
          ...(waVersion ? { version: waVersion } : {}),
          ...(this.proxyAgent
            ? { agent: this.proxyAgent, fetchAgent: this.proxyAgent }
            : {}),
        });
        this.sock = sock;

        const isCurrentSocket = () =>
          generation === this.connectionGeneration && this.sock === sock;

        // A retry creates a new socket after close cleared this.sock.
        const previousSocket = this.boundSocket;
        this.boundSocket = sock;
        notifySocketReplacement(
          previousSocket,
          sock,
          isCurrentSocket,
          this.socketReplacedHandler,
        );

        const scheduleRetry = () => {
          if (this.stopping || this.retryTimer) return;
          this.retryTimer = setTimeout(() => {
            this.retryTimer = null;
            startSocket();
          }, retryDelayMs(retries));
        };

        sock.ev.on("creds.update", () => {
          void saveCreds()
            .then(() => secureAuthDirectory(this.authDir))
            .catch((err: unknown) => {
              const message = err instanceof Error ? err.message : String(err);
              logger.error(`Failed to save auth credentials: ${message}`);
            });
        });

        sock.ev.on("connection.update", async (update: any) => {
          const { connection, lastDisconnect, qr } = update;

          if (qr) {
            if (usePairingMode && !pairingRequested) {
              pairingRequested = true;
              try {
                let phone = this.pairingPhone;
                if (!phone) {
                  phone = await prompt(
                    "\n📱 Enter WhatsApp phone (e.g. +8613812345678): ",
                  );
                }
                const cleaned = phone.replace(/[^0-9]/g, "");
                runtimeLogger.info(
                  `\nRequesting pairing code for +${cleaned}...`,
                );
                const code = await sock.requestPairingCode(cleaned);
                runtimeLogger.info(`\n🔑 Pairing code: ${code}`);
                runtimeLogger.info(
                  `Open WhatsApp → Settings → Linked Devices → Link a Device`,
                );
                runtimeLogger.info(
                  `Choose "Link with phone number instead" and enter the code.\n`,
                );
              } catch (err: any) {
                runtimeLogger.error(`Pairing code failed: ${err.message}`);
                runtimeLogger.info("\nFalling back to QR code:");
                await displayQR(qr);
              }
            } else {
              runtimeLogger.info("\n📱 Scan this QR code with WhatsApp:");
              await displayQR(qr);
              runtimeLogger.info(
                "Open WhatsApp → Settings → Linked Devices → Link a Device → Scan QR\n",
              );
            }
          }

          if (connection === "open" && isCurrentSocket()) {
            retries = 0;
            this.lifecycleState = "connected";
            this.sock = sock;
            this._isConnected = true;
            this.phoneNumber = sock.user?.id
              ? "+" + sock.user.id.split(":")[0]
              : null;
            runtimeLogger.info(
              `\n✅ WhatsApp connected${this.phoneNumber ? ` as ${this.phoneNumber}` : ""}.`,
            );
            if (!settled) {
              settled = true;
              this.pendingReject = null;
              resolve(sock);
            }
          }

          if (connection === "close" && isCurrentSocket()) {
            this._isConnected = false;
            this.phoneNumber = null;
            this.sock = null;
            const statusCode = (lastDisconnect?.error as any)?.output
              ?.statusCode;
            const isLoggedOut = statusCode === DisconnectReason?.loggedOut;
            if (this.stopping) {
              this.lifecycleState = "stopping";
              settleReject(new Error("WhatsApp connection stopped"));
              return;
            }
            if (isLoggedOut) {
              this.lifecycleState = "logged_out";
              runtimeLogger.info("Logged out. Clearing auth state.");
              this.clearAuthState();
              settleReject(new Error("Logged out from WhatsApp"));
              return;
            }
            this.lifecycleState = "reconnecting";
            retries++;
            if (retries > MAX_RETRIES) {
              this.lifecycleState = "idle";
              settleReject(
                new Error(
                  `Failed after ${MAX_RETRIES} retries (status=${statusCode})`,
                ),
              );
              return;
            }
            runtimeLogger.info(
              `Connection closed (status=${statusCode}). Retry ${retries}/${MAX_RETRIES} in ${retryDelayMs(retries)}ms...`,
            );
            scheduleRetry();
          }
        });
      };

      if (!hasAuth) {
        runtimeLogger.info(
          `\n📱 Mode: ${usePairingMode ? "Pairing Code" : "QR Code scan"}`,
        );
      }
      startSocket();
    });
  }
  getPhoneNumber(): string | null {
    return this.phoneNumber;
  }
  isConnected(): boolean {
    return this._isConnected;
  }
  getSocket(): any {
    return this.sock;
  }
  getLifecycleState(): SessionLifecycleState {
    return this.lifecycleState;
  }
  /** Subscribe to fresh-socket replacements (generation-guarded in makeSocket). */
  onSocketReplaced(handler: SocketReplacementHandler | null): void {
    this.socketReplacedHandler = handler;
  }
  async disconnect(): Promise<void> {
    this.stopping = true;
    this.lifecycleState = "stopping";
    this.lifecycleGeneration++;
    this.connectionGeneration++;
    if (this.retryTimer) {
      clearTimeout(this.retryTimer);
      this.retryTimer = null;
    }
    this.pendingReject?.(new Error("WhatsApp connection stopped"));
    this.pendingReject = null;

    const socket = this.sock;
    this.sock = null;
    this._isConnected = false;
    this.phoneNumber = null;
    this.initializePromise = null;
    if (socket) {
      try {
        socket.end(undefined);
      } catch {}
    }
  }

  clearAuthState(): void {
    try {
      rejectSymlinkedPathPrefix(this.authDir);
      fs.rmSync(this.authDir, { recursive: true, force: true });
    } catch (error) {
      runtimeLogger.warn(
        `Failed to clear WhatsApp auth state: ${String(error)}`,
      );
    }
  }
}
