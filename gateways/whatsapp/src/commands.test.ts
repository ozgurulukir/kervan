/** Contract tests for the automation command family (/task, /tasks,
 * /task_stop, /history) and /mcp against the daemon's taskCreate/taskStop/
 * taskList/talkTail/listMcpServers RPC shapes. */
import test from "node:test";
import assert from "node:assert/strict";
import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import {
  dispatchCommand,
  formatHelp,
  COMMAND_REGISTRY,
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
    jid: "test@s.whatsapp.net",
    sock: {},
  } as unknown as CommandContext;
}

test("/task create sends description AND prompt (daemon requires both) and reports task_id", async () => {
  const ipc = mockIpcClient((m) =>
    m === "taskCreate" ? { task_id: "t-123" } : {},
  );
  const out = await dispatchCommand(makeCtx("/task analyze the logs", ipc));
  assert.equal(ipc.calls[0].method, "taskCreate");
  assert.deepEqual(ipc.calls[0].params, {
    description: "analyze the logs",
    prompt: "analyze the logs",
  });
  assert.match(out!, /t-123/);
  assert.doesNotMatch(out!, /undefined/);
});

test("/task stop <id> maps to taskStop with task_id param", async () => {
  const ipc = mockIpcClient(() => ({ stopped: true }));
  const out = await dispatchCommand(makeCtx("/task stop t-9", ipc));
  assert.equal(ipc.calls[0].method, "taskStop");
  assert.deepEqual(ipc.calls[0].params, { task_id: "t-9" });
  assert.match(out!, /Stopped/);
});

test("/task stop <id> reports when daemon says not stopped", async () => {
  const ipc = mockIpcClient(() => ({ stopped: false }));
  const out = await dispatchCommand(makeCtx("/task stop gone", ipc));
  assert.match(out!, /not running or not found/);
});

test("/task with multi-word text starting with 'stop' still creates (not a stop)", async () => {
  const ipc = mockIpcClient((m) =>
    m === "taskCreate" ? { task_id: "t-2" } : {},
  );
  const out = await dispatchCommand(
    makeCtx("/task stop watching error logs", ipc),
  );
  assert.equal(ipc.calls[0].method, "taskCreate");
  assert.match(out!, /t-2/);
});

test("bare '/task stop' shows usage instead of creating a junk task", async () => {
  const ipc = mockIpcClient(() => ({}));
  const out = await dispatchCommand(makeCtx("/task stop", ipc));
  assert.match(out!, /Usage/);
  assert.equal(ipc.calls.length, 0);
});

test("/task_stop alias uses the same taskStop contract", async () => {
  const ipc = mockIpcClient(() => ({ stopped: true }));
  const out = await dispatchCommand(makeCtx("/task_stop t-7", ipc));
  assert.equal(ipc.calls[0].method, "taskStop");
  assert.deepEqual(ipc.calls[0].params, { task_id: "t-7" });
  assert.match(out!, /Stopped/);
});

test("/tasks renders Failed enum objects from the daemon", async () => {
  const ipc = mockIpcClient(() => ({
    tasks: [
      { id: "a", description: "ok one", status: "Completed" },
      { id: "b", description: "bad one", status: { Failed: "boom" } },
    ],
  }));
  const out = await dispatchCommand(makeCtx("/tasks", ipc));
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
  const out = await dispatchCommand(makeCtx("/history", ipc));
  assert.equal(ipc.calls[0].method, "talkTail");
  assert.deepEqual(ipc.calls[0].params, { count: 10 });
  assert.match(out!, /fix the login flow/);
  assert.doesNotMatch(out!, /undefined/);
});

test("/task with no args shows usage, no RPC", async () => {
  const ipc = mockIpcClient(() => ({}));
  const out = await dispatchCommand(makeCtx("/task", ipc));
  assert.match(out!, /Usage/);
  assert.equal(ipc.calls.length, 0);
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
  const out = await dispatchCommand(makeCtx("/mcp", ipc));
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
  await dispatchCommand(makeCtx("/projects p1", ipc));
  assert.equal(ipc.calls[0].method, "projectsSwitch");

  // Second dispatch builds a fresh bridge; the shared session state must
  // still resolve the status target instead of erroring.
  await dispatchCommand(makeCtx("/projects status", ipc));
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

test("WhatsApp COMMAND_REGISTRY includes every canonical command and gates privileged ones in groups (#672/#673)", async () => {
  const { CANONICAL_COMMAND_REGISTRY } = await import("kervan-ipc/gateway");
  for (const cmd of Object.keys(CANONICAL_COMMAND_REGISTRY)) {
    assert.ok(cmd in COMMAND_REGISTRY, `${cmd} missing from WhatsApp registry`);
  }
  const ipc = mockIpcClient(() => ({}));
  const out = await dispatchCommand({
    ...makeCtx("/shutdown", ipc),
    isPrivateChat: false,
  });
  assert.match(out ?? "", /only available in a direct message/);
  assert.equal(ipc.calls.length, 0);
});

test("/gateway logs reads a bounded tail, never the whole log, on the message path (#1201)", async () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "wa-logs-"));
  const logFile = path.join(dir, "gateway.log");
  const head = `HEAD_MARKER_${"x".repeat(128 * 1024)}`;
  const tail = Array.from({ length: 20 }, (_, i) => `TAIL_MARKER_${i}`).join(
    "\n",
  );
  fs.writeFileSync(logFile, `${head}\n${tail}\n`);
  setGatewayInfo({
    pid: process.pid,
    startTime: Date.now(),
    logFile,
    name: "WhatsApp",
  });

  try {
    const out = await dispatchCommand(
      makeCtx(
        "/gateway logs 5",
        mockIpcClient(() => ({})),
      ),
    );
    assert.match(out ?? "", /TAIL_MARKER_19/);
    assert.match(out ?? "", /TAIL_MARKER_15/);
    assert.doesNotMatch(out ?? "", /HEAD_MARKER/);
    assert.doesNotMatch(out ?? "", /TAIL_MARKER_14\b/);

    // Structural guard: a future reintroduction of a whole-file synchronous
    // read cannot pass the behavioural test above on a small CI log.
    const source = fs.readFileSync(
      new URL("./commands.ts", import.meta.url),
      "utf8",
    );
    assert.doesNotMatch(source, /fs\.readFileSync/);
    assert.match(source, /LOG_TAIL_READ_BYTES\s*=\s*64\s*\*\s*1024/);
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

test("/gateway logs reports a missing file and clamps the requested line count (#1201)", async () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "wa-logs-missing-"));
  const logFile = path.join(dir, "absent.log");
  setGatewayInfo({
    pid: process.pid,
    startTime: Date.now(),
    logFile,
    name: "WhatsApp",
  });
  try {
    const missing = await dispatchCommand(
      makeCtx(
        "/gateway logs",
        mockIpcClient(() => ({})),
      ),
    );
    assert.match(missing ?? "", /Log file not found/);
    fs.writeFileSync(logFile, "one\ntwo\nthree\n");
    const out = await dispatchCommand(
      makeCtx(
        "/gateway logs 99999",
        mockIpcClient(() => ({})),
      ),
    );
    assert.match(out ?? "", /one\ntwo\nthree/);
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

test("/gateway logs keeps the newest requested line after a long middle line (#1227)", async () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "wa-logs-long-"));
  const logFile = path.join(dir, "gateway.log");
  fs.writeFileSync(logFile, `a\nb\nc\n${"X".repeat(4000)}\nFINAL_MARKER\n`);
  setGatewayInfo({
    pid: process.pid,
    startTime: Date.now(),
    logFile,
    name: "WhatsApp",
  });
  try {
    const out = await dispatchCommand(
      makeCtx(
        "/gateway logs 3",
        mockIpcClient(() => ({})),
      ),
    );
    assert.match(out ?? "", /Last 3 log lines/);
    assert.match(out ?? "", /FINAL_MARKER/);
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

test("/gateway logs clamps the requested line count to 50 (#1227)", async () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "wa-logs-clamp-"));
  const logFile = path.join(dir, "gateway.log");
  const lines = Array.from({ length: 60 }, (_, i) => `LINE_${i + 1}`);
  fs.writeFileSync(logFile, `${lines.join("\n")}\n`);
  setGatewayInfo({
    pid: process.pid,
    startTime: Date.now(),
    logFile,
    name: "WhatsApp",
  });
  try {
    const out = await dispatchCommand(
      makeCtx(
        "/gateway logs 99999",
        mockIpcClient(() => ({})),
      ),
    );
    assert.match(out ?? "", /Last 50 log lines/);
    assert.match(out ?? "", /LINE_11/);
    assert.doesNotMatch(out ?? "", /LINE_10\b/);
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});
