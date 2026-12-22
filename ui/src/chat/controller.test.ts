import { describe, expect, it, vi } from "vitest";
import {
  CLOSE_WORKSPACE_NOT_ALLOWED,
  WORKSPACE_TRUST_CARD_REASON,
} from "../transport/closeCodes";
import { createChatController } from "./controller";
import { addSystemRow } from "./frameModel";
import { emptyTab } from "./tabModel";
import { STORAGE_KEY } from "./tabStore";
import type {
  ConnectionHandle,
  StorageLike,
  Transport,
  TransportCloseInfo,
  TransportState,
  WireFrame,
} from "./types";

interface FakeConnection {
  cwd: string;
  connection: ConnectionHandle;
  transport: {
    open: boolean;
    sent: string[];
    emitFrame(frame: WireFrame): void;
    emitState(state: TransportState, detail?: TransportCloseInfo): void;
    emitClose(info: TransportCloseInfo): void;
  };
  sent(): Array<Record<string, unknown>>;
}

function makeFake(autoOpen: boolean, cwd: string): FakeConnection {
  const frameListeners = new Set<(frame: WireFrame) => void>();
  const closeListeners = new Set<(info: TransportCloseInfo) => void>();
  const stateListeners = new Set<
    (state: TransportState, detail?: TransportCloseInfo) => void
  >();
  const sent: string[] = [];
  const transport = {
    open: false,
    sent,
    connect() {
      transport.open = true;
      if (autoOpen) transport.emitState("open");
    },
    send(data: string) {
      if (!transport.open) throw new Error("transport not open");
      sent.push(data);
    },
    onFrame(listener: (frame: WireFrame) => void) {
      frameListeners.add(listener);
      return () => frameListeners.delete(listener);
    },
    close() {
      transport.open = false;
      transport.emitState("closed");
    },
    emitFrame(frame: WireFrame) {
      for (const listener of [...frameListeners]) listener(frame);
    },
    emitState(state: TransportState, detail?: TransportCloseInfo) {
      for (const listener of [...stateListeners]) listener(state, detail);
    },
    emitClose(info: TransportCloseInfo) {
      for (const listener of [...closeListeners]) listener(info);
    },
  };
  const connection: ConnectionHandle = {
    transport: transport as unknown as Transport,
    isOpen: () => transport.open,
    retry: () => {
      transport.open = true;
      transport.emitState("open");
    },
    onClose: (listener) => {
      closeListeners.add(listener);
      return () => closeListeners.delete(listener);
    },
    onStateChange: (listener) => {
      stateListeners.add(listener);
      return () => stateListeners.delete(listener);
    },
  };
  return {
    cwd,
    connection,
    transport,
    sent: () =>
      sent.map((entry) => JSON.parse(entry) as Record<string, unknown>),
  };
}

function fakeFactory(autoOpen = true) {
  const created: FakeConnection[] = [];
  return {
    created,
    factory: (cwd: string) => {
      const fake = makeFake(autoOpen, cwd);
      created.push(fake);
      return fake.connection;
    },
    all: (cwd: string) => created.filter((entry) => entry.cwd === cwd),
    latest: (cwd: string) => {
      const matches = created.filter((entry) => entry.cwd === cwd);
      const last = matches.at(-1);
      if (!last) throw new Error("no fake connection for " + cwd);
      return last;
    },
  };
}

function memoryStorage(initial: Record<string, string> = {}) {
  const data = new Map(Object.entries(initial));
  const storage: StorageLike = {
    getItem: (key) => data.get(key) ?? null,
    setItem: (key, value) => {
      data.set(key, value);
    },
  };
  return { storage, data };
}

function parkedInfo(code: number, reason: string): TransportCloseInfo {
  return { code, reason, terminal: true, label: "", hint: "" };
}

describe("chat controller", () => {
  it("parks a background tab's talkTail and replays it once on activation (#736)", () => {
    const { factory, latest } = fakeFactory();
    const controller = createChatController({ createConnection: factory });
    controller.createTab("/alpha", "Alpha");
    controller.createTab("/beta", "Beta");
    controller.activateTab("/alpha");
    controller.connectTab("/beta");
    const alpha = latest("/alpha");
    const beta = latest("/beta");
    alpha.transport.emitFrame({
      type: "init",
      data: { session_id: "sa", message_count: 0, turn_active: false },
    });
    beta.transport.emitFrame({
      type: "init",
      data: { session_id: "sb", message_count: 4, turn_active: false },
    });
    expect(beta.sent().some((frame) => frame.method === "talkTail")).toBe(true);
    const asked = beta.sent().length;
    beta.transport.emitFrame({
      type: "rpcResult",
      method: "talkTail",
      data: {
        count: 2,
        total: 2,
        messages: [
          { role: "user", text: "earlier" },
          { role: "assistant", text: "answer" },
        ],
      },
    });
    expect(controller.state.tabs["/beta"]?.pendingTail).not.toBeNull();
    expect(controller.state.tabs["/beta"]?.rows).toHaveLength(0);
    expect(controller.state.tabs["/alpha"]?.rows).toHaveLength(0);

    controller.activateTab("/beta");
    expect(controller.state.tabs["/beta"]?.pendingTail).toBeNull();
    expect(controller.state.tabs["/beta"]?.rows.map((row) => row.kind)).toEqual(
      ["user", "assistant"],
    );
    expect(controller.state.tabs["/beta"]?.tailFetchedFor).toBe(4);
    expect(beta.sent().length).toBe(asked);
  });

  it("retains background tab streaming and tool calls while inactive (#764)", () => {
    const { factory, latest } = fakeFactory();
    const controller = createChatController({ createConnection: factory });
    controller.createTab("/alpha", "Alpha");
    controller.createTab("/beta", "Beta");
    controller.activateTab("/alpha");
    controller.connectTab("/beta");
    latest("/beta").transport.emitFrame({
      type: "stream",
      data: { type: "assistant_chunk", content: "Hello " },
    });
    latest("/beta").transport.emitFrame({
      type: "stream",
      data: { type: "assistant_chunk", content: "world" },
    });
    latest("/beta").transport.emitFrame({
      type: "stream",
      data: {
        type: "tool_use",
        tool_name: "Shell",
        tool_use_id: "t1",
        input: { command: "ls" },
      },
    });
    latest("/beta").transport.emitFrame({
      type: "stream",
      data: {
        type: "tool_result",
        tool_use_id: "t1",
        output: "ok",
        is_error: false,
      },
    });
    latest("/beta").transport.emitFrame({
      type: "stream",
      data: {
        type: "result",
        usage: { input_tokens: 10, output_tokens: 5 },
        total_cost_usd: 0.02,
      },
    });
    const beta = controller.state.tabs["/beta"]!;
    expect(beta.isStreaming).toBe(false);
    expect(beta.isBusy).toBe(false);
    expect(beta.totalCost).toBe(0.02);
    const assistant = beta.rows[0];
    expect(assistant?.kind).toBe("assistant");
    const blocks = assistant?.kind === "assistant" ? assistant.blocks : [];
    expect(blocks[0]?.kind === "text" && blocks[0].text).toBe("Hello world");
    expect(blocks.some((block) => block.kind === "tool")).toBe(true);
    expect(blocks.some((block) => block.kind === "stats")).toBe(true);
    const tool = blocks.find((block) => block.kind === "tool");
    expect(tool?.kind === "tool" && tool.card.status).toBe("ok");

    controller.activateTab("/beta");
    const assistantAfter = controller.state.tabs["/beta"]?.rows[0];
    expect(
      assistantAfter?.kind === "assistant" &&
        assistantAfter.blocks[0]?.kind === "text" &&
        assistantAfter.blocks[0].text,
    ).toBe("Hello world");
  });

  it("coerces hostile compactDone values and keeps talkTail counts structured", () => {
    const { factory, latest } = fakeFactory();
    const controller = createChatController({ createConnection: factory });
    controller.createTab("/a");
    controller.activateTab("/a");
    const conn = latest("/a");
    conn.transport.emitFrame({
      type: "compactDone",
      data: {
        tokens_before: "<img src=x onerror=window.__pwned=1>",
        tokens_after: "42",
      },
    });
    const row = controller.state.tabs["/a"]?.rows[0];
    expect(row?.kind).toBe("system");
    expect(row?.kind === "system" && row.icon).toBe("compact");
    expect(row?.kind === "system" && row.text).toBe(
      "Compacted: 0 \u2192 42 tokens",
    );
    conn.transport.emitFrame({
      type: "init",
      data: { session_id: "s", message_count: 1, turn_active: false },
    });
    conn.transport.emitFrame({
      type: "rpcResult",
      method: "talkTail",
      data: {
        count: "<img src=x onerror=window.__pwned=1>",
        total: 7,
        messages: [{ role: "user", text: "hello" }],
      },
    });
    const history = controller.state.tabs["/a"]?.rows.at(-1);
    expect(history?.kind).toBe("history");
    expect(history?.kind === "history" && history.count).toBe(
      "<img src=x onerror=window.__pwned=1>",
    );
  });

  it("answers permission and trust cards once on the owning tab's transport", () => {
    const { factory, latest } = fakeFactory();
    const controller = createChatController({ createConnection: factory });
    controller.createTab("/a");
    controller.activateTab("/a");
    const conn = latest("/a");
    conn.transport.emitFrame({
      type: "stream",
      data: {
        type: "permission_request",
        tool_name: "Shell",
        input: { command: "rm -rf /tmp/x" },
        tool_use_id: "p1",
        target_path: "/outside",
      },
    });
    expect(controller.respondPermission("/a", "p1", "allow")).toBe(true);
    expect(controller.respondPermission("/a", "p1", "deny")).toBe(false);
    expect(conn.sent()).toContainEqual({
      action: "permission",
      tool_use_id: "p1",
      decision: "allow",
    });
    const permission = controller.state.tabs["/a"]?.rows[0];
    const permCard =
      permission?.kind === "assistant"
        ? permission.blocks.find((block) => block.kind === "permission")
        : undefined;
    expect(permCard?.kind === "permission" && permCard.card.decision).toBe(
      "allow",
    );

    conn.transport.emitFrame({
      type: "trustCard",
      data: {
        canonical_path: "/outside",
        path_sha256: "abcdef1234567890",
      },
    });
    expect(controller.respondTrust("/a", "abcdef1234567890", "full")).toBe(
      true,
    );
    expect(controller.respondTrust("/a", "abcdef1234567890", "deny")).toBe(
      false,
    );
    expect(
      conn.sent().filter((frame) => frame.action === "trustDecision"),
    ).toHaveLength(1);
  });

  it("parks a terminal close, offers retry, and reconnects on press", () => {
    const { factory, latest, all } = fakeFactory();
    const controller = createChatController({ createConnection: factory });
    controller.createTab("/a");
    controller.activateTab("/a");
    latest("/a").transport.emitState(
      "parked",
      parkedInfo(CLOSE_WORKSPACE_NOT_ALLOWED, WORKSPACE_TRUST_CARD_REASON),
    );
    const tab = controller.state.tabs["/a"]!;
    expect(tab.terminal).toBe(CLOSE_WORKSPACE_NOT_ALLOWED);
    expect(tab.connected).toBe(false);
    expect(controller.state.retryOffer?.label).toBe("Workspace not validated");
    const parkRow = tab.rows.find((row) => row.kind === "system");
    expect(parkRow?.kind === "system" && parkRow.text).toContain(
      "Workspace not validated",
    );

    controller.pressRetry();
    expect(controller.state.tabs["/a"]?.terminal).toBeNull();
    expect(controller.state.retryOffer).toBeNull();
    expect(all("/a")).toHaveLength(2);
    expect(controller.state.tabs["/a"]?.connected).toBe(true);
  });

  it("renders a parked panel RPC method as a system text row and error status", () => {
    const { factory, latest } = fakeFactory();
    const controller = createChatController({ createConnection: factory });
    controller.createTab("/a");
    controller.activateTab("/a");
    latest("/a").transport.emitState(
      "parked",
      parkedInfo(CLOSE_WORKSPACE_NOT_ALLOWED, WORKSPACE_TRUST_CARD_REASON),
    );
    const hostile = '<img src=x onerror="window.__pwned=1">';
    expect(controller.panelRpc(hostile)).toBe(false);
    const last = controller.state.tabs["/a"]?.rows.at(-1);
    expect(last?.kind === "system" && last.icon).toBe("error");
    expect(last?.kind === "system" && last.text).toContain(
      hostile + " needs a connection",
    );
    expect(controller.state.status).toEqual({
      text: "Not connected \u2014 press Retry",
      tone: "error",
    });
  });

  it("probes auth on an unopened transient close and keeps the control armed", async () => {
    const fake = fakeFactory(false);
    const { factory } = fake;
    const reauthenticate = vi.fn(() => true);
    const controller = createChatController({
      createConnection: factory,
      probeAuth: async () => 401,
      reauthenticate,
    });
    controller.createTab("/a");
    controller.activateTab("/a");
    fake.created[0]!.transport.emitClose({
      code: 1006,
      reason: "",
      terminal: false,
      label: "Connection refused",
      hint: "",
    });
    await new Promise((resolve) => setTimeout(resolve, 0));
    expect(controller.state.retryOffer?.label).toBe("Auth failed");
    controller.pressRetry();
    expect(reauthenticate).toHaveBeenCalledTimes(1);
    expect(controller.state.retryOffer).toBeNull();
  });

  it("offers retry when the transport exhausts its budget", () => {
    const { factory, latest } = fakeFactory();
    const controller = createChatController({ createConnection: factory });
    controller.createTab("/a");
    controller.activateTab("/a");
    latest("/a").transport.emitState("exhausted");
    expect(controller.state.retryOffer?.label).toBe("Disconnected");
  });

  it("submits prompts, refuses while busy, and handles local slash commands", () => {
    const { factory, latest } = fakeFactory();
    const controller = createChatController({ createConnection: factory });
    controller.createTab("/a");
    controller.activateTab("/a");
    const conn = latest("/a");
    expect(controller.submitPrompt("hello")).toBe(true);
    expect(conn.sent().at(-1)).toEqual({ action: "submit", prompt: "hello" });
    expect(controller.state.tabs["/a"]?.rows[0]?.kind).toBe("user");
    expect(controller.submitPrompt("second")).toBe(false);
    expect(
      controller.state.tabs["/a"]?.rows.at(-1)?.kind === "system" &&
        controller.state.tabs["/a"]?.rows.at(-1),
    ).toMatchObject({
      icon: "warning",
      text: "A turn is running \u2014 abort it before sending",
    });

    controller.abortActive();
    expect(conn.sent().some((frame) => frame.action === "abort")).toBe(true);
    expect(controller.state.tabs["/a"]?.isBusy).toBe(false);

    expect(controller.submitPrompt("/compact")).toBe(true);
    expect(conn.sent().some((frame) => frame.action === "compact")).toBe(true);
    expect(controller.submitPrompt("/history")).toBe(true);
    expect(conn.sent().some((frame) => frame.method === "talkTail")).toBe(true);
    expect(controller.submitPrompt("/clear")).toBe(true);
    expect(controller.state.tabs["/a"]?.rows).toHaveLength(0);
  });

  it("renders a warning system row and error status on compactError", () => {
    const { factory, latest } = fakeFactory();
    const controller = createChatController({ createConnection: factory });
    controller.createTab("/a");
    controller.activateTab("/a");
    const conn = latest("/a");
    conn.transport.emitFrame({
      type: "compactError",
      message: "Summary API returned an empty summary; history left untouched",
    });
    const row = controller.state.tabs["/a"]?.rows.at(-1);
    expect(row?.kind).toBe("system");
    expect(row?.kind === "system" && row.icon).toBe("warning");
    expect(row?.kind === "system" && row.text).toBe(
      "Compaction failed: Summary API returned an empty summary; history left untouched",
    );
    expect(controller.state.status).toEqual({
      text: "Compaction failed: Summary API returned an empty summary; history left untouched",
      tone: "error",
    });
    conn.transport.emitFrame({
      type: "compactError",
      message: "Compaction failed",
    });
    const fallbackRow = controller.state.tabs["/a"]?.rows.at(-1);
    expect(fallbackRow?.kind === "system" && fallbackRow.text).toBe(
      "Compaction failed",
    );
  });

  it("restores persisted tabs on boot and omits parked tabs from storage", () => {
    const { storage, data } = memoryStorage({
      [STORAGE_KEY]: JSON.stringify({
        tabs: [
          { cwd: "/alpha", label: "Alpha" },
          { cwd: "/beta", label: "Beta" },
        ],
        active: "/beta",
      }),
    });
    const { factory, all } = fakeFactory();
    const controller = createChatController({
      createConnection: factory,
      storage,
    });
    controller.boot();
    expect(Object.keys(controller.state.tabs).sort()).toEqual([
      "/alpha",
      "/beta",
    ]);
    expect(controller.state.activeCwd).toBe("/beta");
    expect(all("/alpha")).toHaveLength(1);
    expect(all("/beta")).toHaveLength(1);

    all("/alpha")[0]!.transport.emitState(
      "parked",
      parkedInfo(CLOSE_WORKSPACE_NOT_ALLOWED, WORKSPACE_TRUST_CARD_REASON),
    );
    const saved = JSON.parse(data.get(STORAGE_KEY) ?? "{}") as {
      tabs: Array<{ cwd: string }>;
    };
    expect(saved.tabs.map((tab) => tab.cwd)).toEqual(["/beta"]);
  });

  it("normalizes legacy emoji prefixes in addSystemRow into structured icons", () => {
    const tab = emptyTab("/a");
    addSystemRow(tab, "\u{1F5DC}\uFE0F Compacted: 1 \u2192 2 tokens");
    addSystemRow(tab, "\u26A0 Not sent \u2014 busy");
    addSystemRow(tab, "\u26D4 Disconnected.");
    addSystemRow(tab, "\u{1F6E1}\uFE0F Trusted");
    addSystemRow(tab, "\u231B Still connecting");
    addSystemRow(tab, "\u2139\uFE0F Previous turn finished");
    expect(
      tab.rows.map((r) => r.kind === "system" && [r.icon, r.text]),
    ).toEqual([
      ["compact", "Compacted: 1 \u2192 2 tokens"],
      ["warning", "Not sent \u2014 busy"],
      ["error", "Disconnected."],
      ["shield", "Trusted"],
      ["clock", "Still connecting"],
      ["info", "Previous turn finished"],
    ]);
  });
});
