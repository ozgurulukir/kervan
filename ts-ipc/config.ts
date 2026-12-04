import { randomBytes } from "node:crypto";
import * as fs from "node:fs";
import * as path from "node:path";
import { brandHomeOpt } from "./brand.js";
import { securePrivateFile } from "./security.js";
import { createLogger } from "./logger.js";

const logger = createLogger("config");

export interface ModelProfile {
  model: string;
  api_type: "anthropic" | "openai" | string;
  api_key?: string | null;
  base_url?: string | null;
  context_window?: number;
  auto_compact_threshold_ratio?: number;
  max_retries_per_model?: number;
}

export interface TelegramConfig {
  token: string;
  allowedChatIds: number[];
  /**
   * Sender (numeric Telegram user id) allowlist (#469): non-empty means ONLY
   * these users may drive the daemon in ANY chat — membership is not
   * authorization. Empty keeps the legacy chat-id-only policy, which warns when
   * a group is allowlisted without a sender list.
   */
  allowedUserIds: number[];
  /** Explicit egress proxy URL; null = fall back to standard proxy env vars. */
  proxy: string | null;
  /** Operator chat for mailbox-escalation pushes; null = first allowed chat. */
  escalationChatId: number | null;
}

export interface FeishuConfig {
  appId?: string;
  appSecret?: string;
  allowedChatIds: string[];
  allowedUserIds?: string[];
}

export interface WhatsAppConfig {
  enabled: boolean;
  phoneNumber: string | null;
  allowFrom: string[];
  dmPolicy: "allow" | "ignore";
  groupPolicy: "allow" | "ignore";
  maxQueueSize: number;
  reconnectMaxMs: number;
  sharedSessionId: string;
  mediaEnabled: boolean;
  mediaMaxSizeMb: number;
  proxy: string | null;
}

export interface WebConfig {
  token?: string;
  host?: string;
  port?: number;
}

export interface GatewaysConfig {
  telegram?: TelegramConfig;
  feishu?: FeishuConfig;
  whatsapp?: WhatsAppConfig;
  web?: WebConfig;
}

export interface WakeConfig {
  enabled: boolean;
  max_turns: number;
  max_cost_usd: number;
  max_concurrent: number;
  min_interval_secs: number;
  max_payload_chars: number;
  history_limit: number;
  webhook_bind?: string | null;
}

export interface TeamsConfig {
  turn_limit: number;
  max_cost_per_agent?: number | null;
  agent_timeout_secs: number;
  isolate_worktrees: boolean;
  merge_strategy: "commit" | "squash";
  tool_permissions: "read_only" | "inherit";
  git_author?: {
    name?: string | null;
    email?: string | null;
  };
}

export interface CatalogSearchConfig {
  semantic_weight: number;
  lexical_weight: number;
  rrf_k: number;
  dense_top_k: number;
  lexical_top_k: number;
}

export interface CatalogConfig {
  enabled: boolean;
  reactive: boolean;
  debounce_ms: number;
  // Must be a daemon `ConflictPolicy` serde variant (keep_both/reject/supersede); an
  // unknown value fails the parse and silently resets defaults on the next load.
  conflict_policy: "keep_both" | "reject" | "supersede";
  auto_recompute: boolean;
  search: CatalogSearchConfig;
}

export interface SearchConfig {
  brave_api_key?: string | null;
  brave_timeout_secs: number;
}

export interface ImageConfig {
  api_key?: string | null;
  model: string;
  base_url?: string | null;
  timeout_secs: number;
}

export interface NetworkConfig {
  proxy_url?: string | null;
  api_timeout_secs: number;
  connect_timeout_secs: number;
  max_idle_connections: number;
  idle_timeout_secs: number;
}

export interface MemoryDecayConfig {
  decay_rate: number;
  half_life_days: number;
  archive_threshold: number;
  min_importance: number;
  prompt_char_budget: number;
}

export interface KervanConfig {
  model: string;
  api_type: string;
  api_key?: string | null;
  openai_base_url?: string | null;
  context_window: number;
  auto_compact_threshold_ratio: number;
  max_retries_per_model: number;
  fallback_models: string[];
  max_parallel_tools: number;
  bash_max_timeout_ms: number;
  tool_output_threshold_chars: number;
  project_instructions_max_total_bytes: number;
  project_instructions_max_file_bytes: number;
  mcp_startup_timeout_secs: number;
  mcp_max_restarts: number;
  mcp_deferred_tools: boolean;
  model_profiles: Record<string, ModelProfile>;
  primary_profile?: string | null;
  fallback_profiles: string[];
  teams: TeamsConfig;
  catalog: CatalogConfig;
  wake: WakeConfig;
  gateways: GatewaysConfig;
  telegram?: TelegramConfig;
  feishu?: FeishuConfig;
  whatsapp?: WhatsAppConfig;
  web?: WebConfig;
  search: SearchConfig;
  image: ImageConfig;
  network: NetworkConfig;
  permissions?: Record<string, unknown> | null;
  memory: MemoryDecayConfig;
  extra?: Record<string, unknown>;
  [key: string]: unknown;
}

export const DEFAULT_WHATSAPP_CONFIG: WhatsAppConfig = {
  enabled: false,
  phoneNumber: null,
  allowFrom: [],
  dmPolicy: "allow",
  groupPolicy: "ignore",
  maxQueueSize: 100,
  reconnectMaxMs: 300000,
  sharedSessionId: "whatsapp",
  mediaEnabled: true,
  mediaMaxSizeMb: 50,
  proxy: null,
};

export const DEFAULT_WAKE_CONFIG: WakeConfig = {
  enabled: true,
  max_turns: 30,
  max_cost_usd: 1.0,
  max_concurrent: 2,
  min_interval_secs: 60,
  max_payload_chars: 4000,
  history_limit: 50,
  webhook_bind: null,
};

export const DEFAULT_TEAMS_CONFIG: TeamsConfig = {
  turn_limit: 30,
  max_cost_per_agent: 1.0,
  agent_timeout_secs: 900,
  isolate_worktrees: false,
  merge_strategy: "commit",
  tool_permissions: "read_only",
};

export const DEFAULT_CATALOG_CONFIG: CatalogConfig = {
  enabled: true,
  reactive: true,
  debounce_ms: 300,
  conflict_policy: "keep_both",
  auto_recompute: true,
  search: {
    semantic_weight: 0.6,
    lexical_weight: 0.4,
    rrf_k: 60,
    dense_top_k: 20,
    lexical_top_k: 20,
  },
};

export const DEFAULT_NETWORK_CONFIG: NetworkConfig = {
  proxy_url: null,
  // 300s mirrors the daemon's `network.api_timeout_secs`; smaller silently tightens the cap.
  api_timeout_secs: 300,
  connect_timeout_secs: 10,
  max_idle_connections: 32,
  idle_timeout_secs: 90,
};

export const DEFAULT_SEARCH_CONFIG: SearchConfig = {
  brave_api_key: null,
  brave_timeout_secs: 10,
};

export const DEFAULT_IMAGE_CONFIG: ImageConfig = {
  api_key: null,
  model: "cogview-4-250304",
  base_url: null,
  timeout_secs: 60,
};

export const DEFAULT_MEMORY_CONFIG: MemoryDecayConfig = {
  // 0.99 = 1% daily decay; matches the daemon's DecayConfig default.
  decay_rate: 0.99,
  half_life_days: 14.0,
  archive_threshold: 0.1,
  min_importance: 0.2,
  prompt_char_budget: 6000,
};

export function createDefaultConfig(): KervanConfig {
  return {
    model: "claude-sonnet-4-20250514",
    api_type: "anthropic",
    api_key: null,
    openai_base_url: null,
    context_window: 200_000,
    auto_compact_threshold_ratio: 0.7,
    max_retries_per_model: 2,
    fallback_models: [],
    max_parallel_tools: 8,
    // In lockstep with the daemon's config.rs defaults: a smaller value would clamp
    // builds to 120s and truncate tool output at 10K instead of the documented 200K.
    bash_max_timeout_ms: 600_000,
    tool_output_threshold_chars: 200_000,
    project_instructions_max_total_bytes: 16 * 1024,
    project_instructions_max_file_bytes: 32 * 1024,
    mcp_startup_timeout_secs: 10,
    mcp_max_restarts: 10,
    mcp_deferred_tools: true,
    model_profiles: {},
    primary_profile: null,
    fallback_profiles: [],
    teams: { ...DEFAULT_TEAMS_CONFIG },
    catalog: {
      ...DEFAULT_CATALOG_CONFIG,
      search: { ...DEFAULT_CATALOG_CONFIG.search },
    },
    wake: { ...DEFAULT_WAKE_CONFIG },
    gateways: {},
    telegram: {
      token: "",
      allowedChatIds: [],
      allowedUserIds: [],
      proxy: null,
      escalationChatId: null,
    },
    feishu: {
      allowedChatIds: [],
      allowedUserIds: [],
    },
    whatsapp: { ...DEFAULT_WHATSAPP_CONFIG },
    web: {
      token: "",
      host: "127.0.0.1",
      port: 8080,
    },
    search: { ...DEFAULT_SEARCH_CONFIG },
    image: { ...DEFAULT_IMAGE_CONFIG },
    network: { ...DEFAULT_NETWORK_CONFIG },
    permissions: null,
    memory: { ...DEFAULT_MEMORY_CONFIG },
    extra: {},
  };
}

/** State root — `KERVAN_HOME` (trimmed; blank = unset), else `~/.kervan`, else
 * `null` (#669): the TS half of `brand_home::home_opt()`. */
export function kervanHomeOpt(): string | null {
  return brandHomeOpt();
}

/** Operator's real user home (`user_home_opt()`, #669) — never relocated. */
export { brandUserHomeOpt as kervanUserHomeOpt, expandTilde } from "./brand.js";

const NO_STATE_ROOT_SAVE =
  "No state root: neither KERVAN_HOME nor HOME/USERPROFILE is set, so there is nowhere to save config.json";

export function configPath(customPath?: string): string {
  if (customPath && customPath.trim() !== "") {
    return customPath;
  }
  const envPath = process.env.KERVAN_CONFIG_PATH?.trim();
  if (envPath) return envPath;
  // Empty sentinel (#669): nothing is read, saving refuses, no cwd authority.
  const home = kervanHomeOpt();
  return home ? path.join(home, "config.json") : "";
}

export function normalizeProfiles(cfg: KervanConfig): void {
  if (cfg.model_profiles && Object.keys(cfg.model_profiles).length > 0) {
    return;
  }
  if (!cfg.model || cfg.model.trim() === "") {
    return;
  }

  cfg.model_profiles = {};
  const primaryName = "primary";
  cfg.model_profiles[primaryName] = {
    model: cfg.model,
    api_type: cfg.api_type || "anthropic",
    api_key: cfg.api_key ?? null,
    base_url: cfg.openai_base_url ?? null,
    context_window: cfg.context_window ?? 200_000,
    auto_compact_threshold_ratio: cfg.auto_compact_threshold_ratio ?? 0.7,
    max_retries_per_model: cfg.max_retries_per_model ?? 2,
  };
  cfg.primary_profile = primaryName;

  cfg.fallback_profiles = [];
  if (Array.isArray(cfg.fallback_models)) {
    cfg.fallback_models.forEach((m, i) => {
      const name = `fallback_${i}`;
      cfg.model_profiles[name] = {
        model: m,
        api_type: cfg.api_type || "anthropic",
        api_key: null,
        base_url: cfg.openai_base_url ?? null,
        context_window: cfg.context_window ?? 200_000,
        auto_compact_threshold_ratio: cfg.auto_compact_threshold_ratio ?? 0.7,
        max_retries_per_model: cfg.max_retries_per_model ?? 2,
      };
      cfg.fallback_profiles.push(name);
    });
  }
}

export function syncProfilesToLegacy(cfg: KervanConfig): void {
  if (!cfg.model_profiles || Object.keys(cfg.model_profiles).length === 0) {
    return;
  }
  if (cfg.primary_profile && cfg.model_profiles[cfg.primary_profile]) {
    const primary = cfg.model_profiles[cfg.primary_profile];
    cfg.model = primary.model;
    cfg.api_type = primary.api_type;
    if (primary.context_window !== undefined) {
      cfg.context_window = primary.context_window;
    }
    if (primary.auto_compact_threshold_ratio !== undefined) {
      cfg.auto_compact_threshold_ratio = primary.auto_compact_threshold_ratio;
    }
    if (primary.max_retries_per_model !== undefined) {
      cfg.max_retries_per_model = primary.max_retries_per_model;
    }
  }
  if (Array.isArray(cfg.fallback_profiles)) {
    cfg.fallback_models = cfg.fallback_profiles
      .map((name) => cfg.model_profiles[name]?.model)
      .filter((m): m is string => typeof m === "string" && m.length > 0);
  }
}

/**
 * Safe-integer chat id or null; malformed explicit values are warned about (never silent) and
 * ignored, so escalations target the first allowed chat, matching the unset default.
 */
function safeEscalationChatId(raw: unknown): number | null {
  if (typeof raw === "number" && Number.isSafeInteger(raw)) return raw;
  if (raw !== undefined && raw !== null) {
    logger.warn(
      `telegram.escalationChatId must be a safe integer chat id; ignoring ${String(raw)} (escalations will target the first allowed chat).`,
    );
  }
  return null;
}

export function loadConfig(
  customPath?: string,
  options: { strict?: boolean } = {},
): KervanConfig {
  const filePath = configPath(customPath);

  let raw: Record<string, any> = {};
  if (filePath !== "") securePrivateFile(filePath); // "" = no root (#669)
  if (filePath !== "" && fs.existsSync(filePath)) {
    // A truncated or hand-edited config must not brick every command (#554).
    // Warn with the offending path and fall back to defaults so recovery and
    // missing-key guidance can still run.
    try {
      const content = fs.readFileSync(filePath, "utf-8");
      const parsed = JSON.parse(content);
      raw =
        parsed !== null && typeof parsed === "object" && !Array.isArray(parsed)
          ? parsed
          : {};
      if (raw !== parsed) {
        if (options.strict) {
          throw new Error(`Config at ${filePath} is not a JSON object`);
        }
        logger.warn(
          `Config at ${filePath} is not a JSON object; ignoring it and using defaults.`,
        );
      }
    } catch (err) {
      // Onboard's overwrite guard needs to know the file is corrupt; every
      // other caller prefers resilience over a hard failure (#554).
      if (options.strict) throw err;
      // A SyntaxError message quotes the offending input, which for this
      // file is where the plaintext api_key lives. Report the class only.
      const reason =
        err instanceof SyntaxError
          ? "invalid JSON syntax"
          : err instanceof Error
            ? err.message
            : String(err);
      logger.warn(
        `Failed to read config at ${filePath}; using defaults: ${reason}`,
      );
      raw = {};
    }
  }

  const base = createDefaultConfig();
  const cfg: KervanConfig = {
    ...base,
    ...raw,
    teams: { ...base.teams, ...(raw.teams ?? {}) },
    catalog: {
      ...base.catalog,
      ...(raw.catalog ?? {}),
      search: { ...base.catalog.search, ...(raw.catalog?.search ?? {}) },
    },
    wake: { ...base.wake, ...(raw.wake ?? {}) },
    search: { ...base.search, ...(raw.search ?? {}) },
    image: { ...base.image, ...(raw.image ?? {}) },
    network: { ...base.network, ...(raw.network ?? {}) },
    memory: { ...base.memory, ...(raw.memory ?? {}) },
    model_profiles: raw.model_profiles ? { ...raw.model_profiles } : {},
    fallback_profiles: Array.isArray(raw.fallback_profiles)
      ? [...raw.fallback_profiles]
      : [],
    fallback_models: Array.isArray(raw.fallback_models)
      ? [...raw.fallback_models]
      : [],
  };

  const tg =
    raw.telegram ?? raw.gateways?.telegram ?? raw.extra?.telegram ?? {};
  cfg.telegram = {
    token:
      typeof tg.token === "string"
        ? tg.token
        : (process.env.TELEGRAM_BOT_TOKEN ?? ""),
    allowedUserIds: Array.isArray(tg.allowedUserIds)
      ? (tg.allowedUserIds as unknown[]).filter(
          (n): n is number => typeof n === "number",
        )
      : [],
    allowedChatIds: Array.isArray(tg.allowedChatIds)
      ? tg.allowedChatIds.filter(
          (id: unknown): id is number =>
            typeof id === "number" && Number.isSafeInteger(id),
        )
      : [],
    proxy:
      typeof tg.proxy === "string" && tg.proxy.length > 0 ? tg.proxy : null,
    escalationChatId: safeEscalationChatId(tg.escalationChatId),
  };

  const feishu = raw.feishu ?? raw.gateways?.feishu ?? raw.extra?.feishu ?? {};
  cfg.feishu = {
    appId: typeof feishu.appId === "string" ? feishu.appId : undefined,
    appSecret:
      typeof feishu.appSecret === "string" ? feishu.appSecret : undefined,
    allowedChatIds: Array.isArray(feishu.allowedChatIds)
      ? feishu.allowedChatIds.filter(
          (id: unknown): id is string =>
            typeof id === "string" && id.length > 0,
        )
      : [],
    allowedUserIds: Array.isArray(feishu.allowedUserIds)
      ? feishu.allowedUserIds.filter(
          (id: unknown): id is string =>
            typeof id === "string" && id.length > 0,
        )
      : [],
  };

  const wa =
    raw.whatsapp ?? raw.gateways?.whatsapp ?? raw.extra?.whatsapp ?? {};
  cfg.whatsapp = {
    enabled:
      typeof wa.enabled === "boolean"
        ? wa.enabled
        : DEFAULT_WHATSAPP_CONFIG.enabled,
    phoneNumber:
      typeof wa.phoneNumber === "string"
        ? wa.phoneNumber
        : DEFAULT_WHATSAPP_CONFIG.phoneNumber,
    allowFrom: Array.isArray(wa.allowFrom)
      ? wa.allowFrom
      : DEFAULT_WHATSAPP_CONFIG.allowFrom,
    dmPolicy:
      wa.dmPolicy === "allow" || wa.dmPolicy === "ignore"
        ? wa.dmPolicy
        : DEFAULT_WHATSAPP_CONFIG.dmPolicy,
    groupPolicy:
      wa.groupPolicy === "allow" || wa.groupPolicy === "ignore"
        ? wa.groupPolicy
        : DEFAULT_WHATSAPP_CONFIG.groupPolicy,
    maxQueueSize:
      typeof wa.maxQueueSize === "number" && wa.maxQueueSize > 0
        ? wa.maxQueueSize
        : DEFAULT_WHATSAPP_CONFIG.maxQueueSize,
    reconnectMaxMs:
      typeof wa.reconnectMaxMs === "number" && wa.reconnectMaxMs > 0
        ? wa.reconnectMaxMs
        : DEFAULT_WHATSAPP_CONFIG.reconnectMaxMs,
    sharedSessionId:
      typeof wa.sharedSessionId === "string" && wa.sharedSessionId.length > 0
        ? wa.sharedSessionId
        : DEFAULT_WHATSAPP_CONFIG.sharedSessionId,
    mediaEnabled:
      typeof wa.mediaEnabled === "boolean"
        ? wa.mediaEnabled
        : DEFAULT_WHATSAPP_CONFIG.mediaEnabled,
    mediaMaxSizeMb:
      typeof wa.mediaMaxSizeMb === "number" && wa.mediaMaxSizeMb > 0
        ? wa.mediaMaxSizeMb
        : DEFAULT_WHATSAPP_CONFIG.mediaMaxSizeMb,
    proxy:
      typeof wa.proxy === "string" && wa.proxy.length > 0
        ? wa.proxy
        : DEFAULT_WHATSAPP_CONFIG.proxy,
  };

  const web = raw.web ?? raw.gateways?.web ?? raw.extra?.web ?? {};
  cfg.web = {
    token:
      typeof web.token === "string"
        ? web.token
        : (process.env.KERVAN_WEB_TOKEN ?? ""),
    host:
      typeof web.host === "string"
        ? web.host
        : (process.env.KERVAN_WEB_HOST ?? "127.0.0.1"),
    port: typeof web.port === "number" ? web.port : 8080,
  };

  cfg.gateways = {
    telegram: cfg.telegram,
    feishu: cfg.feishu,
    whatsapp: cfg.whatsapp,
    web: cfg.web,
  };

  normalizeProfiles(cfg);
  syncProfilesToLegacy(cfg);

  return cfg;
}

/**
 * Create a persistent Web UI token when `kervan init` finds none (#864).
 *
 * An unset token made `kervan-web` generate an ephemeral in-memory token and
 * redact it from the URL it prints, so first-run onboarding required editing
 * config by hand. The token is 16 random bytes (32 hex chars) and is written
 * through `saveConfig`, which already applies the owner-only mode.
 *
 * Returns `true` when a token was generated; never prints or returns it.
 */
export function ensureWebToken(config: KervanConfig): boolean {
  const current = config.web?.token;
  if (typeof current === "string" && current.trim() !== "") return false;
  const token = randomBytes(16).toString("hex");
  config.web = { ...(config.web ?? {}), token };
  // Keep the legacy mirror coherent for readers that still look there.
  config.gateways = {
    ...(config.gateways ?? {}),
    web: { ...(config.gateways?.web ?? {}), token },
  };
  return true;
}

export function saveConfig(config: KervanConfig, customPath?: string): void {
  const filePath = configPath(customPath);
  // Refuse rather than write `./<tmp>.json` into the process cwd (#669).
  if (!filePath) throw new Error(NO_STATE_ROOT_SAVE);
  const dir = path.dirname(filePath);
  fs.mkdirSync(dir, { recursive: true });
  if (process.platform !== "win32") {
    try {
      fs.chmodSync(dir, 0o700);
    } catch {}
  }

  const tmp = `${filePath}.${process.pid}.${Date.now()}.${Math.random().toString(36).slice(2)}.tmp`;
  const json = JSON.stringify(config, null, 2);
  try {
    fs.writeFileSync(tmp, json, {
      encoding: "utf-8",
      mode: process.platform !== "win32" ? 0o600 : undefined,
    });
    if (process.platform !== "win32") {
      try {
        fs.chmodSync(tmp, 0o600);
      } catch {}
    }
    fs.renameSync(tmp, filePath);
    securePrivateFile(filePath);
  } catch (err) {
    try {
      if (fs.existsSync(tmp)) {
        fs.unlinkSync(tmp);
      }
    } catch {}
    throw err;
  }
}

export function resolveApiKey(
  config: KervanConfig,
  profileName?: string,
): string | null {
  const targetProfile =
    profileName ??
    config.primary_profile ??
    Object.keys(config.model_profiles ?? {})[0];

  const profile = targetProfile
    ? config.model_profiles?.[targetProfile]
    : undefined;

  // 1. Check profile.api_key
  if (
    profile?.api_key &&
    typeof profile.api_key === "string" &&
    profile.api_key.trim() !== ""
  ) {
    return profile.api_key.trim();
  }

  // 2. Check top-level config.api_key (legacy fallback)
  if (
    config.api_key &&
    typeof config.api_key === "string" &&
    config.api_key.trim() !== ""
  ) {
    return config.api_key.trim();
  }

  // 3. Check environment variables by api_type
  const apiType = (
    profile?.api_type ||
    config.api_type ||
    "anthropic"
  ).toLowerCase();
  if (apiType === "openai") {
    if (
      process.env.OPENAI_API_KEY &&
      process.env.OPENAI_API_KEY.trim() !== ""
    ) {
      return process.env.OPENAI_API_KEY.trim();
    }
  } else if (
    process.env.ANTHROPIC_API_KEY &&
    process.env.ANTHROPIC_API_KEY.trim() !== ""
  ) {
    return process.env.ANTHROPIC_API_KEY.trim();
  }

  // Cross-provider fallback
  if (
    process.env.ANTHROPIC_API_KEY &&
    process.env.ANTHROPIC_API_KEY.trim() !== ""
  ) {
    return process.env.ANTHROPIC_API_KEY.trim();
  }
  if (process.env.OPENAI_API_KEY && process.env.OPENAI_API_KEY.trim() !== "") {
    return process.env.OPENAI_API_KEY.trim();
  }

  return null;
}
