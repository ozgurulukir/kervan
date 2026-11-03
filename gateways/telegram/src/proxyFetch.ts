/**
 * Telegram gateway egress proxy.
 *
 * Every outbound HTTPS call — the Bot API transport AND the raw file
 * downloads — goes through the single fetch wrapper built here, so a
 * configured proxy cannot be silently bypassed by a stray call site.
 *
 * Proxy URL resolution order (first match wins):
 *   1. `telegram.proxy` from ~/.kervan/config.json — explicit operator
 *      intent; wins over everything and is NOT subject to NO_PROXY;
 *   2. `HTTPS_PROXY` / `https_proxy` from the environment (uppercase first),
 *      unless `NO_PROXY` / `no_proxy` exempts the Telegram API host;
 *   3. none — direct connection (default, behavior unchanged).
 *
 * Supported proxy schemes: `http://` and `https://` (HTTP CONNECT tunnel),
 * plus `socks5://`, `socks5h://` and `socks://` (SOCKS5; the destination
 * hostname is sent to the proxy for resolution, so the spellings only differ
 * by name). Proxy credentials may be embedded in the URL
 * (`...://user:pass@host:port`) and are read from config/env only — they are
 * never logged and never echoed in error messages.
 *
 * A malformed or unsupported proxy URL throws ProxyConfigError so the
 * gateway fails loudly at startup instead of silently going direct.
 */
import {
  ProxyAgent,
  Socks5ProxyAgent,
  fetch as undiciFetch,
  type Dispatcher,
} from "undici";

/** Host all Telegram egress (API calls + file downloads) is addressed to. */
export const TELEGRAM_API_HOST = "api.telegram.org";

const HTTP_PROXY_SCHEMES = new Set(["http:", "https:"]);
const SOCKS_PROXY_SCHEMES = new Set(["socks5:", "socks5h:", "socks:"]);
const SUPPORTED_SCHEMES_HINT = "http://, https://, socks5:// or socks5h://";

/** Actionable, credential-free failure for an unusable proxy URL. */
export class ProxyConfigError extends Error {
  constructor(reason: string) {
    super(
      `Invalid Telegram proxy URL: ${reason}. Supported proxy schemes: ` +
        `${SUPPORTED_SCHEMES_HINT}. Set telegram.proxy in ` +
        `~/.kervan/config.json or the HTTPS_PROXY environment variable.`,
    );
    this.name = "ProxyConfigError";
  }
}

/** Parse and validate a proxy URL; throws ProxyConfigError when unusable. */
function parseProxyUrl(raw: string): URL {
  let url: URL;
  try {
    url = new URL(raw);
  } catch {
    throw new ProxyConfigError("not a parseable URL");
  }
  if (
    !HTTP_PROXY_SCHEMES.has(url.protocol) &&
    !SOCKS_PROXY_SCHEMES.has(url.protocol)
  ) {
    throw new ProxyConfigError(`scheme "${url.protocol}" is not supported`);
  }
  if (!url.hostname) {
    throw new ProxyConfigError("proxy host is missing");
  }
  return url;
}

/**
 * Minimal NO_PROXY semantics for the environment fallback: `*` exempts
 * everything; a comma-separated entry matches when it equals the host or is
 * a dot-boundary suffix of it (leading dots allowed). Case-insensitive.
 */
export function isNoProxyExempt(
  host: string,
  noProxy: string | undefined,
): boolean {
  if (!noProxy) return false;
  const h = host.toLowerCase();
  for (const rawEntry of noProxy.split(",")) {
    const entry = rawEntry.trim().toLowerCase().replace(/^\.+/, "");
    if (entry === "*") return true;
    if (!entry) continue;
    if (h === entry || h.endsWith(`.${entry}`)) return true;
  }
  return false;
}

/**
 * Resolve the effective proxy URL: explicit knob → standard proxy env
 * (NO_PROXY-exempt) → null. Throws ProxyConfigError on malformed input so
 * the gateway fails at startup instead of silently mis-routing traffic.
 */
export function resolveProxyUrl(
  explicit: string | null | undefined,
  env: NodeJS.ProcessEnv = process.env,
): string | null {
  const knob = explicit?.trim();
  if (knob) {
    parseProxyUrl(knob);
    return knob;
  }
  const envProxy = env.HTTPS_PROXY?.trim() || env.https_proxy?.trim();
  if (!envProxy) return null;
  if (isNoProxyExempt(TELEGRAM_API_HOST, env.NO_PROXY ?? env.no_proxy)) {
    return null;
  }
  parseProxyUrl(envProxy);
  return envProxy;
}

/**
 * Build the dispatcher for a validated proxy URL: an HTTP CONNECT agent for
 * http(s) proxies, the SOCKS5 agent otherwise. Construction does no I/O.
 */
export function buildProxyDispatcher(proxyUrl: string): Dispatcher {
  const url = parseProxyUrl(proxyUrl);
  if (HTTP_PROXY_SCHEMES.has(url.protocol)) {
    return new ProxyAgent({ uri: url.href });
  }
  // socks5h:// and socks:// are aliases: the SOCKS5 wire protocol sends the
  // destination hostname to the proxy (address type 0x03) either way, so the
  // agent only ever sees socks5://.
  const auth =
    url.username || url.password ? `${url.username}:${url.password}@` : "";
  return new Socks5ProxyAgent(new URL(`socks5://${auth}${url.host}`));
}

/**
 * Build the one fetch all Telegram egress must use. No proxy resolved → the
 * platform fetch, untouched. Otherwise the same platform semantics bound to
 * a per-request proxy dispatcher, so nothing else in this process changes.
 * Request-object inputs are rejected loudly (all gateway call sites pass
 * string URLs); constructing the wrapper performs no I/O.
 */
export function createProxiedFetch(
  proxyUrl: string | null | undefined,
  env: NodeJS.ProcessEnv = process.env,
): typeof fetch {
  const resolved = resolveProxyUrl(proxyUrl, env);
  if (!resolved) return fetch;
  const dispatcher = buildProxyDispatcher(resolved);
  // @types/node 26 models global fetch as an overloaded callable, which a
  // single-signature wrapper can never satisfy directly; the runtime guard
  // below still rejects non-string/non-URL inputs loudly, so bridge the
  // cast through unknown (types-only; no runtime effect).
  return ((input: string | URL | Request, init?: RequestInit) => {
    if (typeof input !== "string" && !(input instanceof URL)) {
      throw new TypeError(
        "Proxied Telegram fetch only supports string or URL input",
      );
    }
    return undiciFetch(input, { ...(init ?? {}), dispatcher } as Parameters<
      typeof undiciFetch
    >[1]);
  }) as unknown as typeof fetch;
}

/**
 * Credential-free proxy description for startup logs: `scheme://host:port`,
 * or "direct connection" when no proxy applies.
 */
export function describeProxy(
  explicit: string | null | undefined,
  env: NodeJS.ProcessEnv = process.env,
): string {
  const resolved = resolveProxyUrl(explicit, env);
  if (!resolved) return "direct connection";
  const url = new URL(resolved);
  return `${url.protocol}//${url.host}`;
}
