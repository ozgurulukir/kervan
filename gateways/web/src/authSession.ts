/**
 * Master-token loading and derived session credentials for the web gateway
 * (#1199). The master token is the permanent operator secret: it stays in the
 * query parameter / Bearer flows and never enters a cookie. A successful entry
 * load mints an expiring, HMAC-signed credential instead, so a cookie observed
 * on plaintext LAN (or in a log) is not a permanent credential.
 */
import * as crypto from "crypto";
import { loadConfig } from "kervan-ipc/config";
import { createAuthThrottle, type AuthThrottle } from "./authThrottle.js";

export const MIN_MASTER_TOKEN_LENGTH = 24;
export const SESSION_TTL_MS = 12 * 60 * 60 * 1000;
const SESSION_VERSION = "v1";
const CREDENTIAL_MAX_LENGTH = 256;

function constantTimeEqual(a: string, b: string): boolean {
  const left = Buffer.from(a, "utf-8");
  const right = Buffer.from(b, "utf-8");
  if (left.length !== right.length) return false;
  return crypto.timingSafeEqual(left, right);
}

/** Constant-time master-token comparison (query parameter / Bearer flows). */
export function isValidToken(
  providedToken: string | null | undefined,
  expectedToken: string,
): boolean {
  if (!providedToken) return false;
  return constantTimeEqual(providedToken, expectedToken);
}

/**
 * A short or low-entropy token is a guessing surface even with throttling.
 * Configured weak values fail loudly with remediation instead of silently
 * weakening the boundary; unset values get a fresh 256-bit token.
 */
export function assertMasterTokenStrength(
  token: string,
  source: string,
): string {
  if (
    token.length < MIN_MASTER_TOKEN_LENGTH ||
    /\s/.test(token) ||
    new Set(token).size < 4
  ) {
    throw new Error(
      `Web gateway token from ${source} is too weak: use at least ${MIN_MASTER_TOKEN_LENGTH} non-whitespace characters with 4 distinct characters (e.g. openssl rand -hex 32).`,
    );
  }
  return token;
}

export interface TokenLoadDeps {
  env?: NodeJS.ProcessEnv;
  load?: () => { web?: { token?: string } };
  randomBytes?: (size: number) => Buffer;
}

export function loadExpectedToken(deps: TokenLoadDeps = {}): string {
  const configured = (deps.env ?? process.env).KERVAN_WEB_TOKEN;
  if (configured)
    return assertMasterTokenStrength(configured, "KERVAN_WEB_TOKEN");
  let fromConfig: string | undefined;
  try {
    const token = (deps.load ?? loadConfig)().web?.token;
    if (typeof token === "string" && token.length > 0) fromConfig = token;
  } catch {
    // A corrupt config is already diagnosed by loadConfig; a missing token
    // still gets a fresh strong credential instead of bricking the gateway.
  }
  if (fromConfig) return assertMasterTokenStrength(fromConfig, "web.token");
  return (deps.randomBytes ?? crypto.randomBytes)(32).toString("hex");
}

function sign(payload: string, masterToken: string): string {
  return crypto.createHmac("sha256", masterToken).update(payload).digest("hex");
}

/** Mint a fresh credential; the nonce rotates it on every valid entry load. */
export function createSessionCredential(
  masterToken: string,
  nowMs = Date.now(),
  ttlMs = SESSION_TTL_MS,
): string {
  const payload = `${SESSION_VERSION}.${nowMs + ttlMs}.${crypto.randomUUID().replace(/-/g, "")}`;
  return `${payload}.${sign(`${payload}|${masterToken}`, masterToken)}`;
}

/** Verify structure, signature and expiry; never accept the master token. */
export function verifySessionCredential(
  credential: string | null | undefined,
  masterToken: string,
  nowMs = Date.now(),
): boolean {
  if (!credential || credential.length > CREDENTIAL_MAX_LENGTH) return false;
  const parts = credential.split(".");
  if (parts.length !== 4 || parts[0] !== SESSION_VERSION) return false;
  const [version, expiry, nonce, signature] = parts;
  void version;
  if (!/^\d{1,15}$/.test(expiry) || !/^[0-9a-f]{32}$/.test(nonce)) return false;
  if (!/^[0-9a-f]{64}$/.test(signature)) return false;
  const expiresAt = Number(expiry);
  if (!Number.isSafeInteger(expiresAt) || expiresAt <= nowMs) return false;
  const payload = `${SESSION_VERSION}.${expiry}.${nonce}`;
  return constantTimeEqual(
    signature,
    sign(`${payload}|${masterToken}`, masterToken),
  );
}

export type CredentialKind = "master" | "session";

export interface AuthDecision {
  ok: boolean;
  status?: 401 | 429;
  retryAfterMs?: number;
}

export interface AuthGate {
  authorize(
    provided: string | null | undefined,
    kind: CredentialKind,
    clientKey: string | undefined,
    at?: number,
  ): AuthDecision;
}

/** One gate instance (and therefore one throttle) shared by all 3 surfaces. */
export function createAuthGate(
  expectedToken: string,
  options: { throttle?: AuthThrottle; nowMs?: () => number } = {},
): AuthGate {
  const throttle = options.throttle ?? createAuthThrottle();
  const now = options.nowMs ?? Date.now;
  return {
    authorize(provided, kind, clientKey, at = now()) {
      const admitted = throttle.admit(clientKey, at);
      if (!admitted.allowed) {
        return {
          ok: false,
          status: 429,
          retryAfterMs: admitted.retryAfterMs,
        };
      }
      const valid =
        kind === "session"
          ? verifySessionCredential(provided, expectedToken, at)
          : isValidToken(provided, expectedToken);
      if (!valid) {
        throttle.recordFailure(clientKey, at);
        return { ok: false, status: 401 };
      }
      throttle.recordSuccess(clientKey);
      return { ok: true };
    },
  };
}
