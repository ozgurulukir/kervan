import { strict as assert } from "node:assert";
import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import test from "node:test";
import {
  configPath,
  loadConfig,
  saveConfig,
  resolveApiKey,
  maskSecretValues,
  normalizeProfiles,
  syncProfilesToLegacy,
  createDefaultConfig,
  type BaoClawConfig,
} from "./config.js";

test("configPath respects precedence: customPath > BAOCLAW_CONFIG_PATH > BAOCLAW_HOME > default", () => {
  const origConfigPath = process.env.BAOCLAW_CONFIG_PATH;
  const origHome = process.env.BAOCLAW_HOME;

  try {
    // 1. Custom path wins over everything
    process.env.BAOCLAW_CONFIG_PATH = "/env/config.json";
    process.env.BAOCLAW_HOME = "/env/home";
    assert.strictEqual(
      configPath("/custom/my-config.json"),
      "/custom/my-config.json",
    );

    // 2. BAOCLAW_CONFIG_PATH wins over BAOCLAW_HOME
    delete process.env.BAOCLAW_HOME;
    assert.strictEqual(configPath(), "/env/config.json");

    // 3. BAOCLAW_HOME used when BAOCLAW_CONFIG_PATH is not set
    delete process.env.BAOCLAW_CONFIG_PATH;
    process.env.BAOCLAW_HOME = "/env/home";
    assert.strictEqual(configPath(), path.join("/env/home", "config.json"));

    // 4. Default ~/.baoclaw/config.json
    delete process.env.BAOCLAW_HOME;
    const defaultPath = path.join(
      process.env.HOME || process.env.USERPROFILE || os.homedir() || ".",
      ".baoclaw",
      "config.json",
    );
    assert.strictEqual(configPath(), defaultPath);
  } finally {
    if (origConfigPath !== undefined)
      process.env.BAOCLAW_CONFIG_PATH = origConfigPath;
    else delete process.env.BAOCLAW_CONFIG_PATH;
    if (origHome !== undefined) process.env.BAOCLAW_HOME = origHome;
    else delete process.env.BAOCLAW_HOME;
  }
});

test("loadConfig returns default configuration when file does not exist or is corrupt", () => {
  const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), "baoclaw-cfg-test-"));
  try {
    const missingFile = path.join(tmpDir, "missing.json");
    const cfg = loadConfig(missingFile);
    assert.strictEqual(cfg.model, "claude-sonnet-4-20250514");
    assert.strictEqual(cfg.api_type, "anthropic");
    assert.strictEqual(cfg.max_parallel_tools, 8);
    assert.strictEqual(cfg.whatsapp?.enabled, false);

    const corruptFile = path.join(tmpDir, "corrupt.json");
    fs.writeFileSync(corruptFile, "{ bad json: ");
    const corruptCfg = loadConfig(corruptFile);
    assert.strictEqual(corruptCfg.model, "claude-sonnet-4-20250514");
  } finally {
    fs.rmSync(tmpDir, { recursive: true, force: true });
  }
});

test("normalizeProfiles and syncProfilesToLegacy auto-migrate legacy model and fallback_models", () => {
  const cfg = createDefaultConfig();
  cfg.model = "gpt-4o";
  cfg.api_type = "openai";
  cfg.openai_base_url = "https://custom.endpoint/v1";
  cfg.fallback_models = ["gpt-4o-mini", "claude-3-5-sonnet"];
  cfg.model_profiles = {};

  normalizeProfiles(cfg);

  assert.strictEqual(cfg.primary_profile, "primary");
  assert.ok(cfg.model_profiles["primary"]);
  assert.strictEqual(cfg.model_profiles["primary"].model, "gpt-4o");
  assert.strictEqual(cfg.model_profiles["primary"].api_type, "openai");
  assert.strictEqual(
    cfg.model_profiles["primary"].base_url,
    "https://custom.endpoint/v1",
  );

  assert.strictEqual(cfg.fallback_profiles.length, 2);
  assert.strictEqual(cfg.model_profiles["fallback_0"].model, "gpt-4o-mini");
  assert.strictEqual(
    cfg.model_profiles["fallback_1"].model,
    "claude-3-5-sonnet",
  );

  // Modify primary model in profile and sync back
  cfg.model_profiles["primary"].model = "o3-mini";
  syncProfilesToLegacy(cfg);
  assert.strictEqual(cfg.model, "o3-mini");
});

test("loadConfig maps flat and nested gateway configurations consistently", () => {
  const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), "baoclaw-cfg-gw-"));
  try {
    const testFile = path.join(tmpDir, "config.json");
    const raw = {
      model: "test-model",
      telegram: {
        token: "tg-token-123",
        allowedChatIds: [12345, 67890],
      },
      feishu: {
        appId: "cli_123",
        allowedChatIds: ["oc_chat_1", "oc_chat_2"],
      },
      whatsapp: {
        enabled: true,
        phoneNumber: "+1234567890",
        allowFrom: ["+1234567890"],
      },
      web: {
        token: "web-secret-tok",
        host: "0.0.0.0",
        port: 9000,
      },
    };
    fs.writeFileSync(testFile, JSON.stringify(raw));

    const cfg = loadConfig(testFile);
    assert.strictEqual(cfg.telegram?.token, "tg-token-123");
    assert.deepStrictEqual(cfg.telegram?.allowedChatIds, [12345, 67890]);
    assert.deepStrictEqual(cfg.feishu?.allowedChatIds, [
      "oc_chat_1",
      "oc_chat_2",
    ]);
    assert.strictEqual(cfg.whatsapp?.enabled, true);
    assert.strictEqual(cfg.whatsapp?.phoneNumber, "+1234567890");
    assert.strictEqual(cfg.web?.token, "web-secret-tok");
    assert.strictEqual(cfg.web?.host, "0.0.0.0");
    assert.strictEqual(cfg.web?.port, 9000);

    // Gateways container reflects them too
    assert.strictEqual(cfg.gateways.telegram?.token, "tg-token-123");
    assert.strictEqual(cfg.gateways.web?.port, 9000);
  } finally {
    fs.rmSync(tmpDir, { recursive: true, force: true });
  }
});

test("resolveApiKey resolves profile key > legacy config key > provider env vars", () => {
  const origAnthropic = process.env.ANTHROPIC_API_KEY;
  const origOpenAI = process.env.OPENAI_API_KEY;

  try {
    delete process.env.ANTHROPIC_API_KEY;
    delete process.env.OPENAI_API_KEY;

    const cfg = createDefaultConfig();
    cfg.model_profiles = {
      openai_profile: {
        model: "gpt-4o",
        api_type: "openai",
        api_key: "sk-profile-key",
      },
      env_openai_profile: {
        model: "gpt-4o",
        api_type: "openai",
        api_key: null,
      },
      anthropic_profile: {
        model: "claude-sonnet",
        api_type: "anthropic",
        api_key: null,
      },
    };

    // 1. Profile key wins
    assert.strictEqual(resolveApiKey(cfg, "openai_profile"), "sk-profile-key");

    // 2. Legacy top-level key fallback
    cfg.api_key = "sk-legacy-key";
    assert.strictEqual(
      resolveApiKey(cfg, "env_openai_profile"),
      "sk-legacy-key",
    );

    // 3. Provider-specific env vars
    cfg.api_key = null;
    process.env.OPENAI_API_KEY = "sk-env-openai";
    process.env.ANTHROPIC_API_KEY = "sk-env-anthropic";

    assert.strictEqual(
      resolveApiKey(cfg, "env_openai_profile"),
      "sk-env-openai",
    );
    assert.strictEqual(
      resolveApiKey(cfg, "anthropic_profile"),
      "sk-env-anthropic",
    );

    // 4. Missing key returns null
    delete process.env.OPENAI_API_KEY;
    delete process.env.ANTHROPIC_API_KEY;
    assert.strictEqual(resolveApiKey(cfg, "env_openai_profile"), null);
  } finally {
    if (origAnthropic !== undefined)
      process.env.ANTHROPIC_API_KEY = origAnthropic;
    else delete process.env.ANTHROPIC_API_KEY;
    if (origOpenAI !== undefined) process.env.OPENAI_API_KEY = origOpenAI;
    else delete process.env.OPENAI_API_KEY;
  }
});

test("maskSecretValues recursively redacts tokens, secrets, and passwords without mangling short or non-secret fields", () => {
  const payload = {
    model: "claude-3-opus",
    telegram: {
      token: "123456789:ABCDefghIJKlmnOPQ",
      allowedChatIds: [42],
    },
    extra: {
      feishu: {
        app_secret: "supersecretpassword",
        short_token: "short",
      },
    },
    already_masked: "abc****xyz",
    numeric: 12345,
  };

  const masked = maskSecretValues(payload) as any;

  // token > 8 chars masked with head/tail
  assert.strictEqual(masked.telegram.token, "1234****nOPQ");
  assert.deepStrictEqual(masked.telegram.allowedChatIds, [42]);

  // secret > 8 chars
  assert.strictEqual(masked.extra.feishu.app_secret, "supe****word");

  // short token <= 8 chars masked with ****
  assert.strictEqual(masked.extra.feishu.short_token, "****");

  // already masked is preserved
  assert.strictEqual(masked.already_masked, "abc****xyz");

  // non-secrets untouched
  assert.strictEqual(masked.model, "claude-3-opus");
  assert.strictEqual(masked.numeric, 12345);
});

test("saveConfig atomically writes file with 0600 permissions on Unix", () => {
  const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), "baoclaw-cfg-save-"));
  try {
    const filePath = path.join(tmpDir, "config.json");
    const cfg = createDefaultConfig();
    cfg.model = "saved-model-name";
    cfg.max_parallel_tools = 16;

    saveConfig(cfg, filePath);

    assert.ok(fs.existsSync(filePath));
    if (process.platform !== "win32") {
      const stat = fs.statSync(filePath);
      // Mode 0o600: owner read + write only
      assert.strictEqual(stat.mode & 0o777, 0o600);
    }

    const reloaded = loadConfig(filePath);
    assert.strictEqual(reloaded.model, "saved-model-name");
    assert.strictEqual(reloaded.max_parallel_tools, 16);
  } finally {
    fs.rmSync(tmpDir, { recursive: true, force: true });
  }
});

test("loadConfig maps telegram.escalationChatId with safe-integer validation", () => {
  const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), "baoclaw-cfg-esc-"));
  try {
    const filePath = path.join(tmpDir, "config.json");

    fs.writeFileSync(
      filePath,
      JSON.stringify({ telegram: { escalationChatId: 777 } }),
    );
    assert.strictEqual(loadConfig(filePath).telegram?.escalationChatId, 777);

    // Malformed values fall back to null (first-allowed-chat semantics).
    fs.writeFileSync(
      filePath,
      JSON.stringify({ telegram: { escalationChatId: "nope" } }),
    );
    assert.strictEqual(loadConfig(filePath).telegram?.escalationChatId, null);

    // Absent knob defaults to null.
    fs.writeFileSync(filePath, JSON.stringify({ telegram: { token: "t" } }));
    assert.strictEqual(loadConfig(filePath).telegram?.escalationChatId, null);
  } finally {
    fs.rmSync(tmpDir, { recursive: true, force: true });
  }
});
