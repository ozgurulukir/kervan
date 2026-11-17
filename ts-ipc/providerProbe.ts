/**
 * Provider probe: validates an LLM provider endpoint + API key with a single
 * free metadata call (GET /v1/models) — no billable completion request.
 *
 * The endpoint construction mirrors the daemon's URL auto-detection
 * (kervan-core/src/api/client.rs + api/openai_client.rs) so a passing probe
 * validates the exact endpoint shape the daemon will build for real queries.
 * The fetch implementation is injectable for hermetic tests.
 */
import type { ModelProfile } from "./config.js";

export type ProbeStatus =
  | "ok" // 2xx — endpoint + key accepted
  | "auth" // 401/403 — key rejected
  | "unsupported" // 404 — endpoint reachable but no /models route (key unverified)
  | "client_error" // other 4xx — bad request shape / gated
  | "server_error" // 5xx — provider-side failure
  | "blocked" // endpoint refused by the local URL/address guard (#466)
  | "unreachable"; // network failure or timeout

export interface ProbeTarget {
  /** API protocol: "anthropic" or "openai". */
  apiType: string;
  baseUrl?: string | null;
  apiKey?: string | null;
  /** Optional: checked against the returned model list when available. */
  model?: string | null;
}

export interface ProbeResult {
  status: ProbeStatus;
  ok: boolean;
  httpStatus: number | null;
  /** Human-readable, secret-free explanation. */
  detail: string;
  latencyMs: number;
  /** Model ids when the provider returned a list (capped). */
  models: string[];
  /** Whether `model` appears in the returned list; null when no list. */
  modelFound: boolean | null;
  /** Probed endpoint (contains no secrets). */
  endpoint: string;
}

const PROBE_TIMEOUT_MS = 10_000;
const MAX_LISTED_MODELS = 25;

/** Default protocol endpoints — kept in sync with api/client.rs defaults. */
export const DEFAULT_ANTHROPIC_BASE_URL = "https://api.anthropic.com";
export const DEFAULT_OPENAI_BASE_URL = "https://api.openai.com";

function trimTrailingSlash(url: string): string {
  return url.replace(/\/+$/, "");
}

const MAX_REDIRECTS = 3;

function normalizeHostname(hostname: string): string {
  return hostname.toLowerCase().replace(/^\[|\]$/g, "");
}

/** Loopback names/addresses (the only hosts allowed for plaintext HTTP). */
export function isLoopbackHostname(hostname: string): boolean {
  const h = normalizeHostname(hostname);
  return (
    h === "localhost" ||
    h.endsWith(".localhost") ||
    h === "ip6-localhost" ||
    h === "ip6-loopback" ||
    h === "::1" ||
    h === "0:0:0:0:0:0:0:1" ||
    // Strict IPv4 loopback: `startsWith("127.")` would also match a DNS name
    // like `127.0.0.1.evil.com`, which must not be treated as loopback.
    (/^127(?:\.\d{1,3}){3}$/.test(h) &&
      h.split(".").every((part) => {
        const n = Number(part);
        return Number.isInteger(n) && n >= 0 && n <= 255;
      }))
  );
}

/**
 * Private, link-local, unspecified and cloud-metadata addresses, mirroring the
 * daemon's outbound net_guard intent. Loopback is deliberately NOT in this set
 * (it is handled by the plaintext opt-in rule below).
 */
export function isDeniedAddress(hostname: string): boolean {
  const h = normalizeHostname(hostname);
  if (h === "" || h === "0.0.0.0" || h === "::") return true;
  if (isLoopbackHostname(h)) return false;
  if (h.startsWith("10.")) return true;
  if (/^172\.(1[6-9]|2\d|3[01])\./.test(h)) return true;
  if (h.startsWith("192.168.")) return true;
  if (h.startsWith("169.254.")) return true; // link-local + cloud metadata
  if (h.startsWith("100.100.100.")) return true; // Alibaba metadata
  if (h === "metadata.google.internal" || h === "metadata") return true;
  if (/^f[cd][0-9a-f]{2}:/i.test(h)) return true; // fc00::/7, fd00::/8
  if (/^fe[89ab][0-9a-f]:/i.test(h)) return true; // fe80::/10 link-local
  return false;
}

/** True when `url` is an explicit plaintext loopback base URL. */
export function isLoopbackBaseUrl(url: string | null | undefined): boolean {
  if (!url) return false;
  try {
    const parsed = new URL(url);
    return parsed.protocol === "http:" && isLoopbackHostname(parsed.hostname);
  } catch {
    return false;
  }
}

export interface UrlCheck {
  ok: boolean;
  reason?: string;
}

/**
 * Validate a probe URL before any credential is attached (#466):
 * HTTPS is required; plaintext is allowed only for loopback with an explicit
 * opt-in; private/link-local/metadata addresses need the same opt-in.
 */
export function checkProbeUrl(url: string, allowInsecure: boolean): UrlCheck {
  let parsed: URL;
  try {
    parsed = new URL(url);
  } catch {
    return { ok: false, reason: "Invalid provider URL." };
  }
  if (parsed.protocol === "http:") {
    if (!isLoopbackHostname(parsed.hostname)) {
      return {
        ok: false,
        reason:
          "Refusing plaintext HTTP to a non-loopback host. Use HTTPS, or set an explicit insecure loopback opt-in.",
      };
    }
    if (!allowInsecure) {
      return {
        ok: false,
        reason:
          "Refusing plaintext HTTP without an explicit insecure loopback opt-in (--allow-insecure).",
      };
    }
  } else if (parsed.protocol !== "https:") {
    return {
      ok: false,
      reason: `Refusing unsupported URL scheme '${parsed.protocol}'. Use HTTPS.`,
    };
  }
  if (isDeniedAddress(parsed.hostname) && !allowInsecure) {
    return {
      ok: false,
      reason:
        "Refusing a private, link-local or metadata address without an explicit opt-in.",
    };
  }
  return { ok: true };
}

/**
 * Derive the GET /models endpoint the same way the daemon derives
 * /v1/messages (anthropic) and /v1/chat/completions (openai) from base_url:
 * bases already containing a version segment keep it, bare bases get the
 * version prefix appended.
 */
export function buildModelsEndpoint(
  apiType: string,
  baseUrl?: string | null,
): string {
  const isAnthropic = apiType.toLowerCase() !== "openai";
  const base = trimTrailingSlash(
    (baseUrl ?? "").trim() ||
      (isAnthropic ? DEFAULT_ANTHROPIC_BASE_URL : DEFAULT_OPENAI_BASE_URL),
  );
  if (isAnthropic) {
    if (base.includes("/v1/messages")) {
      return base.replace(/\/messages$/, "/models");
    }
    if (base.endsWith("/v1")) {
      return `${base}/models`;
    }
    return `${base}/v1/models`;
  }
  if (base.includes("/chat/completions")) {
    return base.replace(/\/chat\/completions$/, "/models");
  }
  if (base.endsWith("/v1") || base.endsWith("/v4")) {
    return `${base}/models`;
  }
  return `${base}/v1/models`;
}

/** Map an HTTP status from the probe call to a probe status class. */
export function classifyHttpStatus(code: number): ProbeStatus {
  if (code >= 200 && code < 300) return "ok";
  if (code === 401 || code === 403) return "auth";
  if (code === 404) return "unsupported";
  if (code < 500) return "client_error";
  return "server_error";
}

function extractModelIds(payload: unknown): string[] {
  const ids: string[] = [];
  const candidates =
    payload && typeof payload === "object"
      ? ((payload as Record<string, unknown>).data ??
        (payload as Record<string, unknown>).models)
      : undefined;
  if (!Array.isArray(candidates)) return ids;
  for (const entry of candidates) {
    if (ids.length >= MAX_LISTED_MODELS) break;
    const id =
      entry && typeof entry === "object"
        ? ((entry as Record<string, unknown>).id ??
          (entry as Record<string, unknown>).name)
        : undefined;
    if (typeof id === "string" && id.length > 0) ids.push(id);
  }
  return ids;
}

const STATUS_DETAIL: Record<ProbeStatus, string> = {
  ok: "Endpoint and API key accepted.",
  auth: "API key rejected by the provider.",
  unsupported:
    "Endpoint reachable but it does not expose /models (key not verified).",
  client_error: "Endpoint rejected the request.",
  server_error: "Provider returned a server error.",
  blocked: "Endpoint refused by the local safety guard.",
  unreachable: "Could not reach the endpoint.",
};

/**
 * Probe a provider profile with a free authenticated metadata call.
 * Never throws — network failures and guard refusals are reported in
 * ProbeResult.status. Credentials are attached only after the URL passes the
 * local guard, and are never forwarded to a different origin (#466).
 */
export async function probeProvider(
  target: ProbeTarget,
  opts?: {
    fetchImpl?: typeof fetch;
    timeoutMs?: number;
    /** Explicit opt-in for plaintext loopback / private addresses. */
    allowInsecure?: boolean;
  },
): Promise<ProbeResult> {
  const fetchImpl = opts?.fetchImpl ?? fetch;
  const timeoutMs = opts?.timeoutMs ?? PROBE_TIMEOUT_MS;
  const allowInsecure = opts?.allowInsecure ?? false;
  const endpoint = buildModelsEndpoint(target.apiType, target.baseUrl);
  const isAnthropic = target.apiType.toLowerCase() !== "openai";
  const started = Date.now();

  const blocked = (reason: string): ProbeResult => ({
    status: "blocked",
    ok: false,
    httpStatus: null,
    detail: reason,
    latencyMs: Date.now() - started,
    models: [],
    modelFound: null,
    endpoint,
  });

  // Validate the user-named endpoint BEFORE building any credential header.
  const urlCheck = checkProbeUrl(endpoint, allowInsecure);
  if (!urlCheck.ok) return blocked(urlCheck.reason ?? STATUS_DETAIL.blocked);

  let origin: string;
  try {
    origin = new URL(endpoint).origin;
  } catch {
    return blocked("Invalid provider URL.");
  }

  const headers: Record<string, string> = {};
  const key = (target.apiKey ?? "").trim();
  if (key !== "") {
    if (isAnthropic) {
      headers["x-api-key"] = key;
      headers["anthropic-version"] = "2023-06-01";
    } else {
      headers["Authorization"] = `Bearer ${key}`;
    }
  }

  const controller = new AbortController();
  const timer = setTimeout(() => controller.abort(), timeoutMs);
  let currentUrl = endpoint;
  try {
    for (let hop = 0; hop <= MAX_REDIRECTS; hop++) {
      const response = await fetchImpl(currentUrl, {
        method: "GET",
        headers,
        signal: controller.signal,
        redirect: "manual",
      });

      const location = response.headers?.get?.("location");
      if (response.status >= 300 && response.status < 400 && location) {
        let next: URL;
        try {
          next = new URL(location, currentUrl);
        } catch {
          return blocked(
            "Invalid redirect location; credential not forwarded.",
          );
        }
        if (next.origin !== origin) {
          return blocked(
            "Refusing a redirect to a different origin; credential was not forwarded.",
          );
        }
        const nextCheck = checkProbeUrl(next.toString(), allowInsecure);
        if (!nextCheck.ok) {
          return blocked(nextCheck.reason ?? STATUS_DETAIL.blocked);
        }
        currentUrl = next.toString();
        continue;
      }

      const latencyMs = Date.now() - started;
      const status = classifyHttpStatus(response.status);
      let models: string[] = [];
      if (status === "ok") {
        try {
          models = extractModelIds(await response.json());
        } catch {
          // Listing is best-effort; a 200 without a parsable list still passes.
        }
      } else {
        // Drain the body so the socket is released back to the pool.
        try {
          await response.text();
        } catch {
          // Body read failures do not change the classification.
        }
      }
      // modelFound is tri-state: true/false only when a non-empty list came
      // back; null means "could not verify" (no parsable list).
      let modelFound: boolean | null = null;
      if (status === "ok" && target.model && models.length > 0) {
        modelFound = models.includes(target.model);
      }
      return {
        status,
        ok: status === "ok",
        httpStatus: response.status,
        detail: STATUS_DETAIL[status],
        latencyMs,
        models,
        modelFound,
        endpoint,
      };
    }
    return blocked("Too many redirects; credential was not forwarded.");
  } catch (err) {
    const latencyMs = Date.now() - started;
    const aborted =
      err instanceof Error &&
      (err.name === "AbortError" || controller.signal.aborted);
    const cause = err instanceof Error ? err.message : String(err);
    return {
      status: "unreachable",
      ok: false,
      httpStatus: null,
      detail: aborted
        ? `Timed out after ${Math.round(timeoutMs / 1000)}s.`
        : `Network error: ${cause}`,
      latencyMs,
      models: [],
      modelFound: null,
      endpoint,
    };
  } finally {
    clearTimeout(timer);
  }
}

/** Convenience: probe a config ModelProfile directly. */
export function probeProfile(profile: ModelProfile): Promise<ProbeResult> {
  return probeProvider(
    {
      apiType: profile.api_type,
      baseUrl: profile.base_url ?? null,
      apiKey: profile.api_key ?? null,
      model: profile.model,
    },
    { allowInsecure: isLoopbackBaseUrl(profile.base_url) },
  );
}
