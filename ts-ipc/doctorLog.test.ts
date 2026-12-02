import assert from "node:assert/strict";
import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import { describe, it } from "node:test";
import { formatDaemonLogSummary } from "./cli/doctor.js";

describe("doctor daemon log sink reporting (#813)", () => {
  it("reports systemd journal when log_sink is journal", () => {
    const line = formatDaemonLogSummary(
      {
        log_sink: "journal",
        log_path: null,
        log_bytes: null,
        log_rotated_at: null,
      },
      "/tmp/fallback/daemon.log",
    );
    assert.match(line, /systemd journal/);
    assert.match(line, /journalctl --user -u kervan\.service/);
  });

  it("reports rotated file path, byte size, and rotation timestamp from health", () => {
    const line = formatDaemonLogSummary(
      {
        log_sink: "file",
        log_path: "/home/op/.kervan/logs/daemon.log",
        log_bytes: 2048,
        log_rotated_at: "2026-12-01T10:00:00Z",
      },
      "/unused",
    );
    assert.match(
      line,
      /\/home\/op\/\.kervan\/logs\/daemon\.log \(2\.0 KB\), rotated 2026-12-01T10:00:00Z/,
    );
  });

  it("falls back to reading state-root daemon.log size when daemon is stopped", () => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "kervan-doc-log-"));
    try {
      const logFile = path.join(dir, "daemon.log");
      fs.writeFileSync(logFile, "a".repeat(1024), "utf8");
      const line = formatDaemonLogSummary(null, logFile);
      assert.match(line, /\(1\.0 KB\)/);
    } finally {
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });

  it("handles missing state root cleanly without probing cwd", () => {
    const line = formatDaemonLogSummary(null, "");
    assert.match(line, /no state root/);
  });

  it("does not report stale fallback daemon.log when live daemon logs to stderr", () => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "kervan-doc-stderr-"));
    try {
      const staleFile = path.join(dir, "daemon.log");
      fs.writeFileSync(staleFile, "stale", "utf8");
      const line = formatDaemonLogSummary(
        {
          log_sink: "stderr",
          log_path: null,
          log_bytes: null,
          log_rotated_at: null,
        },
        staleFile,
      );
      assert.equal(line, "stderr (no file path)");
    } finally {
      fs.rmSync(dir, { recursive: true, force: true });
    }
  });
});
