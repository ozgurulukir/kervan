import { describe, test } from "node:test";
import assert from "node:assert/strict";
import * as net from "node:net";
import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import {
  attachTuiControlChannel,
  buildTuiInitParams,
  createIpcConnection,
  sendMessage,
  subscribeToEvents,
} from "./ipc.js";
import type { IpcClient } from "../client.js";
import { ONE_SHOT_TURN_TIMEOUT_MS } from "../cli/oneShot.js";
import { unixSocketTest } from "../socketTestSupport.js";
import type { Action } from "./types.js";

function createFakeClient() {
  const listeners = new Map<string, Array<(params: unknown) => void>>();
  const requests: Array<{
    method: string;
    params: unknown;
    timeoutMs?: number;
  }> = [];

  const client = {
    onNotification(method: string, handler: (params: unknown) => void) {
      const list = listeners.get(method) ?? [];
      list.push(handler);
      listeners.set(method, list);
      return () => {
        const cur = listeners.get(method) ?? [];
        listeners.set(
          method,
          cur.filter((h) => h !== handler),
        );
      };
    },
    async request(method: string, params?: unknown, timeoutMs?: number) {
      requests.push({ method, params, timeoutMs });
      return {};
    },
    emit(method: string, params: unknown) {
      for (const h of listeners.get(method) ?? []) {
        h(params);
      }
    },
    listenerCount(method: string) {
      return (listeners.get(method) ?? []).length;
    },
  };

  return { client: client as unknown as IpcClient & typeof client, requests };
}

async function withMockSocketServer(
  onRequest: (req: { id: number; method: string; params: unknown }) => {
    result?: unknown;
    error?: { code: number; message: string };
  },
  run: (socketPath: string) => Promise<void>,
) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "kervan-tui-ipc-"));
  const socketPath = path.join(dir, "test.sock");
  const server = net.createServer((socket) => {
    let buf = "";
    socket.on("data", (chunk) => {
      buf += chunk.toString("utf8");
      let idx: number;
      while ((idx = buf.indexOf("\n")) !== -1) {
        const line = buf.slice(0, idx).trim();
        buf = buf.slice(idx + 1);
        if (!line) continue;
        const msg = JSON.parse(line);
        const resp = onRequest(msg);
        socket.write(
          JSON.stringify({ jsonrpc: "2.0", id: msg.id, ...resp }) + "\n",
        );
      }
    });
  });

  await new Promise<void>((resolve) => server.listen(socketPath, resolve));
  try {
    await run(socketPath);
  } finally {
    await new Promise<void>((resolve) => server.close(() => resolve()));
    fs.rmSync(dir, { recursive: true, force: true });
  }
}

describe("tui/ipc", () => {
  test("buildTuiInitParams includes shared_session_id=tui and defaults cwd", () => {
    const params = buildTuiInitParams({
      socketPath: "/tmp/k.sock",
      model: "glm-5",
    });
    assert.equal(params.cwd, process.cwd());
    assert.equal(params.model, "glm-5");
    assert.equal(params.shared_session_id, "tui");
    assert.deepEqual(params.settings, {});

    const custom = buildTuiInitParams({
      socketPath: "/tmp/k.sock",
      cwd: "/tmp/proj",
    });
    assert.equal(custom.cwd, "/tmp/proj");
  });

  unixSocketTest(
    "createIpcConnection sends initialize and tolerates initialize errors",
    async () => {
      let seenMethod = "";
      await withMockSocketServer(
        (req) => {
          seenMethod = req.method;
          return { result: { session_id: "tui" } };
        },
        async (socketPath) => {
          const client = await createIpcConnection({
            socketPath,
            cwd: "/tmp/x",
          });
          assert.equal(seenMethod, "initialize");
          client.disconnect();
        },
      );

      await withMockSocketServer(
        () => ({ error: { code: -32601, message: "method not found" } }),
        async (socketPath) => {
          const client = await createIpcConnection({ socketPath });
          assert.ok(client);
          client.disconnect();
        },
      );
    },
  );

  test("attachTuiControlChannel falls back to main client when socket fails", async () => {
    const { client, requests } = createFakeClient();
    const channel = await attachTuiControlChannel(client, {
      socketPath: "/tmp/definitely-missing-kervan-socket.sock",
    });
    await channel.request("permissionResponse", {
      tool_use_id: "tu_1",
      decision: "allow",
    });
    assert.equal(requests.length, 1);
    assert.equal(requests[0].method, "permissionResponse");
    await channel.close();
  });

  test("subscribeToEvents batches assistant/thinking chunks and flushes on result", async () => {
    const { client } = createFakeClient();
    const actions: Action[] = [];
    const unsub = subscribeToEvents(client, (a) => actions.push(a));

    client.emit("stream/event", { type: "assistant_chunk", content: "Hel" });
    client.emit("stream/event", { type: "assistant_chunk", content: "lo" });
    client.emit("stream/event", { type: "thinking_chunk", content: "hmm" });
    assert.equal(
      actions.length,
      0,
      "chunks are buffered before flush interval",
    );

    await new Promise((r) => setTimeout(r, 95));
    assert.deepEqual(actions, [
      { type: "APPEND_STREAM", payload: "Hello" },
      { type: "APPEND_THINKING", payload: "hmm" },
    ]);

    actions.length = 0;
    client.emit("stream/event", { type: "assistant_chunk", content: "tail" });
    client.emit("stream/event", {
      type: "result",
      // Wire shape per models/message.rs Usage: token counts only - the
      // daemon never sends a cost field, the TUI derives totals itself.
      usage: { input_tokens: 10, output_tokens: 5 },
    });

    assert.deepEqual(actions, [
      { type: "APPEND_STREAM", payload: "tail" },
      { type: "SET_STREAMING", payload: false },
      {
        type: "UPDATE_USAGE",
        payload: {
          promptTokens: 10,
          completionTokens: 5,
          totalTokens: 15,
          cost: 0,
        },
      },
    ]);

    unsub();
    assert.equal(client.listenerCount("stream/event"), 0);
    assert.equal(client.listenerCount("error"), 0);
  });

  test("subscribeToEvents refreshes streaming refs for a result-only final chunk", () => {
    const { client } = createFakeClient();
    const actions: Action[] = [];
    const streamRef = { current: "" };
    const thinkingRef = { current: "" };
    const unsub = subscribeToEvents(
      client,
      (a) => actions.push(a),
      streamRef,
      thinkingRef,
    );

    // Final chunks arrive but no timer flush happens before the result event.
    client.emit("stream/event", { type: "assistant_chunk", content: "final " });
    client.emit("stream/event", { type: "assistant_chunk", content: "chunk" });
    client.emit("stream/event", { type: "thinking_chunk", content: "thought" });
    assert.equal(streamRef.current, "", "still buffered before result");

    client.emit("stream/event", { type: "result" });

    // The ref must be fresh the instant the App result handler reads it.
    assert.equal(streamRef.current, "final chunk");
    assert.equal(thinkingRef.current, "thought");
    assert.deepEqual(actions, [
      { type: "APPEND_STREAM", payload: "final chunk" },
      { type: "APPEND_THINKING", payload: "thought" },
      { type: "SET_STREAMING", payload: false },
    ]);

    unsub();
  });

  test("subscribeToEvents handles tool_use, tool_result, permission_request, and errors", () => {
    const { client } = createFakeClient();
    const actions: Action[] = [];
    const unsub = subscribeToEvents(client, (a) => actions.push(a));

    client.emit("stream/event", {
      type: "tool_use",
      tool_name: "Bash",
      tool_use_id: "tu_1",
      input: { command: "ls" },
    });
    client.emit("stream/event", {
      type: "tool_result",
      tool_use_id: "tu_1",
      output: { ok: true },
      is_error: false,
    });
    client.emit("stream/event", {
      type: "permission_request",
      tool_use_id: "",
      tool_name: "Bash",
    });
    client.emit("stream/event", {
      type: "permission_request",
      tool_use_id: "tu_2",
      tool_name: "Write",
      input: { path: "/tmp/a" },
      ask_timeout_secs: 60,
      target_path: "/tmp/a",
    });
    client.emit("stream/event", {
      type: "error",
      error: { message: "boom" },
    });
    client.emit("error", { message: "direct error" });

    assert.equal(actions.length, 5);
    assert.deepEqual(actions[0], {
      type: "ADD_TOOL_USE",
      payload: { toolName: "Bash", toolId: "tu_1", input: { command: "ls" } },
    });
    assert.deepEqual(actions[1], {
      type: "ADD_TOOL_RESULT",
      payload: {
        toolId: "tu_1",
        output: JSON.stringify({ ok: true }, null, 2),
        isError: false,
      },
    });
    assert.equal(actions[2].type, "QUEUE_PERMISSION");
    assert.deepEqual(actions[3], { type: "SET_ERROR", payload: "boom" });
    assert.deepEqual(actions[4], {
      type: "SET_ERROR",
      payload: "direct error",
    });

    unsub();
  });

  test("sendMessage dispatches submitMessage RPC with long turn timeout (#671)", async () => {
    const { client, requests } = createFakeClient();
    await sendMessage(client, "hello world");
    assert.deepEqual(requests, [
      {
        method: "submitMessage",
        params: { prompt: "hello world", uuid: null, attachments: null },
        timeoutMs: ONE_SHOT_TURN_TIMEOUT_MS,
      },
    ]);
    assert.ok(ONE_SHOT_TURN_TIMEOUT_MS > 30_000);
  });

  test("subscribeToEvents clears pending flushTimer on unsubscribe (#752)", async () => {
    const { client } = createFakeClient();
    const actions: Action[] = [];
    const unsub = subscribeToEvents(client, (a) => actions.push(a));

    client.emit("stream/event", { type: "assistant_chunk", content: "hello" });
    unsub();

    // Wait longer than FLUSH_INTERVAL_MS (70ms) and verify no stale dispatch fires.
    await new Promise((r) => setTimeout(r, 120));
    assert.deepEqual(actions, []);
  });
});
