import { describe, expect, it } from "vitest";
import { FakeRawTransport, flush } from "../transport/fakeRawTransport";
import { GatewayProtocolTransport } from "../transport/gatewayProtocol";
import { WebSocketTransport } from "../transport/WebSocketTransport";
import {
  createRuntimeConnection,
  createTauriConnection,
} from "./tauriConnection";

function recordingFactory() {
  const raws: FakeRawTransport[] = [];
  const createRawTransport = (connectionId: string) => {
    const raw = new FakeRawTransport(connectionId);
    raws.push(raw);
    return raw;
  };
  return { raws, createRawTransport };
}

describe("createTauriConnection", () => {
  it("gives each tab its own bridge connections and initializes with its cwd", async () => {
    const { raws, createRawTransport } = recordingFactory();
    const handle = createTauriConnection("/work/proj", { createRawTransport });

    expect(raws.map((raw) => raw.connectionId)).toEqual([
      "chat:/work/proj",
      "chat:/work/proj:control",
    ]);
    expect(handle.transport).toBeInstanceOf(GatewayProtocolTransport);

    handle.transport.connect();
    await flush();
    expect(raws[0].requestFor("initialize")?.params).toMatchObject({
      cwd: "/work/proj",
      shared_session_id: "web",
    });
  });

  it("uses the home session for the home and default tabs", async () => {
    for (const cwd of ["__home__", "__default__"]) {
      const { raws, createRawTransport } = recordingFactory();
      const handle = createTauriConnection(cwd, { createRawTransport });
      handle.transport.connect();
      await flush();
      expect(raws[0].requestFor("initialize")?.params).toMatchObject({
        cwd: "",
        shared_session_id: "home",
      });
    }
  });
});

describe("createRuntimeConnection", () => {
  it("selects the Tauri connection inside the desktop webview", () => {
    const { createRawTransport } = recordingFactory();
    const handle = createRuntimeConnection("/work/proj", {
      isTauri: true,
      tauri: { createRawTransport },
    });
    expect(handle.transport).toBeInstanceOf(GatewayProtocolTransport);
  });

  it("selects the WebSocket connection in a browser", () => {
    const handle = createRuntimeConnection("/work/proj", { isTauri: false });
    expect(handle.transport).toBeInstanceOf(WebSocketTransport);
  });
});
