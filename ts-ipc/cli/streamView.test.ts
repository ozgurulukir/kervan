import { strict as assert } from "node:assert";
import test from "node:test";
import { getCliLogLevel, setCliLogLevel } from "../logger.js";
import {
  createStreamView,
  type PermissionRequestEvent,
  type StreamView,
} from "./streamView.js";

function makeView(opts?: { debugMode?: boolean }) {
  // One ordered capture: writes and logs interleave exactly as the sink
  // received them, so reorderings or dropped newlines fail the suite.
  const parts: Array<{ kind: "write" | "log"; text: string }> = [];
  const permissions: PermissionRequestEvent[] = [];
  const spinnerCalls: string[] = [];
  let reprompts = 0;
  const view: StreamView = createStreamView({
    sink: {
      write: (s) => parts.push({ kind: "write", text: s }),
      log: (s = "") => parts.push({ kind: "log", text: s }),
    },
    debugMode: opts?.debugMode,
    onPermissionRequest: (pr) => permissions.push(pr),
    reprompt: () => {
      reprompts++;
    },
    // Recording spinner fake (#1016, #1023): the real singleton writes
    // frames to stderr on an 80ms interval; the fake logs each call
    // synchronously so tests assert the drive without timers or stderr
    // scraping. Injected as one all-or-none driver object.
    spinner: {
      start: (m) => spinnerCalls.push(`start:${m}`),
      stop: () => spinnerCalls.push("stop"),
      setMessage: (m) => spinnerCalls.push(`set:${m}`),
    },
  });
  return {
    view,
    permissions,
    spinnerCalls,
    repromptCount: () => reprompts,
    output: () =>
      parts.map((p) => (p.kind === "log" ? p.text + "\n" : p.text)).join(""),
  };
}

function nestingBarCount(segment: string, needle: string): number {
  const line = segment.split("\n").find((l) => l.includes(needle)) ?? "";
  return (line.match(/│ /g) ?? []).length;
}

test("assistant text renders on result with a stats footer, then state resets", () => {
  const { view, output, spinnerCalls } = makeView();
  view.beginTurn();
  view.handleEvent({ type: "assistant_chunk", content: "Hello there" });
  const before = spinnerCalls.length;
  view.handleEvent({
    type: "result",
    status: "complete",
    num_turns: 1,
    duration_ms: 100,
    usage: { input_tokens: 10, output_tokens: 5 },
    total_cost_usd: 0.01,
  });

  const out = output();
  assert.match(out, /Hello there/);
  assert.match(out, /↑10 ↓5/);
  assert.match(out, /\$0\.0100/);
  assert.equal(view.queryStartTime, 0);
  assert.equal(view.currentText, "");
  assert.equal(view.toolCount, 0);
  assert.deepEqual(
    spinnerCalls.slice(before),
    ["stop"],
    "result stops the spinner",
  );
});

test("tool_use flushes accumulated text and tool_result renders at verbose level", () => {
  const prevLevel = getCliLogLevel();
  setCliLogLevel("verbose");
  try {
    const { view, output, spinnerCalls } = makeView();
    view.beginTurn();
    view.handleEvent({ type: "assistant_chunk", content: "Let me check" });
    view.handleEvent({
      type: "tool_use",
      tool_name: "Read",
      input: { path: "x.ts" },
      tool_use_id: "t1",
    });
    assert.equal(view.toolCount, 1);
    assert.match(output(), /Let me check/);
    // assistant_chunk stops the spinner; tool_use restarts it for the tool.
    assert.deepEqual(spinnerCalls, ["stop", "stop", "start:Read…"]);

    view.handleEvent({
      type: "tool_result",
      tool_use_id: "t1",
      output: "file contents",
      is_error: false,
    });
    assert.match(output(), /file contents/);
    assert.deepEqual(spinnerCalls, ["stop", "stop", "start:Read…", "stop"]);
  } finally {
    setCliLogLevel(prevLevel);
  }
});

test("tool_result is suppressed at quiet level", () => {
  const prevLevel = getCliLogLevel();
  setCliLogLevel("quiet");
  try {
    const { view, output } = makeView();
    view.beginTurn();
    view.handleEvent({
      type: "tool_use",
      tool_name: "Read",
      input: { path: "x.ts" },
      tool_use_id: "t1",
    });
    view.handleEvent({
      type: "tool_result",
      tool_use_id: "t1",
      output: "secret-output",
      is_error: false,
    });
    assert.doesNotMatch(output(), /secret-output/);
  } finally {
    setCliLogLevel(prevLevel);
  }
});

test("permission_request forwards to the injected prompt handler", () => {
  const { view, permissions, spinnerCalls } = makeView();
  view.handleEvent({
    type: "permission_request",
    tool_name: "Bash",
    input: { command: "ls" },
    tool_use_id: "tu-9",
  });
  assert.deepEqual(
    spinnerCalls,
    ["stop"],
    "permission prompt stops the spinner",
  );
  assert.equal(permissions.length, 1);
  assert.equal(permissions[0]?.tool_use_id, "tu-9");
  assert.equal(permissions[0]?.tool_name, "Bash");
});

test("permission_request flushes the assistant preamble it interrupts (#1507)", () => {
  const { view, output, permissions } = makeView();
  view.beginTurn();
  view.handleEvent({ type: "assistant_chunk", content: "PREAMBLE TEXT" });
  view.handleEvent({
    type: "permission_request",
    tool_name: "Bash",
    input: { command: "ls" },
    tool_use_id: "tu-1",
  });
  // The preamble must already be on screen, exactly once, and consumed.
  const atPrompt = output();
  assert.match(atPrompt, /PREAMBLE TEXT/);
  assert.equal(
    atPrompt.split("PREAMBLE TEXT").length - 1,
    1,
    "preamble rendered once at the permission prompt",
  );
  assert.equal(view.currentText, "");
  assert.equal(view.isStreaming, false);
  assert.equal(permissions.length, 1);

  // …and the rest of the turn must not re-render it.
  view.handleEvent({
    type: "tool_use",
    tool_name: "Read",
    input: { path: "x.ts" },
    tool_use_id: "t1",
  });
  view.handleEvent({
    type: "tool_result",
    tool_use_id: "t1",
    output: "file contents",
    is_error: false,
  });
  view.handleEvent({
    type: "result",
    status: "complete",
    num_turns: 1,
    duration_ms: 50,
    usage: { input_tokens: 1, output_tokens: 1 },
    total_cost_usd: 0,
  });
  assert.equal(
    output().split("PREAMBLE TEXT").length - 1,
    1,
    "preamble not duplicated by tool_use/result",
  );
});

test("permission_request after thinking only prints no assistant header (#1507)", () => {
  const { view, output } = makeView();
  view.beginTurn();
  view.handleEvent({ type: "thinking_chunk", content: "pondering" });
  view.handleEvent({
    type: "permission_request",
    tool_name: "Bash",
    input: { command: "ls" },
    tool_use_id: "tu-2",
  });
  assert.doesNotMatch(output(), /Kervan/);
  assert.equal(view.currentText, "");
});

test("permission_request drops a whitespace-only assistant buffer (#1507)", () => {
  const { view } = makeView();
  view.beginTurn();
  view.handleEvent({ type: "assistant_chunk", content: "  \n " });
  view.handleEvent({
    type: "permission_request",
    tool_name: "Bash",
    input: { command: "ls" },
    tool_use_id: "tu-3",
  });
  assert.equal(view.currentText, "");
  assert.equal(view.isStreaming, false);
});

test("turn_start and turn_end render nested turn banners", () => {
  const { view, output } = makeView();
  view.handleEvent({
    type: "turn_start",
    turn_id: 1,
    parent_turn_id: null,
    agent_label: null,
  });
  view.handleEvent({
    type: "turn_end",
    turn_id: 1,
    duration_ms: 2500,
    tool_count: 2,
    input_tokens: 100,
    output_tokens: 50,
  });
  const out = output();
  assert.match(out, /Turn 1/);
  assert.match(out, /done/);
  assert.match(out, /2 tools, 2\.5s, 150 tokens/);
});

test("error event renders the code and resets turn state", () => {
  const { view, output, spinnerCalls } = makeView();
  view.beginTurn();
  view.handleEvent({ type: "assistant_chunk", content: "partial" });
  const before = spinnerCalls.length;
  view.handleEvent({ type: "error", code: "E_MODEL", message: "boom" });

  assert.deepEqual(
    spinnerCalls.slice(before),
    ["stop"],
    "error stops the spinner",
  );
  assert.match(output(), /E_MODEL/);
  assert.match(output(), /boom/);
  assert.equal(view.queryStartTime, 0);
  assert.equal(view.currentText, "");
  assert.equal(view.toolCount, 0);
});

test("cron_result prints the preview and re-prompts", () => {
  const { view, output, repromptCount } = makeView();
  view.handleEvent({
    type: "cron_result",
    job_id: "j1",
    job_name: "nightly",
    text: "done ok",
    timestamp: "2026-01-01T00:00:00Z",
  });
  assert.match(output(), /Cron: nightly/);
  assert.match(output(), /done ok/);
  assert.equal(repromptCount(), 1);
});

test("thinking_chunk renders a thinking header and flushes on the next event", () => {
  const { view, output } = makeView();
  view.beginTurn();
  view.handleEvent({ type: "thinking_chunk", content: "pondering deeply" });
  assert.match(output(), /Thinking\.\.\./);
  view.handleEvent({ type: "assistant_chunk", content: "the answer" });
  view.handleEvent({
    type: "result",
    status: "complete",
    num_turns: 1,
    duration_ms: 50,
    usage: { input_tokens: 1, output_tokens: 1 },
    total_cost_usd: 0,
  });
  const out = output();
  assert.match(out, /pondering deeply/);
  assert.match(out, /the answer/);
});

test("progress compaction highlights; other progress only drives the spinner", () => {
  const { view, output, spinnerCalls } = makeView();
  view.handleEvent({
    type: "progress",
    tool_use_id: "t1",
    data: { message: "Compacting context window" },
  });
  assert.match(output(), /Compacting context window/);
  assert.deepEqual(spinnerCalls, ["stop"], "compaction stops the spinner");

  const before = output();
  view.handleEvent({
    type: "progress",
    tool_use_id: "t1",
    data: { message: "still working" },
  });
  assert.equal(output(), before, "non-compaction progress writes nothing");
  assert.deepEqual(
    spinnerCalls,
    ["stop", "set:still working"],
    "non-compaction progress retitles the spinner",
  );
});

test("model_fallback announces the switch", () => {
  const { view, output, spinnerCalls } = makeView();
  view.handleEvent({
    type: "model_fallback",
    from_model: "model-a",
    to_model: "model-b",
  });
  assert.match(output(), /Model fallback: model-a → model-b/);
  assert.deepEqual(spinnerCalls, ["stop", "start:model-b…"]);
});

test("model_fallback flushes the assistant preamble before announcing (#1507)", () => {
  const { view, output } = makeView();
  view.beginTurn();
  view.handleEvent({
    type: "assistant_chunk",
    content: "PREAMBLE ON FALLBACK",
  });
  view.handleEvent({
    type: "model_fallback",
    from_model: "model-a",
    to_model: "model-b",
  });
  const out = output();
  assert.match(out, /PREAMBLE ON FALLBACK/);
  assert.match(out, /Model fallback: model-a → model-b/);
  assert.ok(
    out.indexOf("PREAMBLE ON FALLBACK") < out.indexOf("Model fallback"),
    "preamble renders before the fallback announcement",
  );
  assert.equal(view.currentText, "");
  assert.equal(view.isStreaming, false);
});

test("error flushes the partial assistant text before the error line (#1507)", () => {
  const { view, output } = makeView();
  view.beginTurn();
  view.handleEvent({
    type: "assistant_chunk",
    content: "PARTIAL BEFORE ERROR",
  });
  view.handleEvent({ type: "error", code: "E_MODEL", message: "boom" });
  const out = output();
  assert.match(out, /PARTIAL BEFORE ERROR/);
  assert.match(out, /E_MODEL/);
  assert.ok(
    out.indexOf("PARTIAL BEFORE ERROR") < out.indexOf("E_MODEL"),
    "partial text renders before the error line",
  );
  assert.equal(view.currentText, "");
});

test("wake_result prints the preview and re-prompts", () => {
  const { view, output, repromptCount } = makeView();
  view.handleEvent({
    type: "wake_result",
    subscription_id: "s1",
    subscription_name: "nightly-wake",
    event_kind: "cron",
    text: "wake up",
    timestamp: "2026-01-01T00:00:00Z",
  });
  assert.match(output(), /Wake: nightly-wake/);
  assert.match(output(), /wake up/);
  assert.equal(repromptCount(), 1);
});

test("state_update warns only past the context threshold", () => {
  const { view, output } = makeView();
  view.handleEvent({
    type: "state_update",
    patch: { usage: { input_tokens: 100, output_tokens: 50 } },
  });
  assert.doesNotMatch(output(), /Context:/);
  view.handleEvent({
    type: "state_update",
    patch: { usage: { input_tokens: 700_000, output_tokens: 0 } },
  });
  assert.match(output(), /Context: 700k tokens — consider \/compact/);
});

test("empty complete result shows the rephrase hint; stale result shows nothing", () => {
  const { view, output } = makeView();
  view.beginTurn();
  view.handleEvent({
    type: "result",
    status: "complete",
    num_turns: 1,
    duration_ms: 10,
    usage: { input_tokens: 0, output_tokens: 0 },
    total_cost_usd: 0,
  });
  assert.match(output(), /empty response — try rephrasing/);

  const fresh = makeView();
  fresh.view.handleEvent({
    type: "result",
    status: "complete",
    num_turns: 1,
    duration_ms: 10,
    usage: { input_tokens: 5, output_tokens: 5 },
    total_cost_usd: 0.01,
  });
  assert.doesNotMatch(fresh.output(), /empty response/);
  assert.doesNotMatch(fresh.output(), /↑5 ↓5/);
});

test("aborted turn without turn_end does not corrupt the next turn's nesting (#1508)", () => {
  const prevLevel = getCliLogLevel();
  setCliLogLevel("verbose");
  try {
    const { view, output } = makeView();
    view.beginTurn();
    view.handleEvent({
      type: "turn_start",
      turn_id: 1,
      parent_turn_id: null,
      agent_label: null,
    });
    view.handleEvent({
      type: "tool_use",
      tool_name: "Read",
      input: { path: "x.ts" },
      tool_use_id: "t1",
    });
    // Abort: the daemon sends only Result{Aborted} — no turn_end.
    view.handleEvent({
      type: "result",
      status: "aborted",
      num_turns: 1,
      duration_ms: 10,
      usage: { input_tokens: 0, output_tokens: 0 },
      total_cost_usd: 0,
    });

    // A late tool_result for the aborted tool still renders (generic
    // branch: clearTurnLifecycleState drops the pendingTools entry, so
    // no file-read formatting applies), but unprefixed.
    const beforeStale = output();
    view.handleEvent({
      type: "tool_result",
      tool_use_id: "t1",
      output: "STALE TOOL OUTPUT",
      is_error: false,
    });
    const staleLine = output().slice(beforeStale.length);
    assert.match(staleLine, /STALE TOOL OUTPUT/);
    assert.doesNotMatch(
      staleLine,
      /│ [^\n]*STALE TOOL OUTPUT/,
      "late result must not render under the aborted turn's prefix",
    );

    // The next turn renders at depth 0, not under the aborted turn.
    view.beginTurn();
    const before = output();
    view.handleEvent({
      type: "turn_start",
      turn_id: 2,
      parent_turn_id: null,
      agent_label: null,
    });
    view.handleEvent({
      type: "tool_use",
      tool_name: "Read",
      input: { path: "y.ts" },
      tool_use_id: "t2",
    });
    const next = output().slice(before.length);
    // Depth-1 rendering carries exactly one "│ " segment; the stale
    // aborted entry would make it two.
    assert.equal(
      nestingBarCount(next, "read"),
      1,
      "next turn must not inherit the aborted turn's nesting level",
    );

    // …and its own turn_end still pops exactly its own entry.
    view.handleEvent({
      type: "turn_end",
      turn_id: 2,
      duration_ms: 100,
      tool_count: 1,
      input_tokens: 1,
      output_tokens: 1,
    });
    view.handleEvent({
      type: "tool_result",
      tool_use_id: "t2",
      output: "FRESH TOOL OUTPUT",
      is_error: false,
    });
    // Depth back to 0: a further bare tool_use carries no prefix either.
    const beforeT3 = output();
    view.handleEvent({
      type: "tool_use",
      tool_name: "Read",
      input: { path: "z.ts" },
      tool_use_id: "t3",
    });
    assert.equal(
      nestingBarCount(output().slice(beforeT3.length), "read"),
      0,
      "turn_end must leave the stack empty, not pop a stale entry",
    );
  } finally {
    setCliLogLevel(prevLevel);
  }
});

test("error event clears turnStack and pendingTools (#1508)", () => {
  const prevLevel = getCliLogLevel();
  setCliLogLevel("verbose");
  try {
    const { view, output } = makeView();
    view.beginTurn();
    view.handleEvent({
      type: "turn_start",
      turn_id: 1,
      parent_turn_id: null,
      agent_label: null,
    });
    view.handleEvent({
      type: "tool_use",
      tool_name: "Bash",
      input: { command: "ls" },
      tool_use_id: "t1",
    });
    view.handleEvent({ type: "error", code: "E_MODEL", message: "boom" });

    // The aborted turn's pending tool is gone: its late result renders
    // via the generic branch, unprefixed — not the shell branch (which
    // would also have printed "$"-less "(no output)" treatment).
    const beforeStale = output();
    view.handleEvent({
      type: "tool_result",
      tool_use_id: "t1",
      output: "STALE SHELL OUTPUT",
      is_error: false,
    });
    const staleLine = output().slice(beforeStale.length);
    assert.match(staleLine, /STALE SHELL OUTPUT/);
    assert.doesNotMatch(
      staleLine,
      /│ [^\n]*STALE SHELL OUTPUT/,
      "late result must not render under the errored turn's prefix",
    );

    view.beginTurn();
    const before = output();
    view.handleEvent({
      type: "turn_start",
      turn_id: 2,
      parent_turn_id: null,
      agent_label: null,
    });
    view.handleEvent({
      type: "tool_use",
      tool_name: "Read",
      input: { path: "y.ts" },
      tool_use_id: "t2",
    });
    assert.equal(
      nestingBarCount(output().slice(before.length), "read"),
      1,
      "error must clear the turn stack (depth would otherwise be 2)",
    );
  } finally {
    setCliLogLevel(prevLevel);
  }
});

test("resetTurnState clears turnStack and pendingTools (#1508)", () => {
  const prevLevel = getCliLogLevel();
  setCliLogLevel("verbose");
  try {
    const { view, output } = makeView();
    view.beginTurn();
    view.handleEvent({
      type: "turn_start",
      turn_id: 1,
      parent_turn_id: null,
      agent_label: null,
    });
    view.handleEvent({
      type: "tool_use",
      tool_name: "Bash",
      input: { command: "ls" },
      tool_use_id: "t1",
    });
    // Ctrl+C path: resetTurnState runs immediately; the daemon's late
    // Result{Aborted} must not resurrect the abandoned turn either.
    view.resetTurnState();
    const beforeStale = output();
    view.handleEvent({
      type: "tool_result",
      tool_use_id: "t1",
      output: "STALE SHELL OUTPUT",
      is_error: false,
    });
    const staleLine = output().slice(beforeStale.length);
    assert.match(staleLine, /STALE SHELL OUTPUT/);
    assert.doesNotMatch(
      staleLine,
      /│ [^\n]*STALE SHELL OUTPUT/,
      "late result must not render under the aborted turn's prefix",
    );

    view.beginTurn();
    const before = output();
    view.handleEvent({
      type: "turn_start",
      turn_id: 2,
      parent_turn_id: null,
      agent_label: null,
    });
    view.handleEvent({
      type: "tool_use",
      tool_name: "Read",
      input: { path: "y.ts" },
      tool_use_id: "t2",
    });
    assert.equal(
      nestingBarCount(output().slice(before.length), "read"),
      1,
      "resetTurnState must clear the turn stack (depth would be 2)",
    );
  } finally {
    setCliLogLevel(prevLevel);
  }
});

test("beginTurn alone clears turnStack and pendingTools (#1508)", () => {
  const prevLevel = getCliLogLevel();
  setCliLogLevel("verbose");
  try {
    const { view, output } = makeView();
    view.beginTurn();
    view.handleEvent({
      type: "turn_start",
      turn_id: 1,
      parent_turn_id: null,
      agent_label: null,
    });
    view.handleEvent({
      type: "tool_use",
      tool_name: "Bash",
      input: { command: "ls" },
      tool_use_id: "t1",
    });
    // No terminal/brake event: the next submit's beginTurn is the only
    // cleaner. A late tool_result for the abandoned tool must render
    // through the generic branch, unprefixed.
    view.beginTurn();
    const beforeStale = output();
    view.handleEvent({
      type: "tool_result",
      tool_use_id: "t1",
      output: "STALE SHELL OUTPUT",
      is_error: false,
    });
    const staleLine = output().slice(beforeStale.length);
    assert.match(staleLine, /STALE SHELL OUTPUT/);
    assert.doesNotMatch(
      staleLine,
      /│ [^\n]*STALE SHELL OUTPUT/,
      "beginTurn must clear pendingTools (shell branch would prefix)",
    );

    const before = output();
    view.handleEvent({
      type: "turn_start",
      turn_id: 2,
      parent_turn_id: null,
      agent_label: null,
    });
    view.handleEvent({
      type: "tool_use",
      tool_name: "Read",
      input: { path: "y.ts" },
      tool_use_id: "t2",
    });
    assert.equal(
      nestingBarCount(output().slice(before.length), "read"),
      1,
      "beginTurn must clear the turn stack (depth would otherwise be 2)",
    );
  } finally {
    setCliLogLevel(prevLevel);
  }
});

test("tool_result at normal level suppresses success but shows errors", () => {
  const prevLevel = getCliLogLevel();
  setCliLogLevel("normal");
  try {
    const { view, output } = makeView();
    view.beginTurn();
    view.handleEvent({
      type: "tool_use",
      tool_name: "Read",
      input: { path: "x.ts" },
      tool_use_id: "t1",
    });
    view.handleEvent({
      type: "tool_result",
      tool_use_id: "t1",
      output: "all good",
      is_error: false,
    });
    assert.doesNotMatch(output(), /all good/);
    view.handleEvent({
      type: "tool_use",
      tool_name: "Read",
      input: { path: "y.ts" },
      tool_use_id: "t2",
    });
    view.handleEvent({
      type: "tool_result",
      tool_use_id: "t2",
      output: "disk exploded",
      is_error: true,
    });
    assert.match(output(), /disk exploded/);
  } finally {
    setCliLogLevel(prevLevel);
  }
});

test("non-object events are ignored without throwing", () => {
  const { view, output } = makeView();
  for (const junk of [null, undefined, 42, "nope", true]) {
    view.handleEvent(junk);
  }
  assert.equal(output(), "");
});

test("beginTurn and resetTurnState reset the turn accessors", () => {
  const { view } = makeView();
  view.beginTurn();
  assert.ok(view.queryStartTime > 0);
  view.handleEvent({ type: "assistant_chunk", content: "draft" });
  view.handleEvent({
    type: "tool_use",
    tool_name: "Read",
    input: {},
    tool_use_id: "t1",
  });
  assert.equal(view.toolCount, 1);
  view.resetTurnState();
  assert.equal(view.currentText, "");
  assert.equal(view.toolCount, 0);
  assert.equal(view.queryStartTime, 0);
  assert.equal(view.isStreaming, false);
});

test("debug mode emits the first-query timing report on result", () => {
  const { view, output } = makeView({ debugMode: true });
  assert.equal(view.debugMode, true);
  view.markSubmit();
  view.beginTurn();
  view.handleEvent({ type: "assistant_chunk", content: "hi" });
  view.handleEvent({
    type: "result",
    status: "complete",
    num_turns: 1,
    duration_ms: 10,
    usage: { input_tokens: 1, output_tokens: 1 },
    total_cost_usd: 0,
  });
  assert.match(output(), /Debug Timing \(first query\)/);
});

test("stopTurnStream stops the spinner", () => {
  const { view, spinnerCalls } = makeView();
  view.stopTurnStream();
  assert.deepEqual(spinnerCalls, ["stop"]);
});

test("failTurn stops the spinner and idles the turn (#1509)", () => {
  // Verbose so a surviving pendingTools entry would render stale tool
  // results prefixed (the #1508 assertions below depend on it).
  const prevLevel = getCliLogLevel();
  setCliLogLevel("verbose");
  try {
    const { view, output, spinnerCalls } = makeView();
    view.beginTurn();
    assert.ok(view.queryStartTime > 0, "beginTurn arms the turn clock");
    view.handleEvent({
      type: "turn_start",
      turn_id: 1,
      parent_turn_id: null,
      agent_label: null,
    });
    view.handleEvent({ type: "assistant_chunk", content: "draft" });
    view.handleEvent({
      type: "tool_use",
      tool_name: "Bash",
      input: { command: "ls" },
      tool_use_id: "t1",
    });

    // The failed-submitMessage catch path (#1509): stop the spinner/render
    // stream and fully idle the turn so Ctrl+C reads as idle and a late
    // broadcast result cannot render a stats footer for a turn this CLI
    // never ran.
    view.failTurn();
    assert.deepEqual(spinnerCalls.at(-1), "stop");
    assert.equal(view.queryStartTime, 0);
    assert.equal(view.currentText, "");
    assert.equal(view.toolCount, 0);
    assert.equal(view.isStreaming, false);

    // failTurn delegates to resetTurnState, so the dead turn's
    // turnStack + pendingTools go with it (#1508 lifecycle state):
    // a late tool_result renders unprefixed, and the next turn starts
    // at depth 1 rather than inheriting the failed turn's bar.
    const beforeStale = output();
    view.handleEvent({
      type: "tool_result",
      tool_use_id: "t1",
      output: "STALE SHELL OUTPUT",
      is_error: false,
    });
    const staleLine = output().slice(beforeStale.length);
    assert.match(staleLine, /STALE SHELL OUTPUT/);
    assert.doesNotMatch(
      staleLine,
      /│ [^\n]*STALE SHELL OUTPUT/,
      "late result must not render under the failed turn's prefix",
    );

    view.beginTurn();
    // beginTurn re-arms the clock, so idle again before the late
    // result below: that result belongs to the failed turn, not turn 2.
    view.failTurn();
    const before = output();
    view.handleEvent({
      type: "turn_start",
      turn_id: 2,
      parent_turn_id: null,
      agent_label: null,
    });
    view.handleEvent({
      type: "tool_use",
      tool_name: "Read",
      input: {},
      tool_use_id: "t2",
    });
    assert.equal(
      nestingBarCount(output().slice(before.length), "read"),
      1,
      "failTurn must clear the turn stack (depth would otherwise be 2)",
    );

    assert.equal(
      view.queryStartTime,
      0,
      "second failTurn leaves the turn idle for the late result",
    );
    const beforeResult = output();
    view.handleEvent({
      type: "result",
      status: "complete",
      num_turns: 1,
      duration_ms: 10,
      usage: { input_tokens: 10, output_tokens: 5 },
      total_cost_usd: 0.01,
    });
    assert.doesNotMatch(
      output().slice(beforeResult.length),
      /↑10 ↓5/,
      "late result must not render stats for the failed turn",
    );
  } finally {
    setCliLogLevel(prevLevel);
  }
});

test("cumulative cost footer sums per-query costs across turns (#1512)", () => {
  const { view, output } = makeView();

  const runQuery = (
    cost: number,
    inputTokens: number,
  ): { segment: string; footer: string } => {
    const before = output().length;
    view.beginTurn();
    view.handleEvent({
      type: "turn_start",
      turn_id: 1,
      parent_turn_id: null,
      agent_label: null,
    });
    view.handleEvent({
      type: "turn_end",
      turn_id: 1,
      duration_ms: 10,
      tool_count: 0,
      input_tokens: inputTokens,
      output_tokens: 0,
    });
    view.handleEvent({
      type: "result",
      status: "complete",
      num_turns: 1,
      duration_ms: 10,
      usage: { input_tokens: inputTokens, output_tokens: 0 },
      total_cost_usd: cost,
    });
    const segment = output().slice(before);
    const footer = segment.split("\n").find((l) => l.includes("🔤")) ?? "";
    return { segment, footer };
  };

  const first = runQuery(0.01, 1000);
  assert.match(first.footer, /\$0\.0100/, "first footer shows first cost");

  const second = runQuery(0.02, 1000);
  assert.match(
    second.footer,
    /\$0\.0300/,
    "second footer must accumulate $0.0100 + $0.0200, not overwrite with $0.0200",
  );
  assert.doesNotMatch(second.footer, /\$0\.0200/);
  assert.match(second.footer, /2\.0K/);

  // A duplicate `result` event after the turn ends must not double-count:
  // `handleResult` resets `queryStartTime` to 0, so the guarded block
  // (and the accumulation) is skipped on replay.
  const beforeDuplicate = output().length;
  view.handleEvent({
    type: "result",
    status: "complete",
    num_turns: 1,
    duration_ms: 10,
    usage: { input_tokens: 1000, output_tokens: 0 },
    total_cost_usd: 0.02,
  });
  assert.doesNotMatch(
    output().slice(beforeDuplicate),
    /\$0\.0500|🔤/,
    "duplicate result must emit no footer and must not accumulate",
  );

  const third = runQuery(0.01, 1000);
  assert.match(
    third.footer,
    /\$0\.0400/,
    "third footer proves the duplicate did not add $0.0200",
  );
});

test("partial result warns about unresolved tool failures before the stats footer (#1548)", () => {
  const { view, output } = makeView();
  view.beginTurn();
  view.handleEvent({
    type: "result",
    status: "partial",
    num_turns: 2,
    duration_ms: 120,
    usage: { input_tokens: 10, output_tokens: 5 },
    total_cost_usd: 0.01,
  });

  const out = output();
  assert.match(out, /Partial/);
  assert.match(out, /unresolved tool failures/);
  // The stats footer still renders below the warning.
  assert.match(out, /↑10 ↓5/);
});

test("complete result prints no partial warning (#1548)", () => {
  const { view, output } = makeView();
  view.beginTurn();
  view.handleEvent({
    type: "result",
    status: "complete",
    num_turns: 1,
    duration_ms: 100,
    usage: { input_tokens: 10, output_tokens: 5 },
    total_cost_usd: 0.01,
  });

  const out = output();
  assert.doesNotMatch(out, /Partial/);
  assert.doesNotMatch(out, /unresolved tool failures/);
});
