/**
 * `kervan status` rendering (#807).
 *
 * The command itself needs a socket, so what is asserted here is the part that
 * decides what the operator reads: the crash line is the whole point of the
 * command, and a payload without a crash must say so rather than print nothing.
 */
import assert from "node:assert/strict";
import { test } from "node:test";
import { formatStatus, formatUptime } from "./cli/status.js";
import type { HealthResult } from "./protocol/payloads.js";

function health(overrides: Partial<HealthResult> = {}): HealthResult {
  return {
    uptime_s: 13_320,
    version: "2026.11.7",
    live_sessions: 2,
    attached_clients: 1,
    pruned_total: 0,
    last_prune_at: null,
    last_crash: null,
    crash_artifacts: 0,
    scan_truncated: false,
    ...overrides,
  };
}

test("uptime is rendered in the largest useful unit", () => {
  assert.equal(formatUptime(0), "0s");
  assert.equal(formatUptime(59), "59s");
  assert.equal(formatUptime(60), "1m");
  assert.equal(formatUptime(3_599), "59m");
  assert.equal(formatUptime(3_600), "1h");
  assert.equal(formatUptime(86_400 * 3), "3d");
});

test("a clean daemon says there was no crash", () => {
  const text = formatStatus(health());
  assert.match(text, /Daemon: up 3h/);
  assert.match(text, /v2026\.11\.7/);
  assert.match(text, /2 sessions live, 1 clients attached/);
  assert.match(text, /Last crash: none on record/);
});

test("the last crash names its time, pid, version and message", () => {
  const text = formatStatus(
    health({
      last_crash: {
        timestamp: "2026-11-30T21:06:50+00:00",
        pid: 4242,
        version: "2026.11.7",
        message: "deliberate crash",
      },
      crash_artifacts: 2,
    }),
  );
  assert.match(text, /Last crash: 2026-11-30T21:06:50\+00:00 · pid 4242/);
  assert.match(text, /deliberate crash/);
  assert.match(text, /2 crash artifact\(s\) on disk/);
  assert.doesNotMatch(
    text,
    /not reported before/,
    "the journal says whether a crash is news; the counter was a second, worse answer",
  );
});

test("retention counters appear only when there is something to count", () => {
  // Retention noise on a fresh daemon would be a line of zeros every time.
  assert.doesNotMatch(formatStatus(health()), /Retention:/);
  const text = formatStatus(
    health({ pruned_total: 7, last_prune_at: "2026-11-30T06:00:00+00:00" }),
  );
  assert.match(
    text,
    /Retention: 7 archived \(last 2026-11-30T06:00:00\+00:00\)/,
  );
});

test("crash fields are flattened, so an artifact cannot forge report lines", () => {
  // The fields come from a file on disk, and a panic can quote operator input.
  // The daemon caps each to one line; the display boundary must not
  // re-introduce the rest.
  const text = formatStatus(
    health({
      last_crash: {
        timestamp: "2026-11-30T21:06:50+00:00\nFAKE: forged timestamp",
        pid: 1,
        version: "2026.11.7\nFAKE: forged version",
        message: "first line only\nLast crash: none on record",
      },
    }),
  );
  const lines = text.split("\n");
  assert.equal(
    lines.filter((line) => line.includes("first line only")).length,
    1,
  );
  assert.equal(
    lines.filter((line) => line.startsWith("Last crash:")).length,
    1,
    "exactly one crash line, however many the fields tried to inject",
  );
  assert.ok(!text.includes("FAKE"));
  assert.ok(!text.includes("Last crash: none on record"));
});

test("control characters cannot repaint a crash line", () => {
  // `\n` is not the only line breaker: a bare ESC, a vertical tab or a U+2028
  // separator repaints a terminal just as effectively.
  const text = formatStatus(
    health({
      last_crash: {
        timestamp: "2026-11-30T21:06:50+00:00",
        pid: 1,
        version: "2026.11.7",
        message: "visible\u001b[2Khidden\u2028FORGED",
      },
    }),
  );
  assert.ok(!text.includes("\u001b"), "no raw escape sequence");
  assert.ok(!text.includes("\u2028"), "no line separator");
  assert.ok(!text.includes("hidden"));
  assert.ok(!text.includes("FORGED"));
});

test("a daemon that predates crash reporting is not reported as crash-free", () => {
  // Absent keys mean "this daemon cannot answer", not "nothing crashed".
  const oldDaemon = {
    uptime_s: 5,
    version: "2026.11.6",
    live_sessions: 0,
    attached_clients: 0,
    pruned_total: 0,
    last_prune_at: null,
  } as unknown as HealthResult;
  const text = formatStatus(oldDaemon);
  assert.match(text, /not reported by this daemon/);
  assert.doesNotMatch(text, /none on record/);
});

test("bidi and zero-width format controls are stripped from crash fields (#821)", () => {
  const text = formatStatus(
    health({
      last_crash: {
        timestamp: "2026-11-30T21:06:50+00:00",
        pid: 1,
        version: "2026.11.7",
        message: "bad\u202Eevil\u202C\u200B\u2066spoof\u2069",
      },
    }),
  );
  assert.ok(!text.includes("\u202E"));
  assert.ok(!text.includes("\u202C"));
  assert.ok(!text.includes("\u200B"));
  assert.ok(!text.includes("\u2066"));
  assert.ok(!text.includes("\u2069"));
  assert.ok(text.includes("badevilspoof"));
});

test("leading control characters before message are skipped like Rust clean", () => {
  for (const message of ["\r\n\t  boom ", "\u{200B}\r\n\t  boom "]) {
    const text = formatStatus(
      health({
        last_crash: {
          timestamp: "2026-11-30T21:06:50+00:00",
          pid: 1,
          version: "2026.11.7",
          message,
        },
      }),
    );
    assert.match(text, /— boom$/m);
  }
});

test("truncated scans are flagged rather than reported as crash-free (#818)", () => {
  const emptyTruncated = formatStatus(
    health({ last_crash: null, crash_artifacts: 0, scan_truncated: true }),
  );
  assert.match(emptyTruncated, /scan truncated/);
  assert.doesNotMatch(emptyTruncated, /none on record/);

  const crashTruncated = formatStatus(
    health({
      last_crash: {
        timestamp: "2026-11-30T21:06:50+00:00",
        pid: 42,
        version: "2026.11.7",
        message: "boom",
      },
      crash_artifacts: 12,
      scan_truncated: true,
    }),
  );
  assert.match(
    crashTruncated,
    /12 crash artifact\(s\) on disk \(scan truncated\)/,
  );
});
