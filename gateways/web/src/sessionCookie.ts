/**
 * Reload-safe session cookie for the token-gated web gateway surfaces (#731,
 * #733, #1199).
 *
 * The address-bar scrub in `public/entryAuth.js` removes `?token=` from the
 * URL, so a plain browser navigation, `/api/auth` probe, or WebSocket upgrade
 * has no query parameter to present. The `HttpOnly; SameSite=Strict` cookie
 * set on the first valid entry load carries a DERIVED, expiring session
 * credential (`authSession.ts`) — never the permanent master token — and
 * authenticates all three surfaces without exposing the token to JS storage.
 */
import { SESSION_TTL_MS } from "./authSession.js";

export const SESSION_COOKIE_NAME = "kervan_web_token";
export const SESSION_COOKIE_MAX_AGE_SECONDS = Math.ceil(SESSION_TTL_MS / 1000);

/**
 * Pull this gateway's session credential out of a `Cookie` header. Values are
 * percent-encoded on the way in, so malformed escapes degrade to "absent"
 * instead of throwing inside the request listener.
 */
export function readSessionCookie(
  cookieHeader: string | undefined,
): string | null {
  if (!cookieHeader) return null;
  for (const pair of cookieHeader.split(";")) {
    const eq = pair.indexOf("=");
    if (eq < 0) continue;
    if (pair.slice(0, eq).trim() !== SESSION_COOKIE_NAME) continue;
    const raw = pair.slice(eq + 1).trim();
    try {
      return decodeURIComponent(raw);
    } catch {
      return null;
    }
  }
  return null;
}

/**
 * `HttpOnly` keeps the credential out of JS-readable storage on the
 * navigation path; `SameSite=Strict` keeps it off cross-site requests.
 * `Max-Age` bounds a leaked cookie to the credential's TTL; `Secure` is added
 * only when the socket itself is TLS — trusting a proxy-supplied header would
 * make the flag attacker-controllable.
 */
export function serializeSessionCookie(
  credential: string,
  isSecure: boolean,
  maxAgeSeconds = SESSION_COOKIE_MAX_AGE_SECONDS,
): string {
  return [
    `${SESSION_COOKIE_NAME}=${encodeURIComponent(credential)}`,
    "HttpOnly",
    "SameSite=Strict",
    "Path=/",
    `Max-Age=${maxAgeSeconds}`,
    ...(isSecure ? ["Secure"] : []),
  ].join("; ");
}

export function requestIsSecure(
  req: import("http").IncomingMessage | undefined,
): boolean {
  const socket = req?.socket as
    (import("net").Socket & { encrypted?: boolean }) | undefined;
  return socket?.encrypted === true;
}
