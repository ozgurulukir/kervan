import { describe, expect, it } from "vitest";
import { FakeRawTransport, flush } from "./fakeRawTransport";
import { GatewayProtocolTransport } from "./gatewayProtocol";
import type { WireFrame } from "./types";

function setup(options?: { cwd?: string; sharedSessionId?: string }) {
  const raw = new FakeRawTransport();
  const transport = new GatewayProtocolTransport(raw, {
    initialize: {
      cwd: options?.cwd ?? "/work",
      sharedSessionId: options?.sharedSessionId ?? "web",
    },
    frameCwd: options?.cwd ?? "/work",
  });
  const frames: WireFrame[] = [];
  transport.onFrame((frame) => frames.push(frame));
  return { raw, transport, frames };
}

async function openWithInit(
  raw: FakeRawTransport,
  transport: GatewayProtocolTransport,
): Promise<void> {
  transport.connect();
  raw.respondTo("initialize", {
    client_id: 7,
    session_id: "sess-1",
    message_count: 3,
  });
  await flush();
  raw.respondTo("session.info", { turn_busy: true, session_id: "sess-1" });
  await flush();
}

describe("GatewayProtocolTransport handshake", () => {
  it("initializes, probes turn state, and synthesizes the init frame", async () => {
    const { raw, transport, frames } = setup();
    await openWithInit(raw, transport);

    const init = raw.requestFor("initialize");
    expect(init?.params).toMatchObject({
      cwd: "/work",
      protocol_version: "1",
      shared_session_id: "web",
    });
    expect(transport.state).toBe("open");
    expect(frames).toEqual([
      {
        type: "init",
        cwd: "/work",
        daemon: { pid: 0 },
        data: {
          client_id: 7,
          session_id: "sess-1",
          message_count: 3,
          turn_active: true,
          turn_outcome: null,
        },
      },
    ]);
  });

  it("throws on send before open", () => {
    const { transport } = setup();
    expect(() =>
      transport.send(JSON.stringify({ action: "submit", prompt: "hi" })),
    ).toThrow("not open");
  });

  it("retries the handshake after a drop mid-initialize instead of closing", async () => {
    const { raw, transport, frames } = setup();
    transport.connect();
    expect(raw.requestFor("initialize")).toBeDefined();

    // Bridge drops before initialize answers; the rejection must not
    // surface as a fatal error — the reconnect re-handshakes.
    raw.setState("reconnecting");
    await flush();
    raw.setState("open");
    await flush();

    raw.respondTo("initialize", { client_id: 7, session_id: "sess-1" });
    await flush();
    raw.respondTo("session.info", { turn_busy: false });
    await flush();

    expect(transport.state).toBe("open");
    expect(frames.filter((frame) => frame.type === "error")).toEqual([]);
    expect(frames.filter((frame) => frame.type === "init")).toHaveLength(1);
  });

  it("closes with an error frame when initialize fails", async () => {
    const { raw, transport, frames } = setup();
    transport.connect();
    raw.respondErrorTo("initialize", { code: -32000, message: "boom" });
    await flush();
    expect(frames).toEqual([
      {
        type: "error",
        message: "Failed to connect to daemon; see desktop log.",
      },
    ]);
    expect(transport.state).toBe("closed");
  });
});

describe("GatewayProtocolTransport stream routing", () => {
  it("forwards own stream events and drops foreign or orphan-terminal ones", async () => {
    const { raw, transport, frames } = setup();
    await openWithInit(raw, transport);
    frames.length = 0;

    raw.notify("stream/event", {
      client_id: 7,
      type: "assistant_text",
      text: "hi",
    });
    raw.notify("stream/event", {
      client_id: 99,
      type: "assistant_text",
      text: "not mine",
    });
    raw.notify("stream/event", { client_id: 7, type: "result" });
    raw.notify("catalog/event", { topic: "x" });
    raw.notify("team/started", { id: "t1" });

    expect(frames).toEqual([
      {
        type: "stream",
        data: { client_id: 7, type: "assistant_text", text: "hi" },
      },
      { type: "catalogEvent", data: { topic: "x" } },
      { type: "teamEvent", method: "team/started", data: { id: "t1" } },
    ]);
  });
});

describe("GatewayProtocolTransport actions", () => {
  it("translates submit to submitMessage and emits submitDone", async () => {
    const { raw, transport, frames } = setup();
    await openWithInit(raw, transport);
    frames.length = 0;

    transport.send(JSON.stringify({ action: "submit", prompt: "hello" }));
    expect(raw.requestFor("submitMessage")?.params).toEqual({
      prompt: "hello",
    });
    // A terminal stream event during the turn forwards.
    raw.notify("stream/event", { client_id: 7, type: "result" });
    raw.respondTo("submitMessage", { ok: true });
    await flush();

    expect(frames).toEqual([
      { type: "stream", data: { client_id: 7, type: "result" } },
      { type: "submitDone", data: { ok: true } },
    ]);
  });

  it("emits submitRejected with busy framing on a busy refusal", async () => {
    const { raw, transport, frames } = setup();
    await openWithInit(raw, transport);
    frames.length = 0;

    transport.send(JSON.stringify({ action: "submit", prompt: "hello" }));
    raw.respondErrorTo("submitMessage", {
      code: -32001,
      message: "session busy",
    });
    await flush();

    expect(frames).toEqual([
      {
        type: "submitRejected",
        message: "Another turn is already running in this session",
        action: "submit",
        busy: true,
        code: -32001,
      },
    ]);
  });

  it("emits compactError when compact RPC fails", async () => {
    const { raw, transport, frames } = setup();
    await openWithInit(raw, transport);
    frames.length = 0;

    transport.send(JSON.stringify({ action: "compact" }));
    raw.respondErrorTo("compact", {
      code: -32000,
      message: "Summary API returned an empty summary; history left untouched",
    });
    await flush();

    expect(frames).toEqual([
      {
        type: "compactError",
        message:
          "Summary API returned an empty summary; history left untouched",
      },
    ]);
  });

  it("translates rpc actions and emits rpcResult", async () => {
    const { raw, transport, frames } = setup();
    await openWithInit(raw, transport);
    frames.length = 0;

    transport.send(
      JSON.stringify({
        action: "rpc",
        method: "talkTail",
        params: { count: 5 },
      }),
    );
    expect(raw.requestFor("talkTail")?.params).toEqual({ count: 5 });
    raw.respondTo("talkTail", { messages: [] });
    await flush();

    expect(frames).toEqual([
      { type: "rpcResult", method: "talkTail", data: { messages: [] } },
    ]);
  });

  it("acks SmartUI form submissions around a submitMessage turn", async () => {
    const { raw, transport, frames } = setup();
    await openWithInit(raw, transport);
    frames.length = 0;

    transport.send(
      JSON.stringify({
        action: "form",
        id: "f1",
        form: { form: "ask", action: "go", values: { x: 1 } },
      }),
    );
    expect(frames).toEqual([
      { type: "formAck", id: "f1", ok: true, message: "submitted" },
    ]);
    expect(raw.requestFor("submitMessage")?.params).toEqual({
      prompt: '[smartui:form] {"form":"ask","action":"go","values":{"x":1}}',
    });
    raw.respondTo("submitMessage", {});
    await flush();
    expect(frames.at(-1)).toEqual({
      type: "formAck",
      id: "f1",
      ok: true,
      message: "agent turn completed",
    });
  });

  it("reports unknown actions and the desktop data-channel limitation", async () => {
    const { transport, raw } = setup();
    const frames: WireFrame[] = [];
    transport.onFrame((frame) => frames.push(frame));
    await openWithInit(raw, transport);
    frames.length = 0;

    transport.send(JSON.stringify({ action: "teleport" }));
    transport.send(JSON.stringify({ action: "data", id: "d1", op: "watch" }));
    transport.send("not json");

    expect(frames).toEqual([
      { type: "error", message: "Unknown action: teleport" },
      {
        type: "data",
        id: "d1",
        op: "error",
        message: "Live data channel is not available on desktop yet",
      },
      { type: "error", message: "malformed frame" },
    ]);
  });
});
