import { describe, expect, it } from "vitest";
import { FakeRawTransport, flush } from "./fakeRawTransport";
import { GatewayProtocolTransport } from "./gatewayProtocol";
import type { WireFrame } from "./types";

function setupWithControl() {
  const raw = new FakeRawTransport();
  const control = new FakeRawTransport();
  const transport = new GatewayProtocolTransport(raw, {
    initialize: { cwd: "/work", sharedSessionId: "web" },
    frameCwd: "/work",
    control,
  });
  const frames: WireFrame[] = [];
  transport.onFrame((frame) => frames.push(frame));
  return { raw, control, transport, frames };
}

async function openBoth(
  raw: FakeRawTransport,
  control: FakeRawTransport,
  transport: GatewayProtocolTransport,
): Promise<void> {
  transport.connect();
  await flush();
  raw.respondTo("initialize", { client_id: 7, session_id: "sess-1" });
  control.respondTo("initialize", { client_id: 8 });
  await flush();
  raw.respondTo("session.info", { turn_busy: false });
  await flush();
}

describe("GatewayProtocolTransport control channel", () => {
  it("routes abort over the control connection and emits abortDone", async () => {
    const { raw, control, transport, frames } = setupWithControl();
    await openBoth(raw, control, transport);
    frames.length = 0;

    transport.send(JSON.stringify({ action: "abort" }));
    await flush();

    expect(control.requestFor("abort")?.params).toBeNull();
    expect(raw.requestFor("abort")).toBeUndefined();
    control.respondTo("abort", {});
    await flush();
    expect(frames).toEqual([{ type: "abortDone" }]);
  });

  it("derives the allow_always rule from the tracked permission ask", async () => {
    const { raw, control, transport, frames } = setupWithControl();
    await openBoth(raw, control, transport);
    frames.length = 0;

    raw.notify("stream/event", {
      client_id: 7,
      type: "permission_request",
      tool_use_id: "t1",
      tool_name: "Bash",
    });
    transport.send(
      JSON.stringify({
        action: "permission",
        tool_use_id: "t1",
        decision: "allow_always",
      }),
    );
    await flush();

    expect(control.requestFor("permissionResponse")?.params).toEqual({
      tool_use_id: "t1",
      decision: "allow_always",
      rule: "Bash",
    });
    expect(frames).toEqual([
      {
        type: "stream",
        data: {
          client_id: 7,
          type: "permission_request",
          tool_use_id: "t1",
          tool_name: "Bash",
        },
      },
    ]);
  });

  it("derives allow_always for hyphenated and long composite MCP tool names", async () => {
    const { raw, control, transport } = setupWithControl();
    await openBoth(raw, control, transport);

    const toolName = `mcp__${"srv-a".repeat(6)}__${"tool-b".repeat(6)}`;
    expect(toolName.length).toBeGreaterThan(64);
    expect(toolName.length).toBeLessThanOrEqual(128);

    raw.notify("stream/event", {
      client_id: 7,
      type: "permission_request",
      tool_use_id: "t-mcp",
      tool_name: toolName,
    });
    transport.send(
      JSON.stringify({
        action: "permission",
        tool_use_id: "t-mcp",
        decision: "allow_always",
      }),
    );
    await flush();

    expect(control.requestFor("permissionResponse")?.params).toEqual({
      tool_use_id: "t-mcp",
      decision: "allow_always",
      rule: toolName,
    });
  });

  it("refuses allow_always for an ask this connection never saw", async () => {
    const { raw, control, transport, frames } = setupWithControl();
    await openBoth(raw, control, transport);
    frames.length = 0;

    transport.send(
      JSON.stringify({
        action: "permission",
        tool_use_id: "nope",
        decision: "allow_always",
      }),
    );
    await flush();

    expect(control.requestFor("permissionResponse")).toBeUndefined();
    expect(frames).toEqual([
      {
        type: "error",
        message:
          "No pending permission request for this tool_use_id; durable allow refused",
      },
    ]);
  });

  it("reports a distinct error when a pending ask has an ineligible tool name", async () => {
    const { raw, control, transport, frames } = setupWithControl();
    await openBoth(raw, control, transport);
    frames.length = 0;

    raw.notify("stream/event", {
      client_id: 7,
      type: "permission_request",
      tool_use_id: "t-bad",
      tool_name: "Bash(git *)",
    });
    transport.send(
      JSON.stringify({
        action: "permission",
        tool_use_id: "t-bad",
        decision: "allow_always",
      }),
    );
    await flush();

    expect(control.requestFor("permissionResponse")).toBeUndefined();
    expect(frames).toContainEqual({
      type: "error",
      message:
        "Cannot save durable allow rule because the tool name is invalid or too long; durable allow refused",
    });
  });
});

describe("GatewayProtocolTransport trust flow", () => {
  function setupTrust() {
    const raw = new FakeRawTransport();
    const grant = new FakeRawTransport();
    const transport = new GatewayProtocolTransport(raw, {
      initialize: { cwd: "/work/secret", sharedSessionId: "web" },
      frameCwd: "/work/secret",
      createGrantTransport: () => grant,
    });
    const frames: WireFrame[] = [];
    transport.onFrame((frame) => frames.push(frame));
    return { raw, grant, transport, frames };
  }

  async function refuseUntrusted(
    raw: FakeRawTransport,
    transport: GatewayProtocolTransport,
  ): Promise<void> {
    transport.connect();
    raw.respondErrorTo("initialize", {
      code: -32000,
      message: "workspace untrusted",
      data: {
        code: "workspace_untrusted",
        canonical_path: "/work/secret",
        path_sha256: "abc123",
      },
    });
    await flush();
  }

  it("shows the trust card and ends terminally on deny", async () => {
    const { raw, transport, frames } = setupTrust();
    await refuseUntrusted(raw, transport);

    expect(transport.state).toBe("open");
    expect(frames).toEqual([
      {
        type: "trustCard",
        data: {
          canonical_path: "/work/secret",
          path_sha256: "abc123",
          message: "Workspace trust is required for /work/secret.",
          cwd: "/work/secret",
          session: "web",
        },
      },
    ]);

    // Non-decision actions are dropped while the card is pending.
    transport.send(JSON.stringify({ action: "submit", prompt: "hi" }));
    expect(raw.requestFor("submitMessage")).toBeUndefined();

    transport.send(JSON.stringify({ action: "trustDecision", choice: "deny" }));
    await flush();
    expect(frames.at(-1)).toEqual({
      type: "trustDenied",
      data: { session: "web" },
    });
    expect(transport.state).toBe("closed");
  });

  it("grants trust over a fresh home-session connection on full", async () => {
    const { raw, grant, transport, frames } = setupTrust();
    await refuseUntrusted(raw, transport);
    frames.length = 0;

    transport.send(JSON.stringify({ action: "trustDecision", choice: "full" }));
    await flush();
    expect(grant.requestFor("initialize")?.params).toMatchObject({
      cwd: "/work/secret",
      shared_session_id: "home",
    });
    grant.respondTo("initialize", { client_id: 3 });
    await flush();
    expect(grant.requestFor("trust.add")?.params).toEqual({
      path: "/work/secret",
      scope: "full",
      via: "desktop",
    });
    grant.respondTo("trust.add", { entry: { path: "/work/secret" } });
    await flush();

    expect(frames).toEqual([
      {
        type: "trustGranted",
        data: {
          scope: "full",
          entry: { path: "/work/secret" },
          session: "web",
        },
      },
    ]);
    expect(transport.state).toBe("closed");
    expect(grant.state).toBe("closed");
  });
});
