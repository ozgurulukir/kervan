/** Contract tests for the feishu /search /export /spec /tasks /mcp commands
 * against the daemon's current RPC response shapes. */
import test from "node:test";
import assert from "node:assert/strict";
import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import {
  dispatchCommand,
  formatHelp,
  COMMAND_REGISTRY,
  parseCommand,
  setGatewayInfo,
  type CommandContext,
} from "./commands.js";

/** Minimal IpcClient double: records (method, params) calls, replies by method. */
function mockIpcClient(respond: (method: string) => unknown) {
  const calls: Array<{ method: string; params: unknown }> = [];
  return {
    calls,
    connected: true,
    async request<T>(method: string, params?: unknown): Promise<T> {
      calls.push({ method, params });
      return respond(method) as T;
    },
  };
}

function makeCtx(args: string, ipcClient: unknown): CommandContext {
  return {
    ipcClient,
    control: {} as CommandContext["control"],
    args,
    sender: "tester",
    chatId: "test-chat",
    sendReply: async () => {},
  } as unknown as CommandContext;
}

async function dispatch(
  text: string,
  ipcClient: unknown,
): Promise<string | null> {
  const parsed = parseCommand(text);
  assert.ok(parsed, `parseCommand failed for ${text}`);
  return dispatchCommand(parsed, makeCtx(text, ipcClient));
}

test("/search unwraps the {results} envelope and renders rows", async () => {
  const ipc = mockIpcClient(() => ({
    results: [
      {
        snippet: "the indexer writes to SQLite FTS5",
        timestamp: "2026-09-09T10:00:12Z",
        session_id: "s-1",
        cwd: "/tmp/proj",
      },
    ],
    count: 1,
    query: "FTS",
  }));
  const out = await dispatch("/search FTS", ipc);
  assert.equal(ipc.calls[0].method, "searchHistory");
  assert.deepEqual(ipc.calls[0].params, { query: "FTS" });
  assert.match(out!, /FTS5/);
  assert.match(out!, /s-1|2026-09-09/);
  assert.doesNotMatch(out!, /No matches found/);
});

test("/search renders the active-session fallback shape (role/text)", async () => {
  const ipc = mockIpcClient(() => ({
    results: [
      {
        role: "user",
        text: "hello there",
        snippet: "hello",
        timestamp: "2026-09-09T10:00:00Z",
      },
    ],
    count: 1,
  }));
  const out = await dispatch("/search hello", ipc);
  assert.match(out!, /hello/);
  assert.match(out!, /👤/);
});

test("/search with no hits says so", async () => {
  const ipc = mockIpcClient(() => ({ results: [], count: 0, query: "zzz" }));
  const out = await dispatch("/search zzz", ipc);
  assert.match(out!, /No matches found/);
});

test("/export reads file_path/size_bytes/message_count (not path/size)", async () => {
  const ipc = mockIpcClient(() => ({
    file_path: "/tmp/export.md",
    message_count: 42,
    size_bytes: 10240,
  }));
  const out = await dispatch("/export", ipc);
  assert.match(out!, /\/tmp\/export\.md/);
  assert.match(out!, /42/);
  assert.match(out!, /10\.0 KB/);
  assert.doesNotMatch(out!, /undefined/);
});

test("/spec new sends feature_name plus flag tokens", async () => {
  const ipc = mockIpcClient(() => ({
    status: "created",
    feature_name: "auth",
    config: { workflow: "design_first", phase: "design" },
  }));
  const out = await dispatch("/spec new auth design bugfix", ipc);
  assert.equal(ipc.calls[0].method, "specNew");
  assert.deepEqual(ipc.calls[0].params, {
    feature_name: "auth",
    workflow: "design",
    spec_type: "bugfix",
  });
  assert.match(out!, /auth/);
  assert.match(out!, /design_first/);
});

test("/spec show and status send feature_name (not name)", async () => {
  const ipc = mockIpcClient((m) =>
    m === "specShow"
      ? {
          feature_name: "auth",
          workflow: "requirements_first",
          phase: "requirements",
          spec_type: "feature",
          task_progress: { total: 3, completed: 1, in_progress: 1 },
        }
      : { total: 3, completed: 1, in_progress: 1 },
  );
  await dispatch("/spec show auth", ipc);
  assert.deepEqual(ipc.calls[0].params, { feature_name: "auth" });
  const out2 = await dispatch("/spec status auth", ipc);
  assert.deepEqual(ipc.calls[1].params, { feature_name: "auth" });
  assert.match(out2!, /Completed: 1/);
});

test("/spec run sends feature_name and renders the pending task description", async () => {
  const ipc = mockIpcClient(() => ({
    status: "ready",
    task_id: "t-2",
    task_description: "Implement the login handler",
  }));
  const out = await dispatch("/spec run auth", ipc);
  assert.deepEqual(ipc.calls[0].params, { feature_name: "auth" });
  assert.match(out!, /t-2/);
  assert.match(out!, /Implement the login handler/);
});

test("/tasks renders Failed enum objects from the daemon", async () => {
  const ipc = mockIpcClient(() => ({
    tasks: [
      { id: "a", description: "ok one", status: "Completed" },
      { id: "b", description: "bad one", status: { Failed: "boom" } },
    ],
  }));
  const out = await dispatch("/tasks", ipc);
  assert.match(out!, /Completed/);
  assert.match(out!, /Failed: boom/);
  assert.doesNotMatch(out!, /\[object Object\]/);
});

test("/history sends count and unwraps the {messages} envelope (text field)", async () => {
  const ipc = mockIpcClient(() => ({
    messages: [
      {
        role: "user",
        text: "fix the login flow",
        timestamp: "2026-09-09T10:00:00Z",
      },
    ],
    count: 1,
    total: 9,
  }));
  const out = await dispatch("/history", ipc);
  assert.equal(ipc.calls[0].method, "talkTail");
  assert.deepEqual(ipc.calls[0].params, { count: 10 });
  assert.match(out!, /fix the login flow/);
  assert.doesNotMatch(out!, /undefined/);
});

test("/task create sends description AND prompt, reports task_id", async () => {
  const ipc = mockIpcClient(() => ({ task_id: "t-77" }));
  const out = await dispatch("/task scan the logs", ipc);
  assert.equal(ipc.calls[0].method, "taskCreate");
  assert.deepEqual(ipc.calls[0].params, {
    description: "scan the logs",
    prompt: "scan the logs",
  });
  assert.match(out!, /t-77/);
  assert.doesNotMatch(out!, /undefined/);
});

test("/task_stop sends task_id and honors the stopped flag", async () => {
  const ipc = mockIpcClient(() => ({ stopped: false }));
  const out = await dispatch("/task_stop t-9", ipc);
  assert.equal(ipc.calls[0].method, "taskStop");
  assert.deepEqual(ipc.calls[0].params, { task_id: "t-9" });
  assert.match(out!, /not running or not found/);
});

test("/mcp renders the shared formatter with live runtime state", async () => {
  const ipc = mockIpcClient(() => ({
    servers: [
      {
        name: "demo",
        server_type: "stdio",
        disabled: false,
        source: "project",
        config_path: "/tmp/mcp.json",
        runtime: { state: "ready", tool_count: 3 },
      },
    ],
    count: 1,
  }));
  const out = await dispatch("/mcp", ipc);
  assert.equal(ipc.calls[0].method, "listMcpServers");
  assert.equal(ipc.calls[0].params, undefined);
  assert.match(out!, /🟢 demo/);
  assert.match(out!, /ready — 3 tools/);
  assert.doesNotMatch(out!, /undefined/);
});

test("/projects status remembers the last switch across dispatchCommand calls", async () => {
  const ipc = mockIpcClient((m) =>
    m === "projectsSwitch"
      ? { project: { id: "p1", name: "Project One" }, session_id: "cwd-p1" }
      : m === "projectsStatus"
        ? { project: { id: "p1", name: "Project One" } }
        : {},
  );
  await dispatch("/projects p1", ipc);
  assert.equal(ipc.calls[0].method, "projectsSwitch");

  // Second dispatch builds a fresh bridge; the shared session state must
  // still resolve the status target instead of erroring.
  await dispatch("/projects status", ipc);
  const statusCall = ipc.calls.find((c) => c.method === "projectsStatus");
  assert.ok(statusCall, "projectsStatus should be called after a switch");
  assert.deepEqual(statusCall.params, { id_prefix: "p1" });
});

/** /team pause|resume work via the shared bridge but the local usage string
 * and /help Automation group still hid them — keep the gateway help in sync
 * with the canonical registry's subcommand set. */
test("/team help surfaces every canonical subcommand", () => {
  const teamUsage = COMMAND_REGISTRY["/team"].usage ?? "";
  for (const sub of [
    "list",
    "run",
    "status",
    "results",
    "pause",
    "resume",
    "abort",
  ]) {
    assert.ok(
      teamUsage.includes(sub),
      `/team usage must mention ${sub}: ${teamUsage}`,
    );
  }
  const help = formatHelp();
  assert.ok(help.includes("/team"), "/help must list /team");
});

test("Feishu COMMAND_REGISTRY includes every canonical command and gates privileged ones in groups (#672/#673)", async () => {
  const { CANONICAL_COMMAND_REGISTRY } = await import("kervan-ipc/gateway");
  for (const cmd of Object.keys(CANONICAL_COMMAND_REGISTRY)) {
    assert.ok(cmd in COMMAND_REGISTRY, `${cmd} missing from Feishu registry`);
  }
  const ipc = mockIpcClient(() => ({}));
  const out = await dispatchCommand(
    { name: "/shutdown", args: "" },
    {
      ipcClient: ipc as never,
      control: ipc as never,
      args: "",
      sender: "u1",
      chatId: "g1",
      isPrivateChat: false,
      sendReply: async () => {},
    },
  );
  assert.match(out ?? "", /only available in a direct message/);
  assert.equal(ipc.calls.length, 0);
});

test("/gateway logs clamps negative/zero/NaN counts and reads bounded tail asynchronously (#754)", async () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "kervan-feishu-logs-"));
  const logFile = path.join(dir, "feishu.log");
  const lines = Array.from({ length: 20 }, (_, i) => `line-${i + 1}`);
  fs.writeFileSync(logFile, lines.join("\n") + "\n");
  setGatewayInfo({
    pid: process.pid,
    startTime: Date.now(),
    logFile,
    name: "Feishu",
  });
  const ipc = mockIpcClient(() => ({}));
  try {
    const negOut = await dispatch("/gateway logs -5", ipc);
    assert.match(negOut!, /Last 1 log lines/);
    assert.match(negOut!, /line-20/);
    assert.doesNotMatch(negOut!, /line-19/);

    const zeroOut = await dispatch("/gateway logs 0", ipc);
    assert.match(zeroOut!, /Last 1 log lines/);
    assert.match(zeroOut!, /line-20/);

    const nanOut = await dispatch("/gateway logs abc", ipc);
    assert.match(nanOut!, /Last 10 log lines/);
    assert.match(nanOut!, /line-11/);
    assert.match(nanOut!, /line-20/);
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});
