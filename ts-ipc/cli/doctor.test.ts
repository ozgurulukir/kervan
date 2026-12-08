import assert from "node:assert/strict";
import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import { describe, test } from "node:test";
import { formatTrustGateSummary, runDoctor } from "./doctor.js";

describe("formatTrustGateSummary", () => {
  test("reports enabled and shadow-mode disabled states clearly", () => {
    const enabled = formatTrustGateSummary(true);
    const disabled = formatTrustGateSummary(false);
    assert.match(enabled, /Trust Gate: .*enabled/);
    assert.doesNotMatch(enabled, /shadow mode/);
    assert.match(disabled, /Trust Gate: .*disabled \(shadow mode\)/);
  });
});

describe("runDoctor strict config handling", () => {
  test("fails cleanly on invalid JSON instead of reporting fallback defaults", async () => {
    const tmp = fs.mkdtempSync(path.join(os.tmpdir(), "kervan-doctor-test-"));
    const prevHome = process.env.KERVAN_HOME;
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
      process.env.KERVAN_HOME = tmp;
      process.env.KERVAN_DAEMON_SOCKET = path.join(tmp, "missing.sock");
      process.env.XDG_RUNTIME_DIR = tmp;
      delete process.env.ANTHROPIC_API_KEY;
      delete process.env.OPENAI_API_KEY;
      fs.writeFileSync(path.join(tmp, "config.json"), "{ invalid json", "utf8");

      const ok = await runDoctor(false);
      const output = lines.join("\n");
      assert.equal(ok, false);
      assert.match(output, /Config File:.*Invalid JSON/);
      assert.doesNotMatch(output, /Trust Gate:/);
    } finally {
      console.log = origLog;
      if (prevHome === undefined) delete process.env.KERVAN_HOME;
      else process.env.KERVAN_HOME = prevHome;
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
