/**
 * Reload-safe session cookie for the token-gated web gateway surfaces (#731, #733).
 *
 * The address-bar scrub in `public/reconnect.js` removes `?token=` from the
 * URL, so a plain browser navigation, `/api/auth` probe, or WebSocket upgrade
 * has no query parameter to present. The `HttpOnly; SameSite=Strict` cookie
 * set on the first valid entry load authenticates all three surfaces without
 * exposing the token to JS-readable storage.
 */
export const SESSION_COOKIE_NAME = "kervan_web_token";

/**
 * Pull this gateway's token out of a `Cookie` header. Values are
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
 * `HttpOnly` keeps the token out of JS-readable storage on the navigation
 * path; `SameSite=Strict` keeps it off cross-site requests. No `Max-Age` /
 * `Expires` means it dies with the browser session. `Secure` is added only
 * when the socket itself is TLS: trusting a proxy-supplied header would make
 * the flag attacker-controllable.
 */
export function serializeSessionCookie(
  token: string,
  isSecure: boolean,
): string {
  return [
    `${SESSION_COOKIE_NAME}=${encodeURIComponent(token)}`,
    "HttpOnly",
    "SameSite=Strict",
    "Path=/",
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
