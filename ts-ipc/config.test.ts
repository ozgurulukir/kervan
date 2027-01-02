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
  normalizeProfiles,
  syncProfilesToLegacy,
  createDefaultConfig,
} from "./config.js";
import { maskSecretValues } from "./mask.js";

test("configPath respects precedence: customPath > KERVAN_CONFIG_PATH > KERVAN_HOME > default", () => {
  const origConfigPath = process.env.KERVAN_CONFIG_PATH;
  const origHome = process.env.KERVAN_HOME;

  try {
    // 1. Custom path wins over everything
    process.env.KERVAN_CONFIG_PATH = "/env/config.json";
    process.env.KERVAN_HOME = "/env/home";
    assert.strictEqual(
      configPath("/custom/my-config.json"),
      "/custom/my-config.json",
    );

    // 2. KERVAN_CONFIG_PATH wins over KERVAN_HOME
    delete process.env.KERVAN_HOME;
    assert.strictEqual(configPath(), "/env/config.json");

    // 3. KERVAN_HOME used when KERVAN_CONFIG_PATH is not set
    delete process.env.KERVAN_CONFIG_PATH;
    process.env.KERVAN_HOME = "/env/home";
    assert.strictEqual(configPath(), path.join("/env/home", "config.json"));

    // 4. Default ~/.kervan/config.json — exactly the resolver's own rule
    // (trimmed HOME, else trimmed USERPROFILE, else the empty sentinel), with
    // no `os.homedir()` and no `.` fallback (#669).
    delete process.env.KERVAN_HOME;
    const userHome =
      process.env.HOME?.trim() || process.env.USERPROFILE?.trim();
    assert.strictEqual(
      configPath(),
      userHome ? path.join(userHome, ".kervan", "config.json") : "",
    );
  } finally {
    if (origConfigPath !== undefined)
      process.env.KERVAN_CONFIG_PATH = origConfigPath;
    else delete process.env.KERVAN_CONFIG_PATH;
    if (origHome !== undefined) process.env.KERVAN_HOME = origHome;
    else delete process.env.KERVAN_HOME;
  }
});

test("loadConfig returns default configuration when file does not exist", () => {
  const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), "kervan-cfg-test-"));
  try {
    const missingFile = path.join(tmpDir, "missing.json");
    const cfg = loadConfig(missingFile);
    assert.strictEqual(cfg.model, "claude-sonnet-4-20250514");
    assert.strictEqual(cfg.api_type, "anthropic");
    assert.strictEqual(cfg.max_parallel_tools, 8);
    assert.strictEqual(cfg.whatsapp?.enabled, false);
  } finally {
    fs.rmSync(tmpDir, { recursive: true, force: true });
  }
});

test("loadConfig falls back to defaults on corrupt JSON (#554)", () => {
  const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), "kervan-cfg-test-"));
  try {
    const corruptFile = path.join(tmpDir, "corrupt.json");
    fs.writeFileSync(corruptFile, "{ bad json: ");
    const cfg = loadConfig(corruptFile);
    assert.strictEqual(cfg.model, "claude-sonnet-4-20250514");
    assert.strictEqual(cfg.api_type, "anthropic");
    assert.strictEqual(cfg.max_parallel_tools, 8);

    // A syntactically valid but non-object document is treated the same way.
    fs.writeFileSync(corruptFile, "[]");
    const cfgArray = loadConfig(corruptFile);
    assert.strictEqual(cfgArray.model, "claude-sonnet-4-20250514");
  } finally {
    fs.rmSync(tmpDir, { recursive: true, force: true });
  }
});

test("loadConfig strict mode throws on corrupt JSON for overwrite guards (#554)", () => {
  const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), "kervan-cfg-test-"));
  try {
    const corruptFile = path.join(tmpDir, "corrupt.json");
    fs.writeFileSync(corruptFile, "{ bad json: ");
    assert.throws(() => loadConfig(corruptFile, { strict: true }), SyntaxError);
  } finally {
    fs.rmSync(tmpDir, { recursive: true, force: true });
  }
});

test("createDefaultConfig defaults match the daemon's authoritative config values", () => {
  const cfg = createDefaultConfig();
  // The daemon owns these knobs (config.rs / docs/configuration/README.md). Persisting
  // a smaller value here would silently tighten its caps on the next load.
  assert.equal(cfg.tool_output_threshold_chars, 200_000);
  assert.equal(cfg.project_instructions_max_total_bytes, 16 * 1024);
  assert.equal(cfg.project_instructions_max_file_bytes, 32 * 1024);
  assert.equal(cfg.bash_max_timeout_ms, 600_000);
  assert.equal(cfg.mcp_startup_timeout_secs, 10);
  assert.equal(cfg.mcp_max_restarts, 10);
  assert.equal(cfg.network.api_timeout_secs, 300);
  assert.equal(cfg.image.model, "cogview-4-250304");
  assert.equal(cfg.memory.decay_rate, 0.99);
  // "fail" is not a ConflictPolicy variant; persisting it makes the daemon's
  // serde parse fail and silently reset the whole config, including secrets.
  assert.equal(cfg.catalog.conflict_policy, "keep_both");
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
  const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), "kervan-cfg-gw-"));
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

test("loadConfig preserves gateways.web.allowed_roots even when top-level web exists (#936)", () => {
  const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), "kervan-cfg-roots-"));
  try {
    const testFile = path.join(tmpDir, "config.json");
    fs.writeFileSync(
      testFile,
      JSON.stringify({
        web: { token: "tok" },
        gateways: { web: { allowed_roots: ["/srv/work"] } },
      }),
    );
    const cfg = loadConfig(testFile);
    assert.strictEqual(cfg.web?.token, "tok");
    assert.deepStrictEqual(cfg.web?.allowed_roots, ["/srv/work"]);
    assert.deepStrictEqual(cfg.gateways.web?.allowed_roots, ["/srv/work"]);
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

test("resolveApiKey does not fall back to the other provider's env var (#1505)", () => {
  const origAnthropic = process.env.ANTHROPIC_API_KEY;
  const origOpenAI = process.env.OPENAI_API_KEY;

  try {
    const cfg = createDefaultConfig();
    cfg.api_key = null;
    cfg.model_profiles = {
      openai_profile: {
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

    // Only the other provider's key is set: must not leak across providers.
    delete process.env.OPENAI_API_KEY;
    process.env.ANTHROPIC_API_KEY = "sk-env-anthropic";
    assert.strictEqual(resolveApiKey(cfg, "openai_profile"), null);

    delete process.env.ANTHROPIC_API_KEY;
    process.env.OPENAI_API_KEY = "sk-env-openai";
    assert.strictEqual(resolveApiKey(cfg, "anthropic_profile"), null);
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
    // Credential-shaped value under a NON-secret key: masked by shape (#465).
    carried: "sk-abcdefghijklmnopqrstuv",
    numeric: 12345,
  };

  const masked = maskSecretValues(payload) as any;

  // token (27 chars) reveals 2 chars per side, only 4 total (#465).
  assert.strictEqual(masked.telegram.token, "12" + "*".repeat(23) + "PQ");
  assert.deepStrictEqual(masked.telegram.allowedChatIds, [42]);

  // secret (19 chars) reveals 2 chars per side.
  assert.strictEqual(
    masked.extra.feishu.app_secret,
    "su" + "*".repeat(15) + "rd",
  );

  // short token (< 12 chars) masked with a full-length star mask.
  assert.strictEqual(masked.extra.feishu.short_token, "*****");

  // A non-credential value under a non-secret key is untouched; the
  // no-marker-short-circuit property of the mask itself is pinned in
  // mask.test.ts.
  assert.strictEqual(masked.already_masked, "abc****xyz");

  // masked by value shape, not by property name (#465).
  assert.strictEqual(masked.carried, "sk" + "*".repeat(21) + "uv");

  // non-secrets untouched
  assert.strictEqual(masked.model, "claude-3-opus");
  assert.strictEqual(masked.numeric, 12345);
});

test("saveConfig atomically writes file with 0600 permissions on Unix", () => {
  const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), "kervan-cfg-save-"));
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
  const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), "kervan-cfg-esc-"));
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

test("saveConfig writes with 0o600 mode immediately and leaves no temp files (#528)", () => {
  const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), "kervan-cfg-temp-"));
  try {
    const filePath = path.join(tmpDir, "config.json");
    const cfg = createDefaultConfig();
    saveConfig(cfg, filePath);

    // Verify no leftover .tmp files
    const remainingFiles = fs.readdirSync(tmpDir);
    assert.deepStrictEqual(remainingFiles, ["config.json"]);

    if (process.platform !== "win32") {
      const stat = fs.statSync(filePath);
      assert.strictEqual(stat.mode & 0o777, 0o600);
    }
  } finally {
    fs.rmSync(tmpDir, { recursive: true, force: true });
  }
});

test("loadConfig preserves a configured feishu.allowedUserIds allowlist", () => {
  const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), "kervan-cfg-feishu-"));
  try {
    const filePath = path.join(tmpDir, "config.json");
    fs.writeFileSync(
      filePath,
      JSON.stringify({
        feishu: {
          appId: "cli_123",
          appSecret: "secret",
          allowedChatIds: ["oc_chat_1"],
          // Non-string entries are dropped, matching the chat-id filter.
          allowedUserIds: ["ou_user_1", "ou_user_2", 42],
          allowAnySender: true,
        },
      }),
    );

    const cfg = loadConfig(filePath);
    assert.deepStrictEqual(cfg.feishu?.allowedUserIds, [
      "ou_user_1",
      "ou_user_2",
    ]);
    // Empty list keeps the legacy "allow all" behavior.
    assert.deepStrictEqual(createDefaultConfig().feishu?.allowedUserIds, []);

    // A daemon save/load round trip must not drop the operator's allowlist.
    saveConfig(cfg, filePath);
    const reloaded = loadConfig(filePath);
    assert.deepStrictEqual(reloaded.feishu?.allowedUserIds, [
      "ou_user_1",
      "ou_user_2",
    ]);
    assert.strictEqual(
      reloaded.gateways.feishu?.allowedUserIds?.[0],
      "ou_user_1",
    );
  } finally {
    fs.rmSync(tmpDir, { recursive: true, force: true });
  }
});

/**
 * Regression (#669): with no state root the config path is the empty sentinel,
 * so no cwd-relative `./.kervan/config.json` can become authoritative and no
 * write can land in the process cwd.
 */
test("no state root: config path is the empty sentinel and saving refuses", () => {
  const orig = {
    home: process.env.HOME,
    userprofile: process.env.USERPROFILE,
    kervan: process.env.KERVAN_HOME,
    configPath: process.env.KERVAN_CONFIG_PATH,
  };
  const restore = (key: string, value: string | undefined) => {
    if (value === undefined) delete process.env[key];
    else process.env[key] = value;
  };
  try {
    // Blank values mean unset, not "the current directory" (#181/#669).
    process.env.HOME = "   ";
    process.env.USERPROFILE = "";
    process.env.KERVAN_HOME = "";
    delete process.env.KERVAN_CONFIG_PATH;

    assert.strictEqual(configPath(), "");
    // Reads stay resilient: no global config, so defaults apply.
    assert.doesNotThrow(() => loadConfig());
    // Writes fail loudly instead of seeding `./config.json` in the cwd.
    assert.throws(() => saveConfig(createDefaultConfig()), /No state root/);
    // An explicit custom path is still honored — the sentinel is only the
    // implicit-resolution outcome.
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "kervan-cfg-"));
    try {
      const custom = path.join(dir, "explicit.json");
      saveConfig(createDefaultConfig(), custom);
      assert.ok(fs.existsSync(custom));
    } finally {
      fs.rmSync(dir, { recursive: true, force: true });
    }
  } finally {
    restore("HOME", orig.home);
    restore("USERPROFILE", orig.userprofile);
    restore("KERVAN_HOME", orig.kervan);
    restore("KERVAN_CONFIG_PATH", orig.configPath);
  }
});
