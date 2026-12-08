import assert from "node:assert/strict";
import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import { describe, test } from "node:test";
import {
  formatConfigPathDivergence,
  formatTrustGateSummary,
  runDoctor,
} from "./doctor.js";

describe("formatTrustGateSummary", () => {
  test("reports config-file (not live) enabled and shadow-mode states clearly", () => {
    const enabled = formatTrustGateSummary(true);
    const disabled = formatTrustGateSummary(false);
    assert.match(enabled, /Trust Gate \(config file\): .*enabled/);
    assert.doesNotMatch(enabled, /shadow mode/);
    assert.match(
      disabled,
      /Trust Gate \(config file\): .*disabled \(shadow mode\)/,
    );
  });
});

describe("formatConfigPathDivergence", () => {
  test("warns only when doctor and the daemon read different files", () => {
    const local = path.join(os.tmpdir(), "doctor", "config.json");
    assert.equal(formatConfigPathDivergence(local, undefined), null);
    assert.equal(formatConfigPathDivergence(local, ""), null);
    assert.equal(formatConfigPathDivergence(local, local), null);
    const warning = formatConfigPathDivergence(
      local,
      path.join(os.tmpdir(), "daemon", "config.json"),
    );
    assert.match(warning ?? "", /Config Path:.*divergent/);
    assert.match(warning ?? "", /doctor reads/);
    assert.match(warning ?? "", /daemon uses/);
  });

  test("case-only path differences do not warn on win32", (t) => {
    if (process.platform !== "win32")
      return t.skip("case-sensitive filesystem");
    const local = path.join(os.tmpdir(), "doctor", "Config.json");
    assert.equal(
      formatConfigPathDivergence(local, local.toLowerCase()),
      null,
      "Windows paths are case-insensitive",
    );
  });
});

describe("runDoctor strict config handling", () => {
  test("invalid JSON alone fails doctor, with credentials and binary healthy", async () => {
    const tmp = fs.mkdtempSync(path.join(os.tmpdir(), "kervan-doctor-test-"));
    const prevHome = process.env.KERVAN_HOME;
    const prevConfigPath = process.env.KERVAN_CONFIG_PATH;
    const prevCoreBin = process.env.KERVAN_CORE_BIN;
    const prevSock = process.env.KERVAN_DAEMON_SOCKET;
    const prevXdg = process.env.XDG_RUNTIME_DIR;
    const prevAnthropic = process.env.ANTHROPIC_API_KEY;
    const prevOpenAi = process.env.OPENAI_API_KEY;
    const origLog = console.log;
    const lines: string[] = [];
    console.log = (...args: unknown[]) => {
      lines.push(args.map(String).join(" "));
    };
    try {
      const binary = path.join(tmp, "core-bin");
      fs.writeFileSync(binary, "");
      if (process.platform !== "win32") fs.chmodSync(binary, 0o755);

      process.env.KERVAN_HOME = tmp;
      delete process.env.KERVAN_CONFIG_PATH;
      process.env.KERVAN_CORE_BIN = binary;
      process.env.KERVAN_DAEMON_SOCKET = path.join(tmp, "missing.sock");
      process.env.XDG_RUNTIME_DIR = tmp;
      // Healthy credentials: the false verdict must come from invalid JSON,
      // not from a missing API key (#942 follow-up).
      process.env.ANTHROPIC_API_KEY = "sk-doctor-invalid-json-test";
      delete process.env.OPENAI_API_KEY;
      fs.writeFileSync(path.join(tmp, "config.json"), "{ invalid json", "utf8");

      const ok = await runDoctor(false);
      const output = lines.join("\n");
      assert.equal(ok, false);
      assert.match(output, /Config File:.*Invalid JSON/);
      assert.match(output, /API Credentials:.*Configured/);
      assert.doesNotMatch(output, /Rust Core Binary:.*(Not found|✗)/);
      assert.doesNotMatch(output, /API Credentials:.*Missing/);
      assert.doesNotMatch(output, /Trust Gate:/);
      assert.match(output, /Status: Some essential checks failed/);
    } finally {
      console.log = origLog;
      if (prevHome === undefined) delete process.env.KERVAN_HOME;
      else process.env.KERVAN_HOME = prevHome;
      if (prevConfigPath === undefined) delete process.env.KERVAN_CONFIG_PATH;
      else process.env.KERVAN_CONFIG_PATH = prevConfigPath;
      if (prevCoreBin === undefined) delete process.env.KERVAN_CORE_BIN;
      else process.env.KERVAN_CORE_BIN = prevCoreBin;
      if (prevSock === undefined) delete process.env.KERVAN_DAEMON_SOCKET;
      else process.env.KERVAN_DAEMON_SOCKET = prevSock;
      if (prevXdg === undefined) delete process.env.XDG_RUNTIME_DIR;
      else process.env.XDG_RUNTIME_DIR = prevXdg;
      if (prevAnthropic === undefined) delete process.env.ANTHROPIC_API_KEY;
      else process.env.ANTHROPIC_API_KEY = prevAnthropic;
      if (prevOpenAi === undefined) delete process.env.OPENAI_API_KEY;
      else process.env.OPENAI_API_KEY = prevOpenAi;
      fs.rmSync(tmp, { recursive: true, force: true });
    }
  });
});
