import { strict as assert } from "node:assert";
import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import test from "node:test";
import { configPath as sharedConfigPath } from "baoclaw-ipc/config";
import {
  DEFAULTS,
  defaultConfigPath,
  loadWhatsAppConfig,
  validateAllowFrom,
  watchConfig,
} from "./config.js";

test("defaultConfigPath returns the shared config path", () => {
  assert.equal(defaultConfigPath(), sharedConfigPath());
});

test("loadWhatsAppConfig returns defaults when file does not exist", () => {
  const nonExistentPath = path.join(
    os.tmpdir(),
    `baoclaw-test-missing-${Date.now()}-${Math.random().toString(36).slice(2)}.json`,
  );
  const config = loadWhatsAppConfig(nonExistentPath);
  assert.deepEqual(config, DEFAULTS);
});

test("loadWhatsAppConfig returns defaults when file has no whatsapp section", () => {
  const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), "baoclaw-config-test-"));
  const tmpPath = path.join(tmpDir, "config.json");
  try {
    fs.writeFileSync(tmpPath, JSON.stringify({ telegram: {} }), "utf-8");
    const config = loadWhatsAppConfig(tmpPath);
    assert.deepEqual(config, DEFAULTS);
  } finally {
    fs.rmSync(tmpDir, { recursive: true, force: true });
  }
});

test("loadWhatsAppConfig loads custom whatsapp section merged with defaults", () => {
  const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), "baoclaw-config-test-"));
  const tmpPath = path.join(tmpDir, "config.json");
  try {
    const custom = {
      whatsapp: {
        enabled: true,
        phoneNumber: "+15551234567",
        allowFrom: ["+15551234567", "+15559876543"],
        dmPolicy: "allow",
        maxQueueSize: 50,
      },
    };
    fs.writeFileSync(tmpPath, JSON.stringify(custom), "utf-8");
    const config = loadWhatsAppConfig(tmpPath);

    assert.equal(config.enabled, true);
    assert.equal(config.phoneNumber, "+15551234567");
    assert.deepEqual(config.allowFrom, ["+15551234567", "+15559876543"]);
    assert.equal(config.dmPolicy, "allow");
    assert.equal(config.maxQueueSize, 50);
    // Unspecified fields should take default values
    assert.equal(config.groupPolicy, DEFAULTS.groupPolicy);
    assert.equal(config.reconnectMaxMs, DEFAULTS.reconnectMaxMs);
    assert.equal(config.sharedSessionId, DEFAULTS.sharedSessionId);
    assert.equal(config.mediaEnabled, DEFAULTS.mediaEnabled);
  } finally {
    fs.rmSync(tmpDir, { recursive: true, force: true });
  }
});

test("loadWhatsAppConfig without argument loads default config file", () => {
  const tmpDir = fs.mkdtempSync(
    path.join(os.tmpdir(), "baoclaw-hermetic-test-"),
  );
  const tmpConfig = path.join(tmpDir, "config.json");
  const origEnv = process.env.BAOCLAW_CONFIG;
  try {
    process.env.BAOCLAW_CONFIG = tmpConfig;
    const config = loadWhatsAppConfig();
    assert.equal(typeof config.enabled, "boolean");
    assert.ok(Array.isArray(config.allowFrom));
  } finally {
    if (origEnv !== undefined) {
      process.env.BAOCLAW_CONFIG = origEnv;
    } else {
      delete process.env.BAOCLAW_CONFIG;
    }
    fs.rmSync(tmpDir, { recursive: true, force: true });
  }
});

test("validateAllowFrom filters and keeps only valid E.164 numbers", () => {
  const config = {
    ...DEFAULTS,
    allowFrom: [
      "+14155552671",
      "+905551112233",
      "905551112233",
      "invalid-phone",
      "+1",
      "+1234567890123456", // exceeds 15 digits
      "",
    ],
  };
  assert.deepEqual(validateAllowFrom(config), [
    "+14155552671",
    "+905551112233",
  ]);
});

test("validateAllowFrom returns empty array when allowFrom is empty or has no valid numbers", () => {
  assert.deepEqual(validateAllowFrom({ ...DEFAULTS, allowFrom: [] }), []);
  assert.deepEqual(
    validateAllowFrom({ ...DEFAULTS, allowFrom: ["invalid", "12345"] }),
    [],
  );
});

test("watchConfig triggers onChange on file change after debounce", async () => {
  const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), "baoclaw-watch-test-"));
  const tmpPath = path.join(tmpDir, "config.json");

  const initialData = {
    whatsapp: {
      enabled: false,
      allowFrom: ["+11111111111"],
    },
  };
  fs.writeFileSync(tmpPath, JSON.stringify(initialData), "utf-8");

  let resolveCallback: (cfg: ReturnType<typeof loadWhatsAppConfig>) => void;
  const onChangeCalled = new Promise<ReturnType<typeof loadWhatsAppConfig>>(
    (resolve) => {
      resolveCallback = resolve;
    },
  );

  const watcher = watchConfig(tmpPath, (newConfig) => {
    resolveCallback(newConfig);
  });

  try {
    // Wait slightly before modifying file to ensure watcher is ready
    await new Promise((r) => setTimeout(r, 100));

    const updatedData = {
      whatsapp: {
        enabled: true,
        allowFrom: ["+11111111111", "+22222222222"],
      },
    };
    fs.writeFileSync(tmpPath, JSON.stringify(updatedData), "utf-8");

    const updatedConfig = await Promise.race([
      onChangeCalled,
      new Promise<never>((_, reject) =>
        setTimeout(() => reject(new Error("watchConfig timed out")), 2000),
      ),
    ]);

    assert.equal(updatedConfig.enabled, true);
    assert.deepEqual(updatedConfig.allowFrom, ["+11111111111", "+22222222222"]);
  } finally {
    watcher.close();
    fs.rmSync(tmpDir, { recursive: true, force: true });
  }
});
