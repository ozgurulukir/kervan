/**
 * One-shot `kervan init`: frictionless LLM provider onboarding.
 *
 * Design mirrors what established coding agents converged on: a short
 * interactive wizard (provider preset → base URL → model → hidden key entry),
 * a free verification call before anything is saved, env-var auto-detection,
 * and an atomic 0600 write through the shared config SDK. Non-interactive
 * flags make the same flow scriptable (CI / dotfiles).
 */
import * as fs from "node:fs";
import * as readline from "node:readline";
import {
  configPath,
  createDefaultConfig,
  loadConfig,
  resolveApiKey,
  saveConfig,
  syncProfilesToLegacy,
  type KervanConfig,
} from "./config.js";
import { isFlagLike, parsePositiveInt, splitFlagEq } from "./cli/flagParser.js";
import { ensureWebToken } from "./webToken.js";
import { maskSecret } from "./mask.js";
import {
  isLoopbackBaseUrl,
  probeProvider,
  type ProbeResult,
} from "./providerProbe.js";
import {
  BOLD,
  DIM,
  FG_CYAN,
  FG_GREEN,
  FG_RED,
  FG_YELLOW,
  RESET,
} from "./colors.js";
/** One-line warning emitted whenever the credential is taken from argv (#466). */
export const API_KEY_FLAG_WARNING =
  "Warning: --api-key exposes your key in the process list (world-readable on Linux) and shell history. Prefer an environment variable or stdin.";

// ── Provider presets ────────────────────────────────────────────────

export interface ProviderPreset {
  id: string;
  label: string;
  apiType: "anthropic" | "openai";
  /** null = protocol default (no base_url written to the profile). */
  defaultBaseUrl: string | null;
  defaultModel: string;
  contextWindow: number;
  keyRequired: boolean;
  keyEnvVar?: string;
  keyUrl?: string;
}

export const PROVIDER_PRESETS: ProviderPreset[] = [
  {
    id: "anthropic",
    label: "Anthropic (Claude)",
    apiType: "anthropic",
    defaultBaseUrl: null,
    defaultModel: "claude-sonnet-4-20250514",
    contextWindow: 200_000,
    keyRequired: true,
    keyEnvVar: "ANTHROPIC_API_KEY",
    keyUrl: "https://console.anthropic.com/settings/keys",
  },
  {
    id: "openai",
    label: "OpenAI",
    apiType: "openai",
    defaultBaseUrl: null,
    defaultModel: "gpt-4o",
    contextWindow: 128_000,
    keyRequired: true,
    keyEnvVar: "OPENAI_API_KEY",
    keyUrl: "https://platform.openai.com/api-keys",
  },
  {
    id: "openrouter",
    label: "OpenRouter (multi-provider gateway)",
    apiType: "openai",
    defaultBaseUrl: "https://openrouter.ai/api/v1",
    defaultModel: "anthropic/claude-sonnet-4.5",
    contextWindow: 200_000,
    keyRequired: true,
    keyEnvVar: "OPENROUTER_API_KEY",
    keyUrl: "https://openrouter.ai/settings/keys",
  },
  {
    id: "glm",
    label: "Zhipu GLM (bigmodel.cn, Anthropic-compatible)",
    apiType: "anthropic",
    defaultBaseUrl: "https://open.bigmodel.cn/api/anthropic",
    defaultModel: "glm-5.2",
    contextWindow: 1_000_000,
    keyRequired: true,
    keyUrl: "https://open.bigmodel.cn/usercenter/apikeys",
  },
  {
    id: "deepseek",
    label: "DeepSeek",
    apiType: "openai",
    defaultBaseUrl: "https://api.deepseek.com",
    defaultModel: "deepseek-chat",
    contextWindow: 64_000,
    keyRequired: true,
    keyEnvVar: "DEEPSEEK_API_KEY",
    keyUrl: "https://platform.deepseek.com/api_keys",
  },
  {
    id: "opencode-go",
    // Label per issue #319's proposed preset entry.
    label: "OpenCode Go (subscription gateway, OpenAI-compatible)",
    apiType: "openai",
    defaultBaseUrl: "https://opencode.ai/inference/go/openai/v1",
    // Issue #319 pins the prefill to glm-5.3-flash; the gateway's own
    // `GET /models` reports `limit.context: 1_000_000` for that model id.
    defaultModel: "glm-5.3-flash",
    contextWindow: 1_000_000,
    keyRequired: true,
    keyEnvVar: "OPENCODE_API_KEY",
    // /auth redirects to the console sign-in where keys are issued — the
    // equivalent of the other presets' key pages, unlike the marketing root.
    keyUrl: "https://opencode.ai/auth",
  },
  {
    id: "ollama",
    label: "Ollama (local, no API key)",
    apiType: "openai",
    defaultBaseUrl: "http://localhost:11434",
    defaultModel: "llama3.1",
    contextWindow: 128_000,
    keyRequired: false,
  },
  {
    id: "custom-openai",
    label: "Custom OpenAI-compatible endpoint",
    apiType: "openai",
    defaultBaseUrl: "",
    defaultModel: "",
    contextWindow: 128_000,
    keyRequired: true,
  },
  {
    id: "custom-anthropic",
    label: "Custom Anthropic-compatible endpoint",
    apiType: "anthropic",
    defaultBaseUrl: "",
    defaultModel: "",
    contextWindow: 200_000,
    keyRequired: true,
  },
];

export function findPreset(id: string): ProviderPreset | undefined {
  return PROVIDER_PRESETS.find((p) => p.id === id.toLowerCase());
}

/**
 * The numbered provider menu the interactive wizard paints, one line per
 * preset. Exported so tests can assert that a preset is both numbered inside
 * the accepted `[1-N]` range and visible by label.
 */
export function providerMenuLines(): string[] {
  return PROVIDER_PRESETS.map(
    (p, i) => `  ${FG_CYAN}${i + 1}${RESET}  ${p.label}`,
  );
}

// ── Options parsing & resolution ────────────────────────────────────

export interface OnboardOptions {
  presetId?: string;
  profileName?: string;
  apiType?: string;
  baseUrl?: string;
  model?: string;
  apiKey?: string;
  contextWindow?: number;
  noProbe: boolean;
  strictProbe: boolean;
  /** Explicit opt-in for plaintext loopback / private probe targets. */
  allowInsecure: boolean;
  force: boolean;
  help: boolean;
}

/** Parse `kervan init` flags. Returns { error } on unknown/invalid flags. */
export function parseOnboardArgs(args: string[]): {
  options: OnboardOptions;
  error?: string;
} {
  const options: OnboardOptions = {
    noProbe: false,
    strictProbe: false,
    allowInsecure: false,
    force: false,
    help: false,
  };
  const valueFlags = new Set([
    "--preset",
    "--profile",
    "--api-type",
    "--base-url",
    "--model",
    "--api-key",
    "--context-window",
  ]);
  for (let i = 0; i < args.length; i++) {
    const [flag, inline] = splitFlagEq(args[i]);
    const wantsValue = valueFlags.has(flag);
    if (!wantsValue && inline !== undefined) {
      return { options, error: `Unknown or incomplete flag: ${args[i]}` };
    }
    const value = wantsValue ? (inline ?? args[++i]) : undefined;
    if (wantsValue && (!value || isFlagLike(value))) {
      return { options, error: `Missing value for ${flag}` };
    }
    switch (flag) {
      case "-h":
      case "--help":
        options.help = true;
        break;
      case "-f":
      case "--force":
        options.force = true;
        break;
      case "--no-probe":
        options.noProbe = true;
        break;
      case "--strict-probe":
        options.strictProbe = true;
        break;
      case "--allow-insecure":
        options.allowInsecure = true;
        break;
      case "--preset":
        options.presetId = value;
        break;
      case "--profile":
        options.profileName = value;
        break;
      case "--api-type": {
        const t = value?.toLowerCase();
        if (t !== "anthropic" && t !== "openai") {
          return {
            options,
            error: `--api-type must be anthropic or openai (got: ${value})`,
          };
        }
        options.apiType = t;
        break;
      }
      case "--base-url":
        options.baseUrl = value;
        break;
      case "--model":
        options.model = value;
        break;
      case "--api-key":
        options.apiKey = value;
        break;
      case "--context-window": {
        const n = parsePositiveInt(value ?? "");
        if (n === null) {
          return {
            options,
            error: `--context-window must be a positive integer (got: ${value})`,
          };
        }
        options.contextWindow = n;
        break;
      }
      default:
        return { options, error: `Unknown or incomplete flag: ${args[i]}` };
    }
  }
  return { options };
}

/** Fully-resolved onboarding inputs: explicit flags win over preset defaults. */
export interface ResolvedOnboardInputs {
  preset: ProviderPreset | null;
  apiType: string;
  baseUrl: string | null;
  model: string;
  apiKey: string;
  contextWindow: number;
  profileName: string;
}

export function resolveOnboardOptions(
  options: OnboardOptions,
): ResolvedOnboardInputs {
  const preset = options.presetId
    ? (findPreset(options.presetId) ?? null)
    : null;
  const apiType = options.apiType ?? preset?.apiType ?? "anthropic";
  const explicitBaseUrl = options.baseUrl?.trim() ?? "";
  const baseUrl =
    explicitBaseUrl !== "" ? explicitBaseUrl : (preset?.defaultBaseUrl ?? "");
  const model = options.model?.trim() || preset?.defaultModel || "";
  const apiKey = options.apiKey ?? "";
  const contextWindow =
    options.contextWindow ?? preset?.contextWindow ?? 200_000;
  const profileName = options.profileName?.trim() || preset?.id || "primary";
  return {
    preset,
    apiType,
    baseUrl: baseUrl === "" ? null : baseUrl,
    model,
    apiKey,
    contextWindow,
    profileName,
  };
}

/** True when the resolved inputs are enough to run without any prompts. */
export function isNonInteractiveReady(inputs: ResolvedOnboardInputs): boolean {
  const keyOk =
    inputs.apiKey !== "" ||
    (inputs.preset ? !inputs.preset.keyRequired : false);
  return inputs.model !== "" && keyOk;
}

// ── Config application ──────────────────────────────────────────────

export interface ProfileDraft {
  profileName: string;
  apiType: string;
  baseUrl: string | null;
  model: string;
  apiKey: string | null;
  contextWindow: number;
}

/**
 * Write the draft profile into the config and (optionally) promote it to
 * primary. Legacy mirror fields (model / api_type / context_window) are
 * kept in sync via syncProfilesToLegacy, matching the Rust loader.
 */
export function applyProfileToConfig(
  cfg: KervanConfig,
  draft: ProfileDraft,
  setPrimary: boolean,
): void {
  if (!cfg.model_profiles || typeof cfg.model_profiles !== "object") {
    cfg.model_profiles = {};
  }
  cfg.model_profiles[draft.profileName] = {
    model: draft.model,
    api_type: draft.apiType,
    api_key:
      draft.apiKey && draft.apiKey.trim() !== "" ? draft.apiKey.trim() : null,
    base_url:
      draft.baseUrl && draft.baseUrl.trim() !== ""
        ? draft.baseUrl.trim()
        : null,
    context_window: draft.contextWindow,
  };
  if (setPrimary) {
    cfg.primary_profile = draft.profileName;
    syncProfilesToLegacy(cfg);
  }
}

/**
 * Read a named preset env var (e.g. OPENROUTER_API_KEY) from the
 * environment. Returns the trimmed value or null — never logs or echoes
 * the value.
 */
export function detectEnvKeyByName(name?: string): string | null {
  if (!name) return null;
  const value = process.env[name];
  if (value && value.trim() !== "") return value.trim();
  return null;
}

/**
 * Auto-detect an API key from the environment for the given protocol.
 * Returns the trimmed key or null — never logs or echoes the value.
 */
export function detectEnvKey(apiType: string): string | null {
  return detectEnvKeyByName(
    apiType.toLowerCase() === "openai" ? "OPENAI_API_KEY" : "ANTHROPIC_API_KEY",
  );
}

/** Masked display form via the shared mask (#465). */
export function maskKeyDisplay(key: string | null | undefined): string {
  const k = key?.trim();
  return k ? maskSecret(k) : "(none)";
}

// ── Interactive prompts ─────────────────────────────────────────────

export interface PromptIo {
  input: NodeJS.ReadableStream;
  output: NodeJS.WritableStream;
}

/**
 * Prompt with a bracketed-default hint. An empty Enter accepts the shown
 * default — the hint would be a lie otherwise. I/O is injectable so
 * hermetic tests can drive the prompt.
 */
export class OnboardEofError extends Error {
  constructor(message = "Input closed (EOF) while waiting for an answer") {
    super(message);
    this.name = "OnboardEofError";
  }
}

export function question(
  prompt: string,
  fallback: string,
  io: PromptIo = { input: process.stdin, output: process.stdout },
): Promise<string> {
  const rl = readline.createInterface({ input: io.input, output: io.output });
  const suffix = fallback !== "" ? ` ${DIM}[${fallback}]${RESET}` : "";
  return new Promise((resolve, reject) => {
    // EOF before an answer: the readline question callback never fires, so
    // reject on stream end instead — a re-prompt loop over dead stdin would
    // otherwise hang forever rather than fail loudly (#1311 review N2). An
    // already-ended stream never re-emits `end`/`close` to a fresh
    // interface, so check synchronously first. The `settled` flag keeps the
    // normal close-after-answer from rejecting.
    const input = io.input as NodeJS.ReadableStream & {
      readableEnded?: boolean;
      destroyed?: boolean;
    };
    if (input.readableEnded || input.destroyed) {
      rl.close();
      reject(new OnboardEofError());
      return;
    }
    let settled = false;
    const cleanup = () => {
      io.input.removeListener("end", onEof);
      rl.removeListener("close", onEof);
    };
    const onEof = () => {
      if (!settled) {
        settled = true;
        cleanup();
        rl.close();
        reject(new OnboardEofError());
      }
    };
    io.input.once("end", onEof);
    rl.once("close", onEof);
    rl.question(`${prompt}${suffix}: `, (answer) => {
      settled = true;
      cleanup();
      rl.close();
      const trimmed = answer.trim();
      resolve(trimmed === "" ? fallback : trimmed);
    });
  });
}

/**
 * Ask for a strictly positive context window (#1308), re-prompting until the
 * answer parses via the shared `parsePositiveInt` (digits only \u2014 no `1e6`,
 * `100.0`, or `+5`). An empty Enter accepts the bracketed default, which
 * `question` returns in place of the typed answer.
 */
export async function promptContextWindow(
  fallback: number,
  io?: PromptIo,
): Promise<number> {
  for (;;) {
    const answer = await question(
      `Context window (tokens)`,
      String(fallback),
      io,
    );
    const n = parsePositiveInt(answer);
    if (n !== null) return n;
    console.log(
      `  ${FG_YELLOW}Context window must be a positive integer (got: ${answer}).${RESET}`,
    );
  }
}

/** Prompt for a secret with echo disabled (raw-mode keypress capture). */
function hiddenQuestion(prompt: string): Promise<string> {
  return new Promise((resolve) => {
    const stdin = process.stdin;
    process.stdout.write(`${prompt}: `);
    if (!stdin.isTTY) {
      // Non-TTY fallback: read one line with echo (cannot be avoided).
      const rl = readline.createInterface({ input: stdin });
      rl.once("line", (line) => {
        rl.close();
        resolve(line.trim());
      });
      return;
    }
    const wasRaw = stdin.isRaw;
    stdin.setRawMode(true);
    stdin.resume();
    let input = "";
    const onKeypress = (
      _: unknown,
      key: { name?: string; sequence?: string; ctrl?: boolean },
    ) => {
      if (key?.ctrl && key.name === "c") {
        cleanup();
        process.stdout.write("\n");
        process.exit(130);
      } else if (key?.name === "return" || key?.name === "enter") {
        cleanup();
        process.stdout.write("\n");
        resolve(input);
      } else if (key?.name === "backspace") {
        input = input.slice(0, -1);
      } else if (
        key?.sequence &&
        key.sequence.length === 1 &&
        key.sequence >= " "
      ) {
        input += key.sequence;
      }
    };
    function cleanup(): void {
      stdin.setRawMode(wasRaw);
      stdin.pause();
      stdin.removeListener("keypress", onKeypress);
    }
    readline.emitKeypressEvents(stdin);
    stdin.on("keypress", onKeypress);
  });
}

async function confirm(prompt: string, fallbackYes: boolean): Promise<boolean> {
  const hint = fallbackYes ? "[Y/n]" : "[y/N]";
  for (;;) {
    const answer = (await question(`${prompt} ${hint}`, "")).toLowerCase();
    if (answer === "") return fallbackYes;
    if (answer === "y" || answer === "yes") return true;
    if (answer === "n" || answer === "no") return false;
  }
}

// ── Output helpers ──────────────────────────────────────────────────

function printInitHelp(): void {
  console.log(
    `\n${BOLD}kervan init${RESET} — Interactive LLM provider setup\n\n${BOLD}USAGE:${RESET} kervan init [FLAGS]\n\nPick a provider preset, enter your API key (hidden input), verify the\nkey with a free metadata call, and write the config atomically.\n\n${BOLD}FLAGS:${RESET}\n  --preset <id>         anthropic | openai | openrouter | glm | deepseek | opencode-go | ollama | custom-openai | custom-anthropic\n  --profile <name>      Profile name to create or update\n  --api-type <type>     Protocol: anthropic | openai\n  --base-url <url>      Custom base URL (empty = protocol default)\n  --model <model>       Model id\n  --api-key <key>       API key (visible to other local users — prefer env/stdin)\n  --context-window <n>  Context window in tokens\n  --no-probe            Skip the key verification call\n  --strict-probe        Abort without saving when verification fails\n  --allow-insecure      Allow plaintext loopback / private probe targets\n  -h, --help            Show this help\n`,
  );
}

function probeLine(result: ProbeResult, model: string): string {
  const mark = result.ok ? `${FG_GREEN}✓${RESET}` : `${FG_RED}✗${RESET}`;
  const modelNote =
    result.modelFound === false
      ? ` ${FG_YELLOW}(note: model "${model}" not in provider list)${RESET}`
      : "";
  return `${mark} Probe ${result.endpoint} → ${result.status} (${result.latencyMs}ms) — ${result.detail}${modelNote}`;
}

// ── Orchestration ───────────────────────────────────────────────────

function printCurrentSetup(cfg: KervanConfig): void {
  const primary = cfg.primary_profile ?? "primary";
  const profile = cfg.model_profiles?.[primary];
  const key = resolveApiKey(cfg);
  if (profile && key) {
    console.log(
      `  Current provider: ${FG_CYAN}${primary}${RESET} ${DIM}(${profile.model}, key: ${maskKeyDisplay(key)})${RESET}`,
    );
  } else {
    console.log(
      `  ${FG_YELLOW}No provider configured yet — queries will fail until one is set up.${RESET}`,
    );
  }
}

async function saveAndSummarize(
  cfg: KervanConfig,
  draft: ProfileDraft,
  setPrimary: boolean,
  isFreshConfig = false,
): Promise<number> {
  applyProfileToConfig(cfg, draft, setPrimary);
  if (isFreshConfig && cfg.trust_gate === undefined) {
    cfg.trust_gate = { enabled: true };
  }
  const generatedWebToken = ensureWebToken(cfg);
  saveConfig(cfg);
  console.log(
    `\n${FG_GREEN}${BOLD}✓ Profile "${draft.profileName}" saved${RESET} ${DIM}(${configPath()})${RESET}`,
  );
  if (generatedWebToken) {
    // Never print the token itself: a terminal scrollback or CI log would
    // become a credential leak. Point at the file the existing 0600 writer
    // protects instead.
    console.log(
      `  ${DIM}Web UI token generated and stored in ${configPath()} (not shown).${RESET}`,
    );
  }
  console.log(
    `\n${BOLD}Next steps:${RESET}\n  kervan doctor        # verify the setup\n  kervan               # start chatting\n`,
  );
  return 0;
}

/**
 * One-shot `kervan init` entry point. Returns the process exit code.
 */
export async function runOnboard(args: string[]): Promise<number> {
  const { options, error } = parseOnboardArgs(args);
  if (error) {
    console.error(`${FG_RED}Error:${RESET} ${error}`);
    console.error(`Run \`kervan init --help\` for usage.`);
    return 2;
  }
  if (options.help) {
    printInitHelp();
    return 0;
  }
  if (options.apiKey !== undefined) {
    console.error(`${FG_YELLOW}${API_KEY_FLAG_WARNING}${RESET}`);
  }

  let isFreshConfig = !fs.existsSync(configPath());
  let cfg: KervanConfig;
  try {
    cfg = loadConfig(configPath(), { strict: true });
  } catch (err) {
    if (!options.force) {
      console.error(
        `${FG_RED}Error:${RESET} Existing configuration at ${configPath()} is invalid JSON: ${(err as Error).message}\nRefusing to overwrite without --force.`,
      );
      return 1;
    }
    cfg = createDefaultConfig();
    isFreshConfig = true;
  }
  console.log(
    `\n${BOLD}Kervan Provider Setup${RESET} ${DIM}(config: ${configPath()})${RESET}`,
  );
  printCurrentSetup(cfg);

  const inputs = resolveOnboardOptions(options);

  // Non-interactive path: all required values resolved from flags.
  if (isNonInteractiveReady(inputs)) {
    if (inputs.preset?.keyUrl && !inputs.apiKey) {
      console.log(`  ${DIM}Get a key: ${inputs.preset.keyUrl}${RESET}`);
    }
    const draft: ProfileDraft = {
      profileName: inputs.profileName,
      apiType: inputs.apiType,
      baseUrl: inputs.baseUrl,
      model: inputs.model,
      apiKey: inputs.apiKey,
      contextWindow: inputs.contextWindow,
    };
    let probe: ProbeResult | null = null;
    if (!options.noProbe) {
      console.log(
        `  ${DIM}Verifying credentials (free metadata call)...${RESET}`,
      );
      probe = await probeProvider(
        {
          apiType: inputs.apiType,
          baseUrl: inputs.baseUrl,
          apiKey: inputs.apiKey,
          model: inputs.model,
        },
        {
          allowInsecure:
            options.allowInsecure || isLoopbackBaseUrl(inputs.baseUrl),
        },
      );
      console.log(`  ${probeLine(probe, inputs.model)}`);
      if (options.strictProbe && !probe.ok) {
        console.error(
          `${FG_RED}Error:${RESET} Verification failed (--strict-probe); nothing was saved.`,
        );
        return 1;
      }
    }
    // Failed checks never overwrite a working setup: when verification
    // fails, the draft is saved but the existing primary stays untouched.
    const promote = !probe || probe.ok || probe.status === "unsupported";
    if (!promote) {
      console.log(
        `  ${FG_YELLOW}Verification failed — keeping the existing primary profile; "${draft.profileName}" is saved without promotion.${RESET}`,
      );
    }
    await saveAndSummarize(cfg, draft, promote, isFreshConfig);
    return probe && !probe.ok && probe.status !== "unsupported" ? 1 : 0;
  }

  // Interactive wizard.
  if (!process.stdin.isTTY || !process.stdout.isTTY) {
    console.error(
      `${FG_RED}Error:${RESET} Interactive setup needs a TTY. For non-interactive use pass at least:\n` +
        `  kervan init --profile <name> --model <model> --api-key <key> [--base-url <url>] [--api-type anthropic|openai]`,
    );
    return 2;
  }

  try {
    console.log(`\n${BOLD}Choose a provider:${RESET}`);
    // Detection pass: surface usable credentials before the choice, and
    // preselect the matching preset so the default is usually correct.
    const detectedKeys: string[] = [];
    const anthropicEnvKey = detectEnvKey("anthropic");
    const openaiEnvKey = detectEnvKey("openai");
    if (anthropicEnvKey) {
      detectedKeys.push(
        `ANTHROPIC_API_KEY ${DIM}(${maskKeyDisplay(anthropicEnvKey)})${RESET}`,
      );
    }
    if (openaiEnvKey) {
      detectedKeys.push(
        `OPENAI_API_KEY ${DIM}(${maskKeyDisplay(openaiEnvKey)})${RESET}`,
      );
    }
    if (detectedKeys.length > 0) {
      console.log(
        `  ${FG_GREEN}Detected in environment: ${detectedKeys.join(", ")}${RESET}`,
      );
    }
    for (const line of providerMenuLines()) {
      console.log(line);
    }
    const defaultPreset = anthropicEnvKey ? 1 : openaiEnvKey ? 2 : 1;
    let presetIdx = 0;
    for (;;) {
      const answer = await question(
        `Provider ${DIM}[1-${PROVIDER_PRESETS.length}]${RESET}`,
        String(defaultPreset),
      );
      const n = parsePositiveInt(answer);
      if (n !== null && n <= PROVIDER_PRESETS.length) {
        presetIdx = n - 1;
        break;
      }
      console.log(
        `  ${FG_YELLOW}Enter a number from 1 to ${PROVIDER_PRESETS.length}.${RESET}`,
      );
    }
    const preset = PROVIDER_PRESETS[presetIdx];

    const baseUrlAnswer = await question(
      `Base URL ${DIM}(empty = protocol default)${RESET}`,
      preset.defaultBaseUrl ?? "",
    );
    const baseUrl = baseUrlAnswer === "" ? null : baseUrlAnswer;

    let model = "";
    while (model === "") {
      model = await question(`Model`, preset.defaultModel);
    }

    const contextWindow = await promptContextWindow(preset.contextWindow);

    let apiKey = "";
    if (preset.keyRequired) {
      if (preset.keyUrl) {
        console.log(`  ${DIM}Get a key: ${preset.keyUrl}${RESET}`);
      }
      // Read the preset's OWN env var: detectEnvKey(preset.apiType) would
      // pair e.g. OPENROUTER_API_KEY with the OPENAI_API_KEY value, showing
      // one var name while silently using another.
      const envKey = detectEnvKeyByName(preset.keyEnvVar);
      if (envKey) {
        console.log(
          `  ${FG_GREEN}Detected ${preset.keyEnvVar} in environment (${maskKeyDisplay(envKey)}).${RESET}`,
        );
        if (await confirm(`Use the detected environment key`, true)) {
          apiKey = envKey;
        }
      }
      while (apiKey === "") {
        apiKey = await hiddenQuestion(`API key (input hidden)`);
        if (apiKey === "") {
          console.log(
            `  ${FG_YELLOW}An API key is required for this provider.${RESET}`,
          );
        }
      }
    } else {
      apiKey = await hiddenQuestion(`API key (optional, Enter to skip)`);
    }

    const defaultProfileName = preset.id === "primary" ? "primary" : preset.id;
    const profileNameAnswer = await question(
      `Profile name`,
      defaultProfileName,
    );
    const profileName =
      profileNameAnswer === "" ? defaultProfileName : profileNameAnswer;

    const draft: ProfileDraft = {
      profileName,
      apiType: preset.apiType,
      baseUrl,
      model,
      apiKey: apiKey === "" ? null : apiKey,
      contextWindow,
    };

    let setPrimary = true;
    const otherProfiles = Object.keys(cfg.model_profiles ?? {}).filter(
      (n) => n !== profileName,
    );
    if (otherProfiles.length > 0) {
      console.log(
        `  ${DIM}Existing profiles: ${otherProfiles.join(", ")}${RESET}`,
      );
      setPrimary = await confirm(
        `Set "${profileName}" as the primary profile`,
        true,
      );
    }

    // Verify before saving, with a retry loop.
    if (!options.noProbe) {
      for (;;) {
        console.log(
          `  ${DIM}Verifying credentials (free metadata call)...${RESET}`,
        );
        const probe = await probeProvider(
          {
            apiType: draft.apiType,
            baseUrl: draft.baseUrl,
            apiKey: draft.apiKey,
            model: draft.model,
          },
          {
            allowInsecure:
              options.allowInsecure || isLoopbackBaseUrl(draft.baseUrl),
          },
        );
        console.log(`  ${probeLine(probe, draft.model)}`);
        if (probe.ok || probe.status === "unsupported") break;
        const choice = await question(
          `${FG_YELLOW}Verification failed.${RESET} [r]etry / [s]ave anyway / [c]ancel`,
          "r",
        );
        const c = choice.toLowerCase();
        if (c === "s") break;
        if (c === "c") {
          console.log(`${DIM}Cancelled — nothing was saved.${RESET}`);
          return 1;
        }
      }
    }

    return saveAndSummarize(cfg, draft, setPrimary, isFreshConfig);
  } catch (err) {
    if (err instanceof OnboardEofError) {
      console.error(
        `${FG_YELLOW}Input closed — re-run kervan init in a terminal.${RESET}`,
      );
      return 1;
    }
    throw err;
  }
}
