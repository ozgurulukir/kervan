import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { describe, it } from "node:test";
import { fileURLToPath } from "node:url";
import { formatDiagReport, parseDiagTimeout } from "./cli/diag.js";

const HERE = path.dirname(fileURLToPath(import.meta.url));

describe("kervan diag CLI helper (#806)", () => {
  it("parses --timeout in both forms and rejects invalid values", () => {
    assert.equal(parseDiagTimeout([]), 2500);
    assert.equal(parseDiagTimeout(["--timeout", "500"]), 500);
    assert.equal(parseDiagTimeout(["--timeout=1200", "--json"]), 1200);
    assert.equal(parseDiagTimeout(["--timeout", "0"]), null);
    assert.equal(parseDiagTimeout(["--timeout", "2147483648"]), null);
    assert.equal(parseDiagTimeout(["--timeout", "abc"]), null);
    assert.equal(parseDiagTimeout(["--timeout"]), null);
  });

  it("formats process metrics, stall ring, crash summary, and local socket", () => {
    const out = formatDiagReport({
      health: {
        uptime_s: 95,
        version: "2026.11.7",
        live_sessions: 2,
        attached_clients: 1,
        last_crash: null,
        crash_artifacts: 0,
        pruned_total: 0,
        last_prune_at: null,
        stalled_sessions: 1,
        recent_stalls: [
          {
            timestamp: "2026-12-01T12:00:00Z",
            session_id: "home",
            stalled_secs: 305,
            model: "claude-sonnet",
          },
        ],
        process: {
          pid: 4242,
          rss_bytes: 100 * 1024 * 1024,
          cpu_secs: 12.5,
          open_fds: 24,
          threads: 6,
          cpu_pct: 0.7,
          loop_lag_ms: 2,
          loop_lag_p99_ms: 3,
          runtime_starved: false,
        },
      },
      local: {
        platform: "linux",
        arch: "x64",
        pid: 999,
        socket: "/run/user/1000/kervan.sock",
      },
    });
    assert.match(out, /Stalled sessions: 1/);
    assert.match(
      out,
      /rss 100\.0MiB · cpu 12\.5s \(0\.7%\) · fds 24 · threads 6 · lag p99 3ms · starved no/,
    );
    assert.match(
      out,
      /Latest stall: 2026-12-01T12:00:00Z · home \(305s model silence\)/,
    );
    assert.match(out, /Local: linux\/x64 · daemon pid 4242 · cli pid 999/);
  });

  it("strips ASCII control characters from daemon-supplied strings", () => {
    const dirty = formatDiagReport({
      health: {
        uptime_s: 12,
        version: "2026.11\x1b[31m",
        live_sessions: 1,
        attached_clients: 0,
        last_crash: {
          timestamp: "2026-12-01T12:00:00Z",
          pid: 42,
          version: "2026.11",
          message: "panic\r\nforged line",
        },
        crash_artifacts: 1,
        pruned_total: 0,
        last_prune_at: null,
      },
      local: { platform: "linux", arch: "x64", pid: 1, socket: "/tmp/s.sock" },
    });
    assert.ok(!dirty.includes("\x1b"));
    assert.ok(!dirty.includes("\r"));
    assert.match(dirty, /panic forged line/);
  });

  it("renders Latest stall model and per-session models (#925)", () => {
    const out = formatDiagReport({
      health: {
        uptime_s: 10,
        version: "2026.12.0",
        live_sessions: 2,
        attached_clients: 1,
        last_crash: null,
        crash_artifacts: 0,
        pruned_total: 0,
        last_prune_at: null,
        recent_stalls: [
          {
            timestamp: "2026-12-07T00:00:00Z",
            session_id: "home",
            stalled_secs: 60,
            model: "hy4-flash",
          },
        ],
        session_models: [
          {
            session_id: "home",
            kind: "home",
            model: "deepseek-v4.1-flash",
            turn_busy: false,
          },
          {
            session_id: "794f-default",
            kind: "user",
            model: "hy4-flash",
            turn_busy: true,
          },
        ],
      },
      local: { platform: "linux", arch: "x64", pid: 1, socket: "/tmp/s.sock" },
    });
    assert.match(out, /Latest stall: .* · model hy4-flash/);
    assert.match(out, /Session: home \(home\) · model deepseek-v4\.1-flash/);
    assert.match(
      out,
      /Session: 794f-default \(user\) · model hy4-flash · busy/,
    );
  });

  it("uses pre-handshake health RPC without calling initialize", () => {
    const src = fs.readFileSync(path.join(HERE, "cli", "diag.ts"), "utf8");
    assert.ok(!src.includes('"initialize"'));
    assert.ok(!src.includes("'initialize'"));
    assert.ok(src.includes('"health"'));
  });
});
