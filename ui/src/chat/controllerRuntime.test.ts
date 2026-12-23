import { createEffect, createRoot } from "solid-js";
import { describe, expect, it } from "vitest";
import { respondPermission, respondTrust } from "./cardActions";
import { createRuntime, emptyTab } from "./controllerRuntime";
import { addPermissionBlock, addTrustBlock } from "./frameModel";
import type { ConnectionHandle } from "./types";

function fakeHandle(): ConnectionHandle {
  return {
    transport: {
      send: () => {},
      close: () => {},
      onFrame: () => () => {},
      onClose: () => () => {},
      onStateChange: () => () => {},
    } as unknown as ConnectionHandle["transport"],
    isOpen: () => true,
    retry: () => {},
    onClose: () => () => {},
    onStateChange: () => () => {},
  };
}

function attachOpenTab(runtime: ReturnType<typeof createRuntime>, cwd: string) {
  runtime.setState("tabs", cwd, emptyTab(cwd, "W"));
  runtime.liveConnections.set(cwd, {
    cwd,
    handle: fakeHandle(),
    offFrame: () => {},
    offClose: () => {},
    offState: () => {},
  });
}

describe("controllerRuntime", () => {
  it("flushes multiple deferred store updates inside a single batch", () => {
    const runtime = createRuntime({ persist: false });
    runtime.setState("tabs", "/a", emptyTab("/a", "A"));

    const seen: Array<{ status: string; rpcError: string | null }> = [];
    const dispose = createRoot((cleanup) => {
      createEffect(() => {
        seen.push({
          status: runtime.state.status.text,
          rpcError: runtime.state.rpcError,
        });
      });
      return cleanup;
    });

    try {
      seen.length = 0;
      runtime.runMutation("/a", (tab) => {
        tab.isBusy = true;
        runtime.deferOrRun(() => runtime.setState("status", "text", "s1"));
        runtime.deferOrRun(() => runtime.setState("rpcError", "e1"));
        runtime.deferOrRun(() => runtime.setState("status", "text", "s2"));
      });
      expect(seen).toEqual([{ status: "s2", rpcError: "e1" }]);
    } finally {
      dispose();
    }
  });

  it("runs remaining deferred callbacks after one throws, then rethrows", () => {
    const runtime = createRuntime({ persist: false });
    runtime.setState("tabs", "/a", emptyTab("/a", "A"));

    expect(() => {
      runtime.runMutation("/a", () => {
        runtime.deferOrRun(() => {
          throw new Error("boom");
        });
        runtime.deferOrRun(() => runtime.setState("rpcError", "e1"));
        runtime.deferOrRun(() => runtime.setState("status", "text", "s1"));
      });
    }).toThrow("boom");

    // Callbacks queued after the throwing one still ran in the same drain.
    expect(runtime.state.rpcError).toBe("e1");
    expect(runtime.state.status.text).toBe("s1");

    // The queue was fully drained, not retained for a later flush.
    runtime.runMutation("/a", () => {});
    expect(runtime.state.rpcError).toBe("e1");
    expect(runtime.state.status.text).toBe("s1");
  });

  it("decrements pendingPromptCount once per permission and trust decision", () => {
    const runtime = createRuntime({ persist: false });
    attachOpenTab(runtime, "/a");

    runtime.runMutation("/a", (tab) => {
      addPermissionBlock(tab, {
        toolUseId: "p1",
        toolName: "Shell",
        input: {},
      });
      addTrustBlock(tab, {
        key: "k1",
        canonicalPath: "/a",
        sha256: "abc",
      });
    });
    expect(runtime.state.tabs["/a"]?.pendingPromptCount).toBe(2);

    expect(respondPermission(runtime, "/a", "p1", "allow")).toBe(true);
    expect(runtime.state.tabs["/a"]?.pendingPromptCount).toBe(1);
    expect(respondPermission(runtime, "/a", "p1", "deny")).toBe(false);
    expect(runtime.state.tabs["/a"]?.pendingPromptCount).toBe(1);

    expect(respondTrust(runtime, "/a", "k1", "full")).toBe(true);
    expect(runtime.state.tabs["/a"]?.pendingPromptCount).toBe(0);
    expect(respondTrust(runtime, "/a", "k1", "deny")).toBe(false);
    expect(runtime.state.tabs["/a"]?.pendingPromptCount).toBe(0);
  });
});
