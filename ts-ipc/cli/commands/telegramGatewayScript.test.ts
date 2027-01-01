/** Hermetic candidate-resolution tests for `/telegram start` (#1192). */
import * as assert from "node:assert/strict";
import * as fs from "node:fs";
import * as path from "node:path";
import { describe, it } from "node:test";
import { fileURLToPath, pathToFileURL } from "node:url";
import {
  CoreBinaryError,
  type BinaryStat,
  verifyCoreBinary,
} from "../../coreBinary.js";
import {
  scriptDirFromModuleUrl,
  selectTelegramGatewayScript,
  telegramGatewayCandidates,
} from "./telegramGatewayScript.js";

const HOME = "/opt/kervan-home";
const SCRIPT_DIR = "/opt/kervan/ts-ipc/cli/commands";
const CWD = "/untrusted/checkout";
const UID = 1000;
const CWD_SCRIPT = path.join(CWD, "gateways", "telegram", "src", "gateway.ts");
const HOME_SCRIPT = path.join(
  HOME,
  "gateways",
  "telegram",
  "src",
  "gateway.ts",
);

function stats(overrides: Partial<BinaryStat> = {}): BinaryStat {
  return {
    isFile: () => true,
    isSymbolicLink: () => false,
    uid: UID,
    mode: 0o755,
    ...overrides,
  };
}

function resolveWith(env: NodeJS.ProcessEnv) {
  return selectTelegramGatewayScript({
    homeDir: HOME,
    scriptDir: SCRIPT_DIR,
    cwd: CWD,
    env,
    exists: (p) => p === CWD_SCRIPT,
  });
}

describe("telegram gateway script candidate gating (#1192)", () => {
  it("refuses a planted cwd script by default", () => {
    const candidates = telegramGatewayCandidates({
      homeDir: HOME,
      scriptDir: SCRIPT_DIR,
      cwd: CWD,
      env: {},
    });
    assert.equal(candidates.includes(CWD_SCRIPT), false);
    assert.equal(resolveWith({}), HOME_SCRIPT);
  });

  it("reaches the cwd script only under KERVAN_DEV_WORKSPACE_BIN", () => {
    const candidates = telegramGatewayCandidates({
      homeDir: HOME,
      scriptDir: SCRIPT_DIR,
      cwd: CWD,
      env: { KERVAN_DEV_WORKSPACE_BIN: "1" },
    });
    assert.equal(candidates.includes(CWD_SCRIPT), true);
    assert.equal(resolveWith({ KERVAN_DEV_WORKSPACE_BIN: "1" }), CWD_SCRIPT);
  });

  it("still verifies the opted-in cwd script before spawn", () => {
    const opts = {
      uid: UID,
      platform: "linux" as const,
      stat: (p: string) => (p === CWD_SCRIPT ? stats({ mode: 0o775 }) : null),
    };
    assert.throws(() => verifyCoreBinary(CWD_SCRIPT, opts), CoreBinaryError);
    verifyCoreBinary(CWD_SCRIPT, {
      ...opts,
      stat: () => stats(),
    });
  });

  it("keeps the installed candidate ahead of a dev-workspace script", () => {
    const selected = selectTelegramGatewayScript({
      homeDir: HOME,
      scriptDir: SCRIPT_DIR,
      cwd: CWD,
      env: { KERVAN_DEV_WORKSPACE_BIN: "1" },
      exists: () => true,
    });
    assert.equal(selected, HOME_SCRIPT);
  });

  it("decodes percent-encoded characters in the module path (#1524)", () => {
    // URL.pathname keeps %20/%23/%25, so an install under such a directory
    // resolved a scriptDir that never exists on disk.
    const installDir = path.resolve(
      "My Projects",
      "kervan#100%",
      "ts-ipc",
      "cli",
      "commands",
    );
    const moduleUrl = pathToFileURL(path.join(installDir, "telegram.ts"));
    assert.equal(scriptDirFromModuleUrl(moduleUrl), installDir);
    assert.equal(scriptDirFromModuleUrl(moduleUrl.href), installDir);
  });

  it("wires the helper and the pre-spawn verification into the command", () => {
    const source = fs.readFileSync(
      fileURLToPath(new URL("./telegram.ts", import.meta.url)),
      "utf8",
    );
    assert.match(source, /selectTelegramGatewayScript\(/);
    assert.match(source, /scriptDirFromModuleUrl\(import\.meta\.url\)/);
    assert.doesNotMatch(source, /\.pathname/);
    assert.match(source, /verifyCoreBinary\(gatewayScript\)/);
    assert.doesNotMatch(source, /process\.cwd\(\), "gateways"/);
  });
});
