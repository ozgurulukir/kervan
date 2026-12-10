import { strict as assert } from "node:assert";
import test from "node:test";
import { setCliLogLevel } from "../logger.js";
import {
  createStreamView,
  type PermissionRequestEvent,
  type StreamView,
} from "./streamView.js";

function makeView() {
  const writes: string[] = [];
  const logs: string[] = [];
  const permissions: PermissionRequestEvent[] = [];
  let reprompts = 0;
  const view: StreamView = createStreamView({
    sink: {
      write: (s) => writes.push(s),
      log: (s = "") => logs.push(s),
    },
    onPermissionRequest: (pr) => permissions.push(pr),
    reprompt: () => {
      reprompts++;
    },
  });
  return {
    view,
    permissions,
    repromptCount: () => reprompts,
    output: () => writes.join("") + logs.join("\n"),
  };
}

test("assistant text renders on result with a stats footer, then state resets", () => {
  const { view, output } = makeView();
  view.beginTurn();
  view.handleEvent({ type: "assistant_chunk", content: "Hello there" });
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
});

test("tool_use flushes accumulated text and tool_result renders at verbose level", () => {
  setCliLogLevel("verbose");
  try {
    const { view, output } = makeView();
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

    view.handleEvent({
      type: "tool_result",
      tool_use_id: "t1",
      output: "file contents",
      is_error: false,
    });
    assert.match(output(), /file contents/);
  } finally {
    setCliLogLevel("verbose");
  }
});

test("tool_result is suppressed at quiet level", () => {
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
    setCliLogLevel("verbose");
  }
});

test("permission_request forwards to the injected prompt handler", () => {
  const { view, permissions } = makeView();
  view.handleEvent({
    type: "permission_request",
    tool_name: "Bash",
    input: { command: "ls" },
    tool_use_id: "tu-9",
  });
  assert.equal(permissions.length, 1);
  assert.equal(permissions[0]?.tool_use_id, "tu-9");
  assert.equal(permissions[0]?.tool_name, "Bash");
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
  const { view, output } = makeView();
  view.beginTurn();
  view.handleEvent({ type: "assistant_chunk", content: "partial" });
  view.handleEvent({ type: "error", code: "E_MODEL", message: "boom" });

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
