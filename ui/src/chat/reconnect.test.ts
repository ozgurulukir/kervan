import { describe, expect, it } from "vitest";
import {
  CLOSE_QUIT,
  CLOSE_WORKSPACE_NOT_ALLOWED,
  QUIT_REASON,
  WORKSPACE_OUTSIDE_ROOTS_REASON,
} from "../transport/closeCodes";
import {
  armParkedRetry,
  handleBudgetExhausted,
  handleClose,
  handleDrop,
  handleTerminalClose,
  reviveIfDead,
  type ReconnectTab,
  type RetryControl,
} from "./reconnect";

function tab(overrides: Partial<ReconnectTab> = {}): ReconnectTab {
  return {
    terminal: null,
    terminalReason: null,
    reconnectAttempts: 0,
    connected: false,
    opened: true,
    ...overrides,
  };
}

function fakeControl() {
  const offered: Array<{ statusText?: string; cwd?: string }> = [];
  let disarm: (() => void) | null = null;
  const control: RetryControl = {
    offer(_onRetry, statusText, cwd) {
      offered.push({ statusText, cwd });
      disarm = () => {};
      return disarm;
    },
    release() {},
  };
  return { control, offered };
}

describe("reconnect policy", () => {
  it("plans retries with jitter and spends the budget after 8", () => {
    const first = handleDrop(tab(), { isActive: true, cwd: "/w" });
    expect(first?.attempts).toBe(1);
    const spent = tab({ reconnectAttempts: 8 });
    const said: string[] = [];
    const statuses: string[] = [];
    expect(
      handleDrop(spent, {
        isActive: false,
        cwd: "/w",
        addSystemMessage: (text) => said.push(text),
        setStatus: (text) => statuses.push(text),
      }),
    ).toBeNull();
    expect(said[0]).toContain("retry budget spent");
    expect(statuses).toEqual([]);
  });

  it("parks a terminal close and arms one scoped retry control", () => {
    const target = tab();
    const messages: string[] = [];
    let parked = 0;
    const { control, offered } = fakeControl();
    let retried = 0;
    handleTerminalClose(target, {
      code: CLOSE_WORKSPACE_NOT_ALLOWED,
      reason: WORKSPACE_OUTSIDE_ROOTS_REASON,
      isActive: true,
      cwd: "/w",
      control,
      onRetry: () => retried++,
      onParked: () => parked++,
      addSystemMessage: (text) => {
        messages.push(text);
        return "row";
      },
    });
    expect(target.terminal).toBe(CLOSE_WORKSPACE_NOT_ALLOWED);
    expect(target.terminalReason).toBe(WORKSPACE_OUTSIDE_ROOTS_REASON);
    expect(parked).toBe(1);
    expect(messages[0]).toContain("Workspace outside allowed roots");
    expect(offered[0]?.statusText).toContain("Workspace outside allowed roots");
    expect(
      armParkedRetry(target, {
        isActive: true,
        cwd: "/w",
        control,
        onRetry: () => retried++,
      }),
    ).toBe(true);
    expect(retried).toBe(0);
  });

  it("treats /quit (1000 + reason) as terminal, bare 1000 as transient", async () => {
    const quit = tab();
    const result = await handleClose(
      quit,
      { code: CLOSE_QUIT, reason: QUIT_REASON },
      { isActive: false, cwd: "/w" },
    );
    expect(result).toBeNull();
    expect(quit.terminal).toBe(CLOSE_QUIT);
    const bare = await handleClose(
      tab(),
      { code: CLOSE_QUIT, reason: "normal closure" },
      { isActive: true, cwd: "/w" },
    );
    expect(bare?.attempts).toBe(1);
  });

  it("probes auth for an unopened socket and keeps retry armed on 401", async () => {
    const target = tab({ opened: false });
    const { control, offered } = fakeControl();
    let prompted = 0;
    const result = await handleClose(
      target,
      { code: 1006, reason: "" },
      {
        isActive: true,
        cwd: "/w",
        probeAuth: async () => 401,
        control,
        reauthenticate: () => {
          prompted += 1;
          return false;
        },
      },
    );
    expect(result).toBeNull();
    expect(offered).toHaveLength(1);
    expect(offered[0]?.statusText).toBe("Auth failed");
    expect(prompted).toBe(0);
  });

  it("revives only a tab with no live socket, no timer and no terminal park", () => {
    let connects = 0;
    expect(
      reviveIfDead(tab({ connected: true }), "/w", () => connects++, {
        isLive: () => true,
      }),
    ).toBe(false);
    expect(
      reviveIfDead(tab({ terminal: 4403 }), "/w", () => connects++, {
        isLive: () => false,
      }),
    ).toBe(false);
    const dead = tab();
    expect(
      reviveIfDead(dead, "/w", () => connects++, { isLive: () => false }),
    ).toBe(true);
    expect(connects).toBe(1);
    expect(dead.reconnectAttempts).toBe(0);
  });

  it("offers one control for an exhausted active tab", () => {
    const { control, offered } = fakeControl();
    const said: string[] = [];
    handleBudgetExhausted({
      isActive: true,
      cwd: "/w",
      control,
      addSystemMessage: (text) => said.push(text),
    });
    expect(offered).toHaveLength(1);
    expect(said).toEqual([]);
  });
});
