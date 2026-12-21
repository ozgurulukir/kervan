import { describe, expect, it, vi } from "vitest";
import { FakeTransport } from "./fakeTransport";
import {
  onMailboxResult,
  onRpcResult,
  panelRpcFor,
  sendMailbox,
  sendRpc,
} from "./panelTransport";

describe("sendRpc", () => {
  it("sends an rpc frame with params when given", () => {
    const t = new FakeTransport();
    expect(sendRpc(t, "sessionsList", {})).toBe(true);
    expect(t.sent).toEqual([
      { action: "rpc", method: "sessionsList", params: {} },
    ]);
  });

  it("omits params entirely for unit-variant methods", () => {
    const t = new FakeTransport();
    sendRpc(t, "config.model");
    expect(t.sent).toEqual([{ action: "rpc", method: "config.model" }]);
    expect("params" in (t.sent[0] as object)).toBe(false);
  });

  it("returns false instead of throwing when the transport is closed", () => {
    const t = new FakeTransport();
    t.failSends = 1;
    expect(sendRpc(t, "cronList")).toBe(false);
    expect(t.sent).toEqual([]);
  });

  it("binds a PanelRpc to one transport", () => {
    const t = new FakeTransport();
    const rpc = panelRpcFor(t);
    rpc("taskStop", { task_id: "t1" });
    expect(t.sent).toEqual([
      { action: "rpc", method: "taskStop", params: { task_id: "t1" } },
    ]);
  });
});

describe("sendMailbox", () => {
  it("sends a mailbox frame with the method and params", () => {
    const t = new FakeTransport();
    expect(sendMailbox(t, "mailbox.thread", { correlation_id: "c1" })).toBe(
      true,
    );
    expect(t.sent).toEqual([
      {
        action: "mailbox",
        method: "mailbox.thread",
        params: { correlation_id: "c1" },
      },
    ]);
  });

  it("returns false when the transport is closed", () => {
    const t = new FakeTransport();
    t.failSends = 1;
    expect(sendMailbox(t, "mailbox.list")).toBe(false);
  });
});

describe("onRpcResult", () => {
  it("delivers only rpcResult frames for the subscribed method", () => {
    const t = new FakeTransport();
    const seen: unknown[] = [];
    const off = onRpcResult(t, "cronList", (data) => seen.push(data));
    t.emit({ type: "rpcResult", method: "taskList", data: [1] });
    t.emit({ type: "stream", data: [2] });
    t.emit({ type: "rpcResult", method: "cronList", data: [{ id: "j" }] });
    expect(seen).toEqual([[{ id: "j" }]]);
    off();
    t.emit({ type: "rpcResult", method: "cronList", data: [] });
    expect(seen).toHaveLength(1);
  });

  it("passes the whole frame as the second callback argument", () => {
    const t = new FakeTransport();
    const cb = vi.fn();
    onRpcResult(t, "m", cb);
    t.emit({ type: "rpcResult", method: "m", data: 1, extra: "x" });
    expect(cb).toHaveBeenCalledWith(1, expect.objectContaining({ extra: "x" }));
  });
});

describe("onMailboxResult", () => {
  it("delivers only mailboxResult frames until unsubscribed", () => {
    const t = new FakeTransport();
    const seen: string[] = [];
    const off = onMailboxResult(t, (frame) => seen.push(String(frame.method)));
    t.emit({ type: "rpcResult", method: "mailbox.list", data: {} });
    t.emit({ type: "mailboxResult", method: "mailbox.list", data: {} });
    off();
    t.emit({ type: "mailboxResult", method: "mailbox.health", data: {} });
    expect(seen).toEqual(["mailbox.list"]);
  });
});
