/**
 * Per-method parameter schemas for the browser→daemon `rpc` passthrough
 * (#468 finding 5). The passthrough used to forward client params
 * untouched — unlike the adjacent mailbox action, which rebuilds its
 * params key-by-key — so one forged call could smuggle extra keys into any
 * allowlisted daemon method. Params are now rebuilt against a per-method
 * schema: unknown keys are dropped, required string params are enforced,
 * optional params are type-checked and clamped, and anything malformed is
 * rejected at the gateway instead of reaching the daemon.
 *
 * Schemas mirror `ts-ipc/protocol/payloads.ts` for exactly the methods in
 * rpcAllowlist.ts. A new allowlisted method MUST add its schema here —
 * `requireRpcSchema` fails closed for methods without one. Deliberate
 * omissions: cronAdd's optional `cwd` (the browser never sends it; dropping
 * it keeps a forged schedule pinned to the session's own directory).
 */

type ParamSpec =
  | { kind: "string" }
  | { kind: "string?" }
  | { kind: "stringOrNull" }
  | { kind: "number?"; min?: number; max?: number };

/** `null` = unit-variant RPC (no params): forward undefined, drop extras. */
const RPC_PARAM_SCHEMAS: Readonly<
  Record<string, Readonly<Record<string, ParamSpec>> | null>
> = {
  // Session / tab plumbing
  "session.tokens": null,
  talkTail: { count: { kind: "number?", min: 1, max: 1000 } },
  searchHistory: {
    query: { kind: "string" },
    max_results: { kind: "number?", min: 1, max: 100 },
  },
  projectsList: null,
  projectsNew: { cwd: { kind: "string" }, description: { kind: "string?" } },
  // Model panel
  "config.model": null,
  switchModel: { model: { kind: "string" } },
  // Tools / specs
  toolHealth: null,
  specList: null,
  specNew: {
    feature_name: { kind: "string" },
    workflow: { kind: "string?" },
    spec_type: { kind: "string?" },
  },
  specShow: { feature_name: { kind: "string" } },
  specStatus: { feature_name: { kind: "string" } },
  specRun: {
    feature_name: { kind: "string" },
    task_id: { kind: "stringOrNull" },
  },
  specEdit: { feature_name: { kind: "string" }, phase: { kind: "string" } },
  // Git / memory
  gitCommit: { message: { kind: "string" } },
  memoryList: null,
  memoryAdd: { content: { kind: "string" }, category: { kind: "string?" } },
  memoryDelete: { id: { kind: "string" } },
  // Cron panel (see module comment for the omitted `cwd`)
  cronList: null,
  cronAdd: {
    name: { kind: "string" },
    schedule: { kind: "string" },
    prompt: { kind: "string" },
  },
  cronToggle: { id: { kind: "string" } },
  cronRemove: { id: { kind: "string" } },
  // MCP panel
  listMcpServers: null,
  mcpRefresh: { server: { kind: "string?" } },
  // Tasks panel
  taskList: null,
  taskCreate: { description: { kind: "string" }, prompt: { kind: "string" } },
  taskStop: { task_id: { kind: "string" } },
  // Graph & DAG panel
  teamList: null,
  catalogWhy: {
    urn_or_path: { kind: "string" },
    at: { kind: "stringOrNull" },
  },
  catalogHistory: {
    urn_or_path: { kind: "string" },
    at: { kind: "stringOrNull" },
    limit: { kind: "number?", min: 1, max: 1000 },
  },
};

export interface RpcParamsOk {
  ok: true;
  /** Rebuilt params; undefined when the method takes no params. */
  params?: Record<string, unknown>;
}
export interface RpcParamsErr {
  ok: false;
  error: string;
}

function isPlainObject(v: unknown): v is Record<string, unknown> {
  return typeof v === "object" && v !== null && !Array.isArray(v);
}

function nonEmptyString(v: unknown): v is string {
  return typeof v === "string" && v.trim().length > 0;
}

/**
 * Rebuild the params object key-by-key from an untrusted payload.
 * Unknown keys on the incoming object are silently dropped (the mailbox
 * builder's pattern); required params must be present and well-typed,
 * optional params must be well-typed when present, numbers are clamped
 * to their schema range.
 */
export function sanitizeRpcParams(
  method: string,
  raw: unknown,
): RpcParamsOk | RpcParamsErr {
  const schema = RPC_PARAM_SCHEMAS[method];
  if (schema === undefined) {
    // Unreachable behind the rpc allowlist — fail closed, never forward.
    return { ok: false, error: `No param schema for rpc method: ${method}` };
  }
  if (schema === null) {
    // Unit-variant RPC: sending {} would fail daemon deserialization —
    // forward undefined and drop whatever the client attached.
    return { ok: true };
  }
  if (!isPlainObject(raw)) {
    return { ok: false, error: `${method} requires an object params` };
  }
  const out: Record<string, unknown> = {};
  for (const [key, spec] of Object.entries(schema)) {
    const v = raw[key];
    if (v === undefined) continue;
    if (spec.kind === "number?") {
      if (typeof v !== "number" || !Number.isFinite(v)) {
        return { ok: false, error: `${method}: '${key}' must be a number` };
      }
      out[key] =
        spec.max !== undefined
          ? Math.min(spec.max, Math.max(spec.min ?? 1, Math.floor(v)))
          : v;
      continue;
    }
    if (spec.kind === "stringOrNull") {
      if (v === null) {
        out[key] = null;
        continue;
      }
      if (!nonEmptyString(v)) {
        return {
          ok: false,
          error: `${method}: '${key}' must be a string or null`,
        };
      }
      out[key] = v;
      continue;
    }
    if (!nonEmptyString(v)) {
      return { ok: false, error: `${method}: '${key}' must be a string` };
    }
    out[key] = v;
  }
  for (const [key, spec] of Object.entries(schema)) {
    if (spec.kind === "string" && !(key in out)) {
      return { ok: false, error: `${method}: '${key}' is required` };
    }
  }
  return { ok: true, params: out };
}
