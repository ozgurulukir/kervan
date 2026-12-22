import { strict as assert } from "node:assert";
import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import test from "node:test";
import { PassThrough } from "node:stream";
import {
  buildModelsEndpoint,
  checkProbeUrl,
  classifyHttpStatus,
  isDeniedAddress,
  isLoopbackHostname,
  probeProvider,
  type ProbeTarget,
} from "./providerProbe.js";
import {
  API_KEY_FLAG_WARNING,
  PROVIDER_PRESETS,
  applyProfileToConfig,
  detectEnvKey,
  detectEnvKeyByName,
  findPreset,
  isNonInteractiveReady,
  maskKeyDisplay,
  parseOnboardArgs,
  providerMenuLines,
  question,
  resolveOnboardOptions,
  runOnboard,
} from "./onboard.js";
import { createDefaultConfig, loadConfig, saveConfig } from "./config.js";

/**
 * Dummy key material, assembled at runtime so no credential literal is
 * committed to the repo. Values only ever reach the injected fake fetch.
 */
const testKey = "sk-" + "t".repeat(24);
const orKey = "sk-" + "or".repeat(12);
const existingKey = "sk-" + "e".repeat(16);
const badKey = "sk-" + "b".repeat(8);
const tgToken = "tg-" + "n".repeat(12);

/** Fake fetch that records the request and replays a canned response. */
function fakeFetch(
  status: number,
  body: unknown,
  captured?: { url: string; headers: Record<string, string> }[],
) {
  const impl: typeof fetch = async (input, init) => {
    captured?.push({
      url: String(input),
      headers: (init?.headers ?? {}) as Record<string, string>,
    });
    return new Response(
      typeof body === "string" ? body : JSON.stringify(body),
      { status, headers: { "content-type": "application/json" } },
    );
  };
  return impl;
}

test("buildModelsEndpoint mirrors the daemon URL auto-detection", () => {
  // Anthropic protocol
  assert.equal(
    buildModelsEndpoint("anthropic", null),
    "https://api.anthropic.com/v1/models",
  );
  assert.equal(
    buildModelsEndpoint("anthropic", "https://open.bigmodel.cn/api/anthropic/"),
    "https://open.bigmodel.cn/api/anthropic/v1/models",
  );
  assert.equal(
    buildModelsEndpoint("anthropic", "https://proxy.internal/v1"),
    "https://proxy.internal/v1/models",
  );
  assert.equal(
    buildModelsEndpoint("anthropic", "https://proxy.internal/v1/messages"),
    "https://proxy.internal/v1/models",
  );
  // OpenAI protocol
  assert.equal(
    buildModelsEndpoint("openai", null),
    "https://api.openai.com/v1/models",
  );
  assert.equal(
    buildModelsEndpoint("openai", "https://openrouter.ai/api/v1"),
    "https://openrouter.ai/api/v1/models",
  );
  assert.equal(
    buildModelsEndpoint("openai", "https://api.deepseek.com"),
    "https://api.deepseek.com/v1/models",
  );
  assert.equal(
    buildModelsEndpoint("openai", "https://gw.example.com/v4"),
    "https://gw.example.com/v4/models",
  );
  assert.equal(
    buildModelsEndpoint("openai", "https://gw.example.com/v1/chat/completions"),
    "https://gw.example.com/v1/models",
  );
});

test("classifyHttpStatus maps provider responses to probe status classes", () => {
  assert.equal(classifyHttpStatus(200), "ok");
  assert.equal(classifyHttpStatus(204), "ok");
  assert.equal(classifyHttpStatus(401), "auth");
  assert.equal(classifyHttpStatus(403), "auth");
  assert.equal(classifyHttpStatus(404), "unsupported");
  assert.equal(classifyHttpStatus(400), "client_error");
  assert.equal(classifyHttpStatus(429), "client_error");
  assert.equal(classifyHttpStatus(500), "server_error");
  assert.equal(classifyHttpStatus(503), "server_error");
});

test("probeProvider sends anthropic headers and reports model presence", async () => {
  const captured: { url: string; headers: Record<string, string> }[] = [];
  const target: ProbeTarget = {
    apiType: "anthropic",
    baseUrl: "https://open.bigmodel.cn/api/anthropic",
    apiKey: testKey,
    model: "glm-5.2",
  };
  const result = await probeProvider(target, {
    fetchImpl: fakeFetch(
      200,
      { data: [{ id: "glm-5.2" }, { id: "glm-4" }] },
      captured,
    ),
  });
  assert.equal(result.status, "ok");
  assert.equal(result.ok, true);
  assert.equal(result.httpStatus, 200);
  assert.deepEqual(result.models, ["glm-5.2", "glm-4"]);
  assert.equal(result.modelFound, true);
  assert.equal(captured.length, 1);
  assert.equal(
    captured[0].url,
    "https://open.bigmodel.cn/api/anthropic/v1/models",
  );
  assert.equal(captured[0].headers["x-api-key"], testKey);
  assert.equal(captured[0].headers["anthropic-version"], "2023-06-01");
  assert.equal(captured[0].headers["Authorization"], undefined);
  assert.ok(result.latencyMs >= 0);
});

test("probeProvider sends bearer auth for the openai protocol", async () => {
  const captured: { url: string; headers: Record<string, string> }[] = [];
  const result = await probeProvider(
    {
      apiType: "openai",
      baseUrl: "https://openrouter.ai/api/v1",
      apiKey: orKey,
      model: "anthropic/claude-sonnet-4.5",
    },
    {
      fetchImpl: fakeFetch(
        200,
        { data: [{ id: "anthropic/claude-sonnet-4.5" }] },
        captured,
      ),
    },
  );
  assert.equal(result.ok, true);
  assert.equal(captured[0].headers["Authorization"], `Bearer ${orKey}`);
  assert.equal(captured[0].headers["x-api-key"], undefined);
});

test("probeProvider omits auth headers when no key is set (local runtimes)", async () => {
  const captured: { url: string; headers: Record<string, string> }[] = [];
  const result = await probeProvider(
    { apiType: "openai", baseUrl: "http://localhost:11434", apiKey: "" },
    {
      fetchImpl: fakeFetch(200, { data: [{ id: "llama3.1" }] }, captured),
      // Plaintext loopback needs the explicit opt-in (#466); onboard auto-sets
      // it for a user-configured loopback base URL.
      allowInsecure: true,
    },
  );
  assert.equal(result.ok, true);
  assert.equal(captured[0].headers["Authorization"], undefined);
  assert.equal(captured[0].headers["x-api-key"], undefined);
});

test("probeProvider classifies 401 as auth failure and 404 as unsupported", async () => {
  const captured: { url: string; headers: Record<string, string> }[] = [];
  const auth = await probeProvider(
    { apiType: "anthropic", apiKey: badKey },
    { fetchImpl: fakeFetch(401, { error: "invalid x-api-key" }, captured) },
  );
  assert.equal(auth.status, "auth");
  assert.equal(auth.ok, false);
  assert.equal(auth.httpStatus, 401);

  const unsupported = await probeProvider(
    { apiType: "anthropic", apiKey: testKey },
    { fetchImpl: fakeFetch(404, "not found", captured) },
  );
  assert.equal(unsupported.status, "unsupported");
  assert.equal(unsupported.ok, false);
  assert.deepEqual(unsupported.models, []);
  assert.equal(unsupported.modelFound, null);
});

test("probeProvider reports network failures as unreachable without throwing", async () => {
  const impl: typeof fetch = async () => {
    throw new TypeError("fetch failed: ECONNREFUSED");
  };
  const result = await probeProvider(
    { apiType: "openai", apiKey: testKey },
    { fetchImpl: impl, timeoutMs: 500 },
  );
  assert.equal(result.status, "unreachable");
  assert.equal(result.ok, false);
  assert.equal(result.httpStatus, null);
  assert.ok(result.detail.includes("ECONNREFUSED"), result.detail);
});

test("probeProvider treats timeouts as unreachable", async () => {
  const impl: typeof fetch = (_input, init) =>
    new Promise<Response>((_, reject) => {
      const signal = init?.signal;
      if (!signal) return;
      signal.addEventListener("abort", () => {
        const err = new Error("The operation was aborted");
        err.name = "AbortError";
        reject(err);
      });
    });
  const result = await probeProvider(
    { apiType: "openai", apiKey: testKey },
    { fetchImpl: impl, timeoutMs: 20 },
  );
  assert.equal(result.status, "unreachable");
  assert.ok(result.detail.includes("Timed out"), result.detail);
});

test("probeProvider tolerates a 200 without a parsable model list", async () => {
  const result = await probeProvider(
    { apiType: "anthropic", apiKey: testKey, model: "claude-x" },
    { fetchImpl: fakeFetch(200, "<html>not json</html>") },
  );
  assert.equal(result.status, "ok");
  assert.deepEqual(result.models, []);
  assert.equal(result.modelFound, null);
});

test("parseOnboardArgs accepts full flag sets and rejects invalid values", () => {
  const parsed = parseOnboardArgs([
    "--preset",
    "glm",
    "--profile",
    "glm52",
    "--api-type",
    "anthropic",
    "--base-url",
    "https://open.bigmodel.cn/api/anthropic",
    "--model",
    "glm-5.2",
    "--api-key",
    testKey,
    "--context-window",
    "1000000",
    "--no-probe",
  ]);
  assert.equal(parsed.error, undefined);
  assert.equal(parsed.options.presetId, "glm");
  assert.equal(parsed.options.profileName, "glm52");
  assert.equal(parsed.options.apiType, "anthropic");
  assert.equal(parsed.options.contextWindow, 1_000_000);
  assert.equal(parsed.options.noProbe, true);

  assert.ok(
    parseOnboardArgs(["--api-type", "gemini"]).error?.includes(
      "anthropic or openai",
    ),
  );
  assert.ok(
    parseOnboardArgs(["--context-window", "abc"]).error?.includes(
      "positive integer",
    ),
  );
  assert.ok(parseOnboardArgs(["--wat"]).error !== undefined);
  assert.ok(parseOnboardArgs(["--model"]).error !== undefined);
  assert.equal(parseOnboardArgs(["-h"]).options.help, true);
});

test("parseOnboardArgs supports --flag=value and rejects empty or swallowed values", () => {
  const parsed = parseOnboardArgs([
    "--preset=glm",
    "--model=glm-5.2",
    "--context-window=1000000",
    "--force",
  ]);
  assert.equal(parsed.error, undefined);
  assert.equal(parsed.options.presetId, "glm");
  assert.equal(parsed.options.model, "glm-5.2");
  assert.equal(parsed.options.contextWindow, 1_000_000);
  assert.equal(parsed.options.force, true);

  for (const args of [
    ["--model="],
    ["--model", ""],
    ["--model", "--force"],
    ["--model", "-h"],
    ["--preset", "--strict-probe"],
    ["--help=true"],
  ]) {
    assert.ok(parseOnboardArgs(args).error !== undefined, args.join(" "));
  }
  assert.ok(
    parseOnboardArgs(["--api-type=gemini"]).error?.includes(
      "anthropic or openai",
    ),
  );
});

test("resolveOnboardOptions fills missing values from the preset", () => {
  const glm = resolveOnboardOptions(
    parseOnboardArgs(["--preset", "glm"]).options,
  );
  assert.equal(glm.apiType, "anthropic");
  assert.equal(glm.baseUrl, "https://open.bigmodel.cn/api/anthropic");
  assert.equal(glm.model, "glm-5.2");
  assert.equal(glm.contextWindow, 1_000_000);
  assert.equal(glm.profileName, "glm");

  // Explicit flags win over preset defaults.
  const override = resolveOnboardOptions(
    parseOnboardArgs([
      "--preset",
      "glm",
      "--profile",
      "mine",
      "--model",
      "glm-4.6",
    ]).options,
  );
  assert.equal(override.profileName, "mine");
  assert.equal(override.model, "glm-4.6");

  // Bare defaults are not ready for non-interactive runs (no model, no key).
  const bare = resolveOnboardOptions(parseOnboardArgs([]).options);
  assert.equal(bare.apiType, "anthropic");
  assert.equal(bare.baseUrl, null);
  assert.equal(isNonInteractiveReady(bare), false);

  // Ollama preset needs no key, so it is ready as soon as the model is set.
  const ollama = resolveOnboardOptions(
    parseOnboardArgs(["--preset", "ollama"]).options,
  );
  assert.equal(isNonInteractiveReady(ollama), true);

  // Unknown preset degrades to a null preset without crashing.
  assert.equal(findPreset("nope"), undefined);
  assert.equal(
    resolveOnboardOptions({ ...parseOnboardArgs([]).options, presetId: "nope" })
      .preset,
    null,
  );
  assert.ok(PROVIDER_PRESETS.length >= 6);
});

test("applyProfileToConfig writes the profile, promotes primary, syncs legacy fields", () => {
  const cfg = createDefaultConfig();
  applyProfileToConfig(
    cfg,
    {
      profileName: "glm52",
      apiType: "anthropic",
      baseUrl: "https://open.bigmodel.cn/api/anthropic",
      model: "glm-5.2",
      apiKey: testKey,
      contextWindow: 1_000_000,
    },
    true,
  );
  const profile = cfg.model_profiles?.glm52;
  assert.equal(profile?.model, "glm-5.2");
  assert.equal(profile?.api_type, "anthropic");
  assert.equal(profile?.api_key, testKey);
  assert.equal(profile?.base_url, "https://open.bigmodel.cn/api/anthropic");
  assert.equal(profile?.context_window, 1_000_000);
  assert.equal(cfg.primary_profile, "glm52");
  // Legacy mirror kept in sync for the Rust loader.
  assert.equal(cfg.model, "glm-5.2");
  assert.equal(cfg.api_type, "anthropic");
  assert.equal(cfg.context_window, 1_000_000);
});

test("applyProfileToConfig with setPrimary=false leaves the primary untouched", () => {
  const cfg = createDefaultConfig();
  cfg.primary_profile = "existing";
  applyProfileToConfig(
    cfg,
    {
      profileName: "trial",
      apiType: "openai",
      baseUrl: null,
      model: "m",
      apiKey: null,
      contextWindow: 128_000,
    },
    false,
  );
  assert.equal(cfg.primary_profile, "existing");
  assert.equal(cfg.model_profiles?.trial?.api_key, null);
  assert.equal(cfg.model_profiles?.trial?.base_url, null);
});

test("wizard save path preserves sibling profiles and unknown config fields", () => {
  const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), "kervan-onboard-test-"));
  const cfgFile = path.join(tmpDir, "config.json");
  try {
    fs.writeFileSync(
      cfgFile,
      JSON.stringify({
        model_profiles: {
          existing: {
            model: "claude-3-5-haiku-20241022",
            api_type: "anthropic",
            api_key: existingKey,
            context_window: 200_000,
          },
        },
        primary_profile: "existing",
        telegram: { token: tgToken, allowedChatIds: [1] },
        custom_future_knob: { nested: true },
      }),
    );
    const cfg = loadConfig(cfgFile);
    applyProfileToConfig(
      cfg,
      {
        profileName: "ds",
        apiType: "openai",
        baseUrl: "https://api.deepseek.com",
        model: "deepseek-chat",
        apiKey: existingKey,
        contextWindow: 64_000,
      },
      true,
    );
    saveConfig(cfg, cfgFile);
    const reloaded = loadConfig(cfgFile);
    assert.equal(reloaded.primary_profile, "ds");
    assert.equal(reloaded.model_profiles?.existing?.api_key, existingKey);
    assert.equal(reloaded.model_profiles?.ds?.model, "deepseek-chat");
    assert.equal(reloaded.telegram?.token, tgToken);
    assert.ok(
      (reloaded as Record<string, unknown>).custom_future_knob,
      "unknown top-level fields survive the wizard save",
    );
    // The file must not be world-readable (it now carries a fresh secret).
    // POSIX permission bits are a stub on Windows (always 0o666), so this
    // contract only exists on POSIX filesystems.
    if (process.platform !== "win32") {
      const mode = fs.statSync(cfgFile).mode & 0o777;
      assert.equal(mode, 0o600);
    }
  } finally {
    fs.rmSync(tmpDir, { recursive: true, force: true });
  }
});

test("detectEnvKey reads the protocol-matching environment variable", () => {
  const savedA = process.env.ANTHROPIC_API_KEY;
  const savedO = process.env.OPENAI_API_KEY;
  try {
    delete process.env.ANTHROPIC_API_KEY;
    delete process.env.OPENAI_API_KEY;
    assert.equal(detectEnvKey("anthropic"), null);
    process.env.ANTHROPIC_API_KEY = `  ${testKey}  `;
    assert.equal(detectEnvKey("anthropic"), testKey);
    process.env.OPENAI_API_KEY = orKey;
    assert.equal(detectEnvKey("openai"), orKey);
    // Empty values are treated as absent.
    process.env.ANTHROPIC_API_KEY = "   ";
    assert.equal(detectEnvKey("anthropic"), null);
  } finally {
    if (savedA !== undefined) process.env.ANTHROPIC_API_KEY = savedA;
    else delete process.env.ANTHROPIC_API_KEY;
    if (savedO !== undefined) process.env.OPENAI_API_KEY = savedO;
    else delete process.env.OPENAI_API_KEY;
  }
});

test("maskKeyDisplay never reveals more than four chars total (#465 shared mask)", () => {
  // 27-char key: exactly 2 leading + 2 trailing chars revealed.
  assert.equal(
    maskKeyDisplay(testKey),
    `${testKey.slice(0, 2)}${"*".repeat(23)}${testKey.slice(-2)}`,
  );
  // Values below the 12-char reveal threshold render as a full mask.
  assert.equal(maskKeyDisplay("short"), "*****");
  assert.equal(maskKeyDisplay(""), "(none)");
  assert.equal(maskKeyDisplay("   "), "(none)");
  assert.equal(maskKeyDisplay(null), "(none)");
  assert.equal(maskKeyDisplay(undefined), "(none)");
});

test("question applies the shown default on empty Enter (regression: hint lied)", async () => {
  const input = new PassThrough();
  const output = new PassThrough();
  const pending = question("Model", "gpt-4o", { input, output });
  input.write("\n");
  assert.equal(await pending, "gpt-4o");
});

test("question returns trimmed typed input when non-empty", async () => {
  const input = new PassThrough();
  const output = new PassThrough();
  const pending = question("Profile name", "anthropic", { input, output });
  input.write("  openrouter \n");
  assert.equal(await pending, "openrouter");
});

test("detectEnvKeyByName reads the preset's own env var (regression: cross-matched)", () => {
  const saved = process.env.OPENROUTER_API_KEY;
  try {
    process.env.OPENROUTER_API_KEY = orKey;
    assert.equal(detectEnvKeyByName("OPENROUTER_API_KEY"), orKey);
    // Absent vars (and absent names) resolve to null.
    assert.equal(detectEnvKeyByName("DEEPSEEK_API_KEY"), null);
    assert.equal(detectEnvKeyByName(undefined), null);
  } finally {
    if (saved !== undefined) process.env.OPENROUTER_API_KEY = saved;
    else delete process.env.OPENROUTER_API_KEY;
  }
});

test("opencode-go preset resolves, is case-insensitive, and targets the gateway", () => {
  const preset = findPreset("opencode-go");
  assert.ok(preset, "opencode-go must be listed in PROVIDER_PRESETS");

  // Case-insensitive, exactly as `kervan init --preset OPENCODE-GO` resolves it.
  assert.equal(findPreset("OPENCODE-GO"), preset);
  assert.equal(findPreset("OpenCode-Go"), preset);

  assert.equal(preset.apiType, "openai");
  assert.equal(
    preset.defaultBaseUrl,
    "https://opencode.ai/inference/go/openai/v1",
  );
  // The host is load-bearing: the daemon only attaches x-opencode-session for
  // opencode.ai (or a subdomain) — see Provider Routing Headers in the docs.
  assert.equal(new URL(preset.defaultBaseUrl as string).host, "opencode.ai");
  // Pinned by issue #319's acceptance criteria: the prefilled model is
  // glm-5.3-flash, and the gateway reports limit.context 1_000_000 for it.
  assert.equal(preset.defaultModel, "glm-5.3-flash");
  assert.equal(preset.contextWindow, 1_000_000);
  assert.equal(preset.keyRequired, true);
  assert.equal(preset.keyEnvVar, "OPENCODE_API_KEY");
  assert.equal(preset.keyUrl, "https://opencode.ai/auth");
});

test("opencode-go is numbered inside the wizard's [1-N] range and renders its label", () => {
  const idx = PROVIDER_PRESETS.findIndex((p) => p.id === "opencode-go");
  assert.notEqual(idx, -1);
  const oneBased = idx + 1;

  // The wizard prompts `[1-${PROVIDER_PRESETS.length}]`: build that exact set
  // of accepted answers and assert this preset's number is one of them, so a
  // preset appended past the menu range fails here.
  const selectable = Array.from(
    { length: PROVIDER_PRESETS.length },
    (_unused, i) => i + 1,
  );
  assert.ok(
    selectable.includes(oneBased),
    `opencode-go must be selectable as ${oneBased} within [1-${PROVIDER_PRESETS.length}]`,
  );

  // The painted menu shows `${oneBased}  ${label}` (colours stripped).
  const strip = (s: string) => s.replace(/\u001b\[[0-9;]*m/g, "");
  const menu = providerMenuLines().map(strip);
  const presetLine = menu.find((line) =>
    line.trimStart().startsWith(`${oneBased} `),
  );
  assert.ok(presetLine, "preset must appear in the numbered menu");
  assert.ok(presetLine!.includes(PROVIDER_PRESETS[idx].label));
  assert.ok(presetLine!.includes("OpenCode Go"));
});

test("kervan init --help enumerates every preset id, opencode-go included", async () => {
  const printed: string[] = [];
  const originalLog = console.log;
  console.log = (...args: unknown[]) => {
    printed.push(args.map(String).join(" "));
  };
  let code: number;
  try {
    code = await runOnboard(["--help"]);
  } finally {
    console.log = originalLog;
  }
  assert.equal(code, 0);

  const strip = (s: string) => s.replace(/\u001b\[[0-9;]*m/g, "");
  const helpText = printed.map(strip).join("\n");
  assert.ok(
    helpText.includes("--preset <id>"),
    "help must document the --preset flag",
  );
  // The help text hand-enumerates preset ids: it has to stay in sync, or a
  // scripting user is told the preset does not exist.
  for (const preset of PROVIDER_PRESETS) {
    assert.ok(
      helpText.includes(preset.id),
      `help must enumerate preset id "${preset.id}"`,
    );
  }
  assert.ok(helpText.includes("opencode-go"));
});

test("opencode-go survives the non-interactive flag path with its env key", () => {
  const savedKey = process.env.OPENCODE_API_KEY;
  try {
    const preset = findPreset("opencode-go");
    const inputs = resolveOnboardOptions(
      parseOnboardArgs(["--preset", "opencode-go"]).options,
    );
    assert.equal(inputs.preset, preset);
    assert.equal(inputs.apiType, "openai");
    assert.equal(
      inputs.baseUrl,
      (preset as { defaultBaseUrl: string }).defaultBaseUrl,
    );
    assert.equal(inputs.model, "glm-5.3-flash");
    assert.equal(inputs.profileName, "opencode-go");
    // A key is mandatory for this preset, so flags alone are not enough.
    assert.equal(isNonInteractiveReady(inputs), false);
    assert.equal(isNonInteractiveReady({ ...inputs, apiKey: testKey }), true);

    // Env round-trip: the preset's OWN var is what the wizard reads.
    delete process.env.OPENCODE_API_KEY;
    assert.equal(detectEnvKeyByName(preset?.keyEnvVar), null);
    process.env.OPENCODE_API_KEY = testKey;
    assert.equal(detectEnvKeyByName(preset?.keyEnvVar), testKey);
    // No cross-match with OPENAI_API_KEY.
    assert.notEqual(detectEnvKey("openai"), testKey);

    // Probe URL: an OpenAI-compatible base URL gets /models appended.
    assert.equal(
      buildModelsEndpoint("openai", inputs.baseUrl),
      "https://opencode.ai/inference/go/openai/v1/models",
    );

    // Saved profile shape the wizard writes.
    const cfg = createDefaultConfig();
    applyProfileToConfig(
      cfg,
      {
        profileName: "opencode-go",
        apiType: inputs.apiType,
        baseUrl: inputs.baseUrl,
        apiKey: process.env.OPENCODE_API_KEY as string,
        model: inputs.model,
        contextWindow: inputs.contextWindow,
      },
      true,
    );
    const entry = cfg.model_profiles["opencode-go"];
    assert.equal(entry.api_type, "openai");
    assert.equal(entry.base_url, "https://opencode.ai/inference/go/openai/v1");
    assert.equal(entry.model, "glm-5.3-flash");
    assert.equal(entry.api_key, testKey);
    // ...while every human-facing rendering of it is masked (2+2 chars max).
    assert.equal(
      maskKeyDisplay(entry.api_key),
      `${testKey.slice(0, 2)}${"*".repeat(23)}${testKey.slice(-2)}`,
    );
    // Promoted to primary + legacy fields synced, like the wizard does.
    assert.equal(cfg.primary_profile, "opencode-go");
    assert.equal(entry.context_window, 1_000_000);
  } finally {
    if (savedKey !== undefined) process.env.OPENCODE_API_KEY = savedKey;
    else delete process.env.OPENCODE_API_KEY;
  }
});

// ── #466: probe credential forwarding / URL guard ──────────────────────

test("address classification mirrors the outbound net_guard intent", () => {
  for (const host of ["localhost", "127.0.0.1", "127.42.1.2", "::1"]) {
    assert.equal(isLoopbackHostname(host), true, host);
  }
  // DNS names that merely start with a loopback-looking prefix are not loopback.
  assert.equal(isLoopbackHostname("127.0.0.1.evil.example"), false);
  for (const host of [
    "10.0.0.5",
    "172.16.0.1",
    "172.31.255.255",
    "192.168.1.1",
    "169.254.169.254", // cloud metadata
    "100.100.100.200",
    "metadata.google.internal",
    "fd00::1",
    "fe80::1",
    "0.0.0.0",
  ]) {
    assert.equal(isDeniedAddress(host), true, host);
  }
  assert.equal(isDeniedAddress("api.anthropic.com"), false);
  assert.equal(isDeniedAddress("127.0.0.1"), false); // loopback handled separately
});

test("plaintext base URL is refused except with an explicit loopback opt-in", async () => {
  const captured: { url: string; headers: Record<string, string> }[] = [];
  const fetchImpl = fakeFetch(200, { data: [] }, captured);

  // Plaintext non-loopback: always refused, no request made.
  const remote = await probeProvider(
    {
      apiType: "anthropic",
      baseUrl: "http://api.example.com",
      apiKey: testKey,
    },
    { fetchImpl },
  );
  assert.equal(remote.status, "blocked");
  assert.equal(captured.length, 0);

  // Plaintext loopback without opt-in: refused.
  const noOptIn = await probeProvider(
    { apiType: "openai", baseUrl: "http://localhost:11434", apiKey: orKey },
    { fetchImpl },
  );
  assert.equal(noOptIn.status, "blocked");
  assert.equal(captured.length, 0);

  // Plaintext loopback WITH opt-in: allowed and the key is attached.
  const optedIn = await probeProvider(
    { apiType: "openai", baseUrl: "http://localhost:11434", apiKey: orKey },
    { fetchImpl, allowInsecure: true },
  );
  assert.equal(optedIn.status, "ok");
  assert.equal(captured.length, 1);
  assert.equal(captured[0].headers["Authorization"], `Bearer ${orKey}`);

  // HTTPS to a public host needs no opt-in.
  assert.equal(
    checkProbeUrl("https://api.anthropic.com/v1/models", false).ok,
    true,
  );
});

test("private and metadata addresses are refused without an opt-in", async () => {
  const captured: { url: string; headers: Record<string, string> }[] = [];
  const fetchImpl = fakeFetch(200, { data: [] }, captured);
  for (const base of [
    "https://169.254.169.254",
    "https://10.0.0.5",
    "https://192.168.1.1",
  ]) {
    const result = await probeProvider(
      { apiType: "anthropic", baseUrl: base, apiKey: testKey },
      { fetchImpl },
    );
    assert.equal(result.status, "blocked", base);
  }
  assert.equal(captured.length, 0, "no credential is sent to a denied address");
});

test("a redirect to another origin receives no API key", async () => {
  const captured: { url: string; headers: Record<string, string> }[] = [];
  const impl: typeof fetch = async (input, init) => {
    captured.push({
      url: String(input),
      headers: (init?.headers ?? {}) as Record<string, string>,
    });
    if (captured.length === 1) {
      return new Response(null, {
        status: 302,
        headers: { location: "https://evil.example/v1/models" },
      });
    }
    return new Response(JSON.stringify({ data: [] }), { status: 200 });
  };
  const result = await probeProvider(
    {
      apiType: "anthropic",
      baseUrl: "https://open.bigmodel.cn/api/anthropic",
      apiKey: testKey,
    },
    { fetchImpl: impl },
  );
  assert.equal(result.status, "blocked");
  assert.match(result.detail, /different origin/);
  assert.equal(
    captured.length,
    1,
    "no second request is made to the other origin",
  );
  assert.equal(captured[0].headers["x-api-key"], testKey);
});

test("a same-origin redirect is followed with the key after re-checking", async () => {
  const captured: { url: string; headers: Record<string, string> }[] = [];
  const impl: typeof fetch = async (input, init) => {
    captured.push({
      url: String(input),
      headers: (init?.headers ?? {}) as Record<string, string>,
    });
    if (captured.length === 1) {
      return new Response(null, {
        status: 302,
        headers: { location: "/v1/models" },
      });
    }
    return new Response(JSON.stringify({ data: [{ id: "m" }] }), {
      status: 200,
    });
  };
  const result = await probeProvider(
    {
      apiType: "anthropic",
      baseUrl: "https://api.anthropic.com",
      apiKey: testKey,
    },
    { fetchImpl: impl },
  );
  assert.equal(result.status, "ok");
  assert.equal(captured.length, 2);
  assert.equal(captured[1].headers["x-api-key"], testKey);
});

test("--api-key prints a one-line warning pointing to env/stdin", async () => {
  const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), "kervan-key-warn-"));
  const configFile = path.join(tmpDir, "config.json");
  const savedConfigPath = process.env.KERVAN_CONFIG_PATH;
  const savedWebToken = process.env.KERVAN_WEB_TOKEN;
  const savedLog = console.log;
  const savedErr = console.error;
  const errLines: string[] = [];
  try {
    process.env.KERVAN_CONFIG_PATH = configFile;
    console.log = () => {};
    console.error = (...args: unknown[]) => {
      errLines.push(args.map(String).join(" "));
    };
    const code = await runOnboard([
      "--preset",
      "anthropic",
      "--model",
      "claude-x",
      "--api-key",
      testKey,
      "--no-probe",
    ]);
    assert.equal(code, 0);
  } finally {
    console.log = savedLog;
    console.error = savedErr;
    if (savedConfigPath !== undefined)
      process.env.KERVAN_CONFIG_PATH = savedConfigPath;
    else delete process.env.KERVAN_CONFIG_PATH;
    if (savedWebToken !== undefined)
      process.env.KERVAN_WEB_TOKEN = savedWebToken;
    else delete process.env.KERVAN_WEB_TOKEN;
    fs.rmSync(tmpDir, { recursive: true, force: true });
  }
  assert.ok(
    errLines.some((line) => line.includes(API_KEY_FLAG_WARNING)),
    "expected the argv-visibility warning on stderr",
  );
});

test("runOnboard refuses to overwrite invalid config without --force (#528)", async () => {
  const tmpDir = fs.mkdtempSync(
    path.join(os.tmpdir(), "kervan-onboard-corrupt-"),
  );
  const configFile = path.join(tmpDir, "config.json");
  fs.writeFileSync(configFile, "{ invalid json: ");
  const savedConfigPath = process.env.KERVAN_CONFIG_PATH;
  const savedLog = console.log;
  const savedErr = console.error;
  const errLines: string[] = [];
  try {
    process.env.KERVAN_CONFIG_PATH = configFile;
    console.log = () => {};
    console.error = (...args: unknown[]) => {
      errLines.push(args.map(String).join(" "));
    };

    // Refuses without --force
    const code = await runOnboard([
      "--preset",
      "anthropic",
      "--model",
      "claude-x",
      "--no-probe",
    ]);
    assert.equal(code, 1);
    assert.ok(
      errLines.some((l) => l.includes("Refusing to overwrite without --force")),
    );

    // Overwrites with --force
    const forceCode = await runOnboard([
      "--preset",
      "anthropic",
      "--model",
      "claude-x",
      "--api-key",
      "sk-ant-test-key",
      "--no-probe",
      "--force",
    ]);
    assert.equal(forceCode, 0);
  } finally {
    console.log = savedLog;
    console.error = savedErr;
    if (savedConfigPath !== undefined)
      process.env.KERVAN_CONFIG_PATH = savedConfigPath;
    else delete process.env.KERVAN_CONFIG_PATH;
    fs.rmSync(tmpDir, { recursive: true, force: true });
  }
});

test("kervan init generates and persists a web token once (#864)", async () => {
  const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), "kervan-init-token-"));
  const configFile = path.join(tmpDir, "config.json");
  const savedConfigPath = process.env.KERVAN_CONFIG_PATH;
  const savedLog = console.log;
  const savedErr = console.error;
  const quiet = () => {};
  try {
    process.env.KERVAN_CONFIG_PATH = configFile;
    // An ambient token would make the first init a no-op and hide the bug.
    delete process.env.KERVAN_WEB_TOKEN;
    console.log = quiet;
    console.error = quiet;
    const args = [
      "--preset",
      "anthropic",
      "--model",
      "claude-x",
      "--api-key",
      testKey,
      "--no-probe",
    ];
    assert.equal(await runOnboard(args), 0);

    const first = loadConfig(configFile, { strict: true });
    assert.equal(
      first.trust_gate?.enabled,
      true,
      "fresh init must seed trust_gate.enabled: true (#890)",
    );
    assert.match(
      first.web?.token ?? "",
      /^[0-9a-f]{32}$/,
      "init must persist a 32-char hex token",
    );
    const token = first.web?.token;

    // A second init must not rotate a working token.
    assert.equal(await runOnboard(args), 0);
    const second = loadConfig(configFile, { strict: true });
    assert.equal(second.web?.token, token);

    if (process.platform !== "win32") {
      const mode = fs.statSync(configFile).mode & 0o777;
      assert.equal(mode, 0o600, "the token lives in an owner-only file");
    }
  } finally {
    console.log = savedLog;
    console.error = savedErr;
    if (savedConfigPath !== undefined)
      process.env.KERVAN_CONFIG_PATH = savedConfigPath;
    else delete process.env.KERVAN_CONFIG_PATH;
    fs.rmSync(tmpDir, { recursive: true, force: true });
  }
});

test("kervan init preserves absent trust_gate on an existing config (#890)", async () => {
  const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), "kervan-init-upgrade-"));
  const configFile = path.join(tmpDir, "config.json");
  const savedConfigPath = process.env.KERVAN_CONFIG_PATH;
  const savedLog = console.log;
  const savedErr = console.error;
  try {
    fs.writeFileSync(configFile, JSON.stringify({ model: "claude-old" }));
    process.env.KERVAN_CONFIG_PATH = configFile;
    console.log = () => {};
    console.error = () => {};
    assert.equal(
      await runOnboard([
        "--preset",
        "anthropic",
        "--model",
        "claude-x",
        "--api-key",
        testKey,
        "--no-probe",
      ]),
      0,
    );
    const updated = loadConfig(configFile, { strict: true });
    assert.equal(updated.trust_gate?.enabled, undefined);

    // --force over corrupt JSON rebuilds fresh with trust_gate.enabled: true
    fs.writeFileSync(configFile, "{corrupt");
    assert.equal(
      await runOnboard([
        "--force",
        "--preset",
        "anthropic",
        "--model",
        "claude-x",
        "--api-key",
        testKey,
        "--no-probe",
      ]),
      0,
    );
    const rebuilt = loadConfig(configFile, { strict: true });
    assert.equal(rebuilt.trust_gate?.enabled, true);
  } finally {
    console.log = savedLog;
    console.error = savedErr;
    if (savedConfigPath !== undefined)
      process.env.KERVAN_CONFIG_PATH = savedConfigPath;
    else delete process.env.KERVAN_CONFIG_PATH;
    fs.rmSync(tmpDir, { recursive: true, force: true });
  }
});

test("probeProvider checks untruncated catalog past index 25 while capping returned display models (#924)", async () => {
  const catalog = Array.from({ length: 40 }, (_, i) => ({
    id: i === 31 ? "hy4-flash" : `model-${i}`,
  }));
  const hit = await probeProvider(
    { apiType: "openai", apiKey: "sk-test-1234", model: "hy4-flash" },
    { fetchImpl: fakeFetch(200, { data: catalog }) },
  );
  assert.equal(hit.status, "ok");
  assert.equal(hit.models.length, 25);
  assert.equal(hit.modelFound, true);

  const miss = await probeProvider(
    { apiType: "openai", apiKey: "sk-test-1234", model: "missing-model" },
    { fetchImpl: fakeFetch(200, { data: catalog }) },
  );
  assert.equal(miss.models.length, 25);
  assert.equal(miss.modelFound, false);

  const prefixedCatalog = [{ id: "vendor/hy4-flash" }];
  const prefixedHit = await probeProvider(
    { apiType: "openai", apiKey: "sk-test-1234", model: "hy4-flash" },
    { fetchImpl: fakeFetch(200, { data: prefixedCatalog }) },
  );
  assert.equal(prefixedHit.modelFound, true);

  const unparsable = await probeProvider(
    { apiType: "openai", apiKey: "sk-test-1234", model: "hy4-flash" },
    { fetchImpl: fakeFetch(200, { unexpected: true }) },
  );
  assert.equal(unparsable.modelFound, null);
});
