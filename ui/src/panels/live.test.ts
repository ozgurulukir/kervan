import { describe, expect, it } from "vitest";
import {
  formatBytes,
  formatUsage,
  liveDataOf,
  liveSessionsOf,
  liveSummaryModel,
  sessionRowModel,
  sessionState,
} from "./live";

describe("formatBytes / formatUsage", () => {
  it("formats MiB and rejects non-numbers", () => {
    expect(formatBytes(1024 * 1024 * 1.5)).toBe("1.5 MiB");
    expect(formatBytes("x")).toBe("-");
    expect(formatBytes(undefined)).toBe("-");
  });

  it("summarizes tokens and cost, with dashes for empty usage", () => {
    expect(formatUsage({})).toBe("-");
    expect(
      formatUsage({ tokens_in: 10, tokens_out: 5, cost_usd: 0.12345 }),
    ).toBe("15 tok \u00B7 $0.1235");
    expect(formatUsage({ tokens_in: 3 })).toBe("3 tok \u00B7 $0.0000");
  });
});

describe("sessionState / sessionRowModel", () => {
  it("labels stalled over busy over idle with legacy colors", () => {
    expect(sessionState({ turn_stalled: true, turn_busy: true })).toEqual({
      label: "STALLED",
      color: "#e5534b",
    });
    expect(sessionState({ turn_busy: true }).label).toBe("Busy");
    expect(sessionState({}).label).toBe("Idle");
  });

  it("builds the busy detail chain", () => {
    const row = sessionRowModel({
      session_id: "s1",
      kind: "chat",
      cwd: "/ws",
      model: "m1",
      attached_clients: 2,
      turn_busy: true,
      current_tool: "Bash",
      current_tool_elapsed_ms: 6500,
      tool_overdue: true,
    });
    expect(row).toMatchObject({
      sessionId: "s1",
      cwd: "/ws",
      clients: 2,
      busyDetail: "busy \u00B7 Bash \u00B7 6s \u00B7 overdue",
    });
  });

  it("leaves busy detail empty for idle sessions", () => {
    expect(sessionRowModel({ session_id: "s" }).busyDetail).toBe("");
    expect(sessionRowModel({}).cwd).toBe("-");
  });
});

describe("liveSummaryModel", () => {
  it("renders counts, stalled, process bits, and truncation", () => {
    const model = liveSummaryModel({
      live_sessions: 3,
      attached_clients: 2,
      uptime_s: 120,
      stalled_sessions: 1,
      truncated: true,
      persisted_hidden: 7,
      process: {
        rss_bytes: 1024 * 1024,
        cpu_secs: 2.5,
        open_fds: 9,
        threads: 4,
      },
    });
    expect(model).toMatchObject({
      liveSessions: "3",
      attachedClients: "2",
      uptimeS: "120",
      stalledCount: 1,
      processBits: "RSS 1.0 MiB \u00B7 CPU 2.5s \u00B7 FDs 9 \u00B7 Threads 4",
      truncatedNote: "7 older persisted sessions hidden",
    });
  });

  it("defaults empty replies to zeroes", () => {
    const model = liveSummaryModel({});
    expect(model.liveSessions).toBe("0");
    expect(model.processBits).toBe("");
    expect(model.truncatedNote).toBeNull();
  });
});

describe("normalizers", () => {
  it("filters malformed sessions and replies", () => {
    expect(liveSessionsOf(null)).toEqual([]);
    expect(liveSessionsOf({ sessions: "nope" })).toEqual([]);
    expect(
      liveSessionsOf({ sessions: [{ session_id: "a" }, 42, null] }),
    ).toEqual([{ session_id: "a" }]);
    expect(liveDataOf("junk")).toEqual({});
  });
});
