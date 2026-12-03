/** `kervan sessions` rendering (#776): the table must say what the RPC sampled. */
import assert from "node:assert/strict";
import { describe, it } from "node:test";

import { formatSessions } from "../sessions.js";
import type { SessionsListResult } from "../../protocol/payloads.js";

const snapshot = (
  over: Partial<SessionsListResult> = {},
): SessionsListResult => ({
  uptime_s: 42,
  live_sessions: 1,
  attached_clients: 2,
  sessions: [
    {
      session_id: "abc-web",
      kind: "web",
      cwd: "/home/op/Projects/kervan",
      model: "claude-sonnet",
      attached_clients: 2,
      turn_busy: true,
      last_active_at: "2026-11-30T10:00:00Z",
    },
  ],
  persisted_total: 1,
  persisted_hidden: 0,
  truncated: false,
  pruned_total: 0,
  last_prune_at: null,
  ...over,
});

describe("formatSessions", () => {
  it("names the session, its kind, cwd, model, clients, busy flag and activity", () => {
    const text = formatSessions(snapshot());
    assert.match(text, /1 live, 2 clients attached \(uptime 42s\)/);
    assert.match(text, /abc-web/);
    assert.match(text, /web/);
    assert.match(text, /\/home\/op\/Projects\/kervan \(claude-sonnet\)/);
    assert.match(text, /2026-11-30T10:00:00Z/);
    assert.match(text, /\byes\b/);
  });

  it("says so when no session is live", () => {
    assert.match(
      formatSessions(snapshot({ live_sessions: 0, sessions: [] })),
      /\(no sessions\)/,
    );
  });

  it("reports retention instead of a silently shrinking registry", () => {
    // #805: the operator can see that rows left the index, and when.
    const text = formatSessions(
      snapshot({ pruned_total: 7, last_prune_at: "2026-11-30T06:00:00Z" }),
    );
    assert.match(text, /7 pruned \(last 2026-11-30T06:00:00Z\)/);
  });

  it("says nothing about pruning when no row has been pruned", () => {
    assert.doesNotMatch(formatSessions(snapshot()), /pruned/);
  });

  it("reports the bound rather than silently dropping persisted sessions", () => {
    const text = formatSessions(
      snapshot({ persisted_total: 120, persisted_hidden: 20, truncated: true }),
    );
    assert.match(text, /20 older persisted sessions not shown/);
  });

  it("renders stalled status and token/cost usage without regressing compact layout", () => {
    const base = snapshot();
    base.stalled_sessions = 1;
    base.sessions[0].turn_stalled = true;
    base.sessions[0].tokens_in = 1200;
    base.sessions[0].tokens_out = 300;
    base.sessions[0].cost_usd = 0.042;
    const text = formatSessions(base);
    assert.match(text, /1 stalled/);
    assert.match(text, /stalled/);
    assert.match(text, /1\.5K\/\$0\.04/);
  });

  it("names the in-flight tool only for busy sessions and marks an overdue tool separately", () => {
    const data = snapshot({ stalled_sessions: 0 });
    data.sessions[0].current_tool = "Bash";
    data.sessions[0].current_tool_elapsed_ms = 42_000;
    data.sessions[0].tool_overdue = true;
    const text = formatSessions(data);
    assert.match(text, /TOOL/);
    assert.match(text, /Bash 42s!/);
    assert.match(text, /1 tool overdue/);
    assert.doesNotMatch(text, /, 1 stalled/);

    const idle = snapshot({
      live_sessions: 1,
      sessions: [{ ...data.sessions[0], turn_busy: false }],
    });
    const idleText = formatSessions(idle);
    assert.doesNotMatch(idleText, /TOOL/);
    assert.doesNotMatch(idleText, /Bash/);
    assert.doesNotMatch(idleText, /tool overdue/);
  });

  it("keeps the idle table byte-for-byte compact", () => {
    const data = snapshot();
    data.sessions[0].turn_busy = false;
    const text = formatSessions(data);
    assert.match(
      text,
      /  SESSION                KIND         CLIENTS  BUSY      USAGE       LAST ACTIVE        CWD \/ MODEL/,
    );
    assert.doesNotMatch(text, /TOOL/);
  });
});
