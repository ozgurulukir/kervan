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
  unreachable: "Could not reach the endpoint.",
};

/**
 * Probe a provider profile with a free authenticated metadata call.
 * Never throws — network failures are reported in ProbeResult.status.
 */
export async function probeProvider(
  target: ProbeTarget,
  opts?: {
    fetchImpl?: typeof fetch;
    timeoutMs?: number;
  },
): Promise<ProbeResult> {
  const fetchImpl = opts?.fetchImpl ?? fetch;
  const timeoutMs = opts?.timeoutMs ?? PROBE_TIMEOUT_MS;
  const endpoint = buildModelsEndpoint(target.apiType, target.baseUrl);
  const isAnthropic = target.apiType.toLowerCase() !== "openai";
  const started = Date.now();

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
  try {
    const response = await fetchImpl(endpoint, {
      method: "GET",
      headers,
      signal: controller.signal,
    });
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
  }
}

/** Convenience: probe a config ModelProfile directly. */
export function probeProfile(profile: ModelProfile): Promise<ProbeResult> {
  return probeProvider({
    apiType: profile.api_type,
    baseUrl: profile.base_url ?? null,
    apiKey: profile.api_key ?? null,
    model: profile.model,
  });
}
