import { describe, test } from "node:test";
import assert from "node:assert/strict";
import {
  FEISHU_MAX_REPLY_CHUNKS,
  parseCardActionLine,
  parseIncomingEventLine,
  sendPlainReply,
  sendReply,
} from "./gateway.js";
import {
  MAX_RECONNECT_ATTEMPTS,
  handleDaemonDisconnect,
  reconnectDelayMs,
  reconnectToDaemon,
} from "./reconnect.js";

describe("feishu gateway chunk-send and consumer plumbing", () => {
  test("sendReply formats markdown and sends each chunk with markdown=true", async () => {
    const sent: Array<{ chatId: string; text: string; markdown?: boolean }> =
      [];
    const longText = Array.from(
      { length: 120 },
      (_, i) => `Line ${i}: **bold**`,
    ).join("\n");

    await sendReply("oc_chat1", longText, async (chatId, text, markdown) => {
      sent.push({ chatId, text, markdown });
    });

    assert.ok(sent.length >= 1);
    for (const chunk of sent) {
      assert.equal(chunk.chatId, "oc_chat1");
      assert.equal(chunk.markdown, true);
      assert.ok(chunk.text.length > 0);
    }
  });

  test("sendReply splits long formatted replies instead of slicing them (#1202)", async () => {
    const sent: string[] = [];
    const longText = Array.from(
      { length: 1500 },
      (_, i) => `Line ${i} end`,
    ).join("\n");
    await sendReply("oc_chat1", longText, async (_chatId, text) => {
      sent.push(text);
    });
    assert.ok(sent.length >= 2, "expected continuation messages");
    assert.ok(sent.every((chunk) => chunk.length <= 15000));
    assert.equal(sent.join(""), longText);
    assert.match(sent[sent.length - 1], /end$/);
  });

  test("a pathological reply is capped with an explicit truncation notice (#1202 review)", async () => {
    const sent: string[] = [];
    const longText = "x".repeat(15_000 * (FEISHU_MAX_REPLY_CHUNKS + 2));
    await sendReply("oc_chat1", longText, async (_chatId, text) => {
      sent.push(text);
    });
    assert.equal(sent.length, FEISHU_MAX_REPLY_CHUNKS + 1);
    assert.match(sent[sent.length - 1], /reply truncated/);
  });

  test("sendPlainReply splits long text and sends each chunk with markdown=false", async () => {
    const sent: Array<{ chatId: string; text: string; markdown?: boolean }> =
      [];
    const longText = "x".repeat(16000);

    await sendPlainReply(
      "oc_chat2",
      longText,
      async (chatId, text, markdown) => {
        sent.push({ chatId, text, markdown });
      },
    );

    assert.ok(
      sent.length >= 2,
      "expected multiple chunks for 16000-char message",
    );
    assert.equal(sent.map((c) => c.text).join(""), longText);
    for (const chunk of sent) {
      assert.equal(chunk.chatId, "oc_chat2");
      assert.equal(chunk.markdown, false);
    }
  });

  test("parseCardActionLine filters invalid JSON, unrecognized actions, and unallowlisted chats", () => {
    assert.equal(parseCardActionLine("{bad json", ["oc_ok"], []), null);
    assert.equal(
      parseCardActionLine(JSON.stringify({ foo: "bar" }), ["oc_ok"], []),
      null,
    );

    const cardPayload = (chatId: string) =>
      JSON.stringify({
        open_chat_id: chatId,
        operator: { open_id: "ou_ok" },
        action: { value: { perm_action: "allow" } },
      });

    assert.equal(
      parseCardActionLine(cardPayload("oc_evil"), ["oc_ok"], ["ou_ok"]),
      null,
    );
    assert.deepEqual(
      parseCardActionLine(cardPayload("oc_ok"), ["oc_ok"], ["ou_ok"]),
      {
        chatId: "oc_ok",
        decision: "allow",
        senderId: "ou_ok",
      },
    );

    const userCardPayload = (userId: string) =>
      JSON.stringify({
        open_chat_id: "oc_ok",
        operator: { open_id: userId },
        action: { value: { perm_action: "allow" } },
      });
    assert.equal(
      parseCardActionLine(userCardPayload("ou_evil"), ["oc_ok"], ["ou_ok"]),
      null,
    );
    assert.deepEqual(
      parseCardActionLine(userCardPayload("ou_ok"), ["oc_ok"], ["ou_ok"]),
      {
        chatId: "oc_ok",
        decision: "allow",
        senderId: "ou_ok",
      },
    );
  });

  test("parseIncomingEventLine filters non-message events, self-messages, empty content, and unallowlisted chats", () => {
    const botId = "ou_bot";
    const allow = ["oc_ok"];

    assert.equal(parseIncomingEventLine("{not json", botId, allow), null);
    assert.equal(
      parseIncomingEventLine(
        JSON.stringify({
          type: "other_event",
          chat_id: "oc_ok",
          content: "hi",
        }),
        botId,
        allow,
        ["ou_user"],
      ),
      null,
    );
    assert.equal(
      parseIncomingEventLine(
        JSON.stringify({
          type: "im.message.receive_v1",
          sender_id: botId,
          chat_id: "oc_ok",
          content: "hi",
        }),
        botId,
        allow,
        ["ou_user"],
      ),
      null,
    );
    assert.equal(
      parseIncomingEventLine(
        JSON.stringify({
          type: "im.message.receive_v1",
          sender_id: "ou_user",
          chat_id: "oc_ok",
          content: "   ",
        }),
        botId,
        allow,
        ["ou_user"],
      ),
      null,
    );
    assert.equal(
      parseIncomingEventLine(
        JSON.stringify({
          type: "im.message.receive_v1",
          sender_id: "ou_user",
          chat_id: "oc_evil",
          content: "hello",
        }),
        botId,
        allow,
        ["ou_user"],
      ),
      null,
    );

    const valid = parseIncomingEventLine(
      JSON.stringify({
        type: "im.message.receive_v1",
        sender_id: "ou_user",
        chat_id: "oc_ok",
        content: "hello",
      }),
      botId,
      allow,
      ["ou_user"],
    );
    assert.equal(valid?.content, "hello");
    assert.equal(valid?.chat_id, "oc_ok");

    assert.equal(
      parseIncomingEventLine(
        JSON.stringify({
          type: "im.message.receive_v1",
          sender_id: "ou_evil",
          chat_id: "oc_ok",
          content: "hello",
        }),
        botId,
        allow,
        ["ou_ok"],
      ),
      null,
    );
    const userValid = parseIncomingEventLine(
      JSON.stringify({
        type: "im.message.receive_v1",
        sender_id: "ou_ok",
        chat_id: "oc_ok",
        content: "hello",
      }),
      botId,
      allow,
      ["ou_ok"],
    );
    assert.equal(userValid?.content, "hello");
  });

  test("parseIncomingEventLine rejects non-object JSON and non-string fields (#1291)", () => {
    const botId = "ou_bot";
    const allow = ["oc_ok"];
    const userAllow = ["ou_user"];
    for (const line of [
      "null",
      "[]",
      "42",
      '"hello"',
      "true",
      JSON.stringify({
        type: "im.message.receive_v1",
        content: 123,
        chat_id: "oc_ok",
        sender_id: "ou_user",
      }),
      JSON.stringify({
        type: "im.message.receive_v1",
        content: "hi",
        chat_id: 7,
        sender_id: "ou_user",
      }),
      JSON.stringify({
        type: "im.message.receive_v1",
        content: "hi",
        chat_id: "oc_ok",
        sender_id: null,
      }),
    ]) {
      assert.equal(
        parseIncomingEventLine(line, botId, allow, userAllow),
        null,
        `expected null for ${line}`,
      );
    }
  });

  test("unconfigured sender allowlist denies until any-sender opt-in (#1202)", () => {
    const event = JSON.stringify({
      type: "im.message.receive_v1",
      sender_id: "ou_anyone",
      chat_id: "oc_ok",
      content: "hello",
    });
    assert.equal(parseIncomingEventLine(event, "ou_bot", ["oc_ok"]), null);
    assert.equal(
      parseIncomingEventLine(event, "ou_bot", ["oc_ok"], [], true)?.content,
      "hello",
    );

    const card = JSON.stringify({
      open_chat_id: "oc_ok",
      operator: { open_id: "ou_anyone" },
      action: { value: { perm_action: "allow" } },
    });
    assert.equal(parseCardActionLine(card, ["oc_ok"]), null);
    assert.equal(
      parseCardActionLine(card, ["oc_ok"], [], true)?.senderId,
      "ou_anyone",
    );
  });
});

describe("handleDaemonDisconnect", () => {
  test("logs operator-facing and tears down via cleanup", () => {
    const errors: string[] = [];
    let cleaned = false;
    handleDaemonDisconnect(
      { error: (message: string) => errors.push(message) },
      () => {
        cleaned = true;
      },
    );
    assert.equal(cleaned, true);
    assert.equal(errors.length, 1);
    assert.match(errors[0], /Daemon connection lost/);
    assert.match(errors[0], /deploy\/systemd\/README\.md/);
  });
});

describe("reconnectDelayMs", () => {
  test("backoff schedule is bounded and increasing", () => {
    // random=1 yields the deterministic base schedule (no jitter reduction).
    const delays = Array.from({ length: MAX_RECONNECT_ATTEMPTS }, (_, i) =>
      reconnectDelayMs(i + 1, { random: () => 1 }),
    );
    for (let i = 1; i < delays.length; i++) {
      assert.ok(
        delays[i] >= delays[i - 1],
        `attempt ${i + 1} delay ${delays[i]} < previous ${delays[i - 1]}`,
      );
    }
    assert.ok(delays[0] < delays[delays.length - 1], "delay should grow");
    assert.ok(
      delays.every((d) => d <= 30_000),
      "delay must stay at or under the shared 30s cap",
    );
    // Equal jitter keeps the schedule inside [base/2, base].
    assert.equal(reconnectDelayMs(1, { random: () => 0 }), 1_500);
    assert.equal(reconnectDelayMs(1, { random: () => 1 }), 3_000);
  });
});

describe("reconnectToDaemon", () => {
  function fakeLog() {
    const warns: string[] = [];
    const errors: string[] = [];
    const infos: string[] = [];
    return {
      warns,
      errors,
      infos,
      warn: (m: string) => {
        warns.push(m);
      },
      error: (m: string) => {
        errors.push(m);
      },
      info: (m: string) => {
        infos.push(m);
      },
    };
  }

  test("reconnect succeeds after N failures then stops retrying", async () => {
    const log = fakeLog();
    const sleeps: number[] = [];
    let attempts = 0;
    let cleaned = 0;
    const ok = await reconnectToDaemon({
      log,
      maxAttempts: 5,
      random: () => 1,
      sleep: async (ms) => {
        sleeps.push(ms);
      },
      connect: async () => {
        attempts++;
        if (attempts < 3) throw new Error("daemon down");
      },
      cleanup: () => {
        cleaned++;
      },
    });
    assert.equal(ok, true);
    assert.equal(attempts, 3);
    assert.equal(sleeps.length, 3);
    assert.equal(cleaned, 0);
    assert.match(log.infos.join("\n"), /Reconnected to daemon on attempt 3/);
  });

  test("budget exhaustion still triggers teardown/exit callback", async () => {
    const log = fakeLog();
    let attempts = 0;
    let cleaned = 0;
    const ok = await reconnectToDaemon({
      log,
      maxAttempts: 3,
      random: () => 1,
      sleep: async () => {},
      connect: async () => {
        attempts++;
        throw new Error("still down");
      },
      cleanup: () => {
        cleaned++;
      },
    });
    assert.equal(ok, false);
    assert.equal(attempts, 3);
    assert.equal(cleaned, 1);
    assert.match(log.errors.join("\n"), /reconnect failed after 3 attempt/);
  });

  test("a workspace-trust denial fails closed without burning the budget", async () => {
    const log = fakeLog();
    let attempts = 0;
    let cleaned = 0;
    const trustDeny = Object.assign(new Error("initialize rejected"), {
      data: { code: "workspace_untrusted", canonical_path: "/home/u/proj" },
    });
    const ok = await reconnectToDaemon({
      log,
      maxAttempts: MAX_RECONNECT_ATTEMPTS,
      random: () => 1,
      sleep: async () => {},
      connect: async () => {
        attempts++;
        throw trustDeny;
      },
      cleanup: () => {
        cleaned++;
      },
    });
    assert.equal(ok, false);
    assert.equal(attempts, 1, "the daemon refuses every retry — do not retry");
    assert.equal(cleaned, 1, "must tear down instead of looping");
    assert.match(log.errors.join("\n"), /Workspace trust gate/);
    assert.doesNotMatch(
      log.errors.join("\n"),
      /Reconnect attempt \d+\/\d+ failed/,
      "a trust denial must not be retried as ordinary noise",
    );
  });
});

describe("DaemonBridge turn backstop (#599)", () => {
  test("a lost terminal event releases the slot instead of wedging the turn", async () => {
    const { DaemonBridge } = await import("./gateway.js");
    const bridge = new DaemonBridge();
    // The submit RPC never responds and no terminal event arrives: the
    // shared session's watchdog must unblock us (#617).
    (bridge as any).client = {
      request: () => new Promise(() => {}),
    };
    (bridge as any).session.watchdogMs = 10;

    const submitted = bridge.submitMessage("oc_chat1", "hello");
    await assert.rejects(
      submitted,
      /timed out waiting for the daemon response/,
    );
    assert.equal(bridge.isProcessing, false);
    assert.equal((bridge as any).session.hasWatchdog, false);
  });

  test("a terminal result event resolves the turn and clears the watchdog", async () => {
    const { DaemonBridge } = await import("./gateway.js");
    const bridge = new DaemonBridge();
    (bridge as any).client = {
      request: async () => ({}),
    };
    (bridge as any).session.watchdogMs = 10_000;

    const submitted = bridge.submitMessage("oc_chat1", "hello");
    // The daemon writes the terminal event before the RPC response on the
    // ordered socket, so emit it synchronously here.
    (bridge as any).handleStreamEvent({ type: "result" });
    assert.equal(await submitted, "");

    assert.equal(bridge.isProcessing, false);
    assert.equal((bridge as any).session.hasWatchdog, false);
  });

  test("a rejected submit RPC releases the slot", async () => {
    const { DaemonBridge } = await import("./gateway.js");
    const bridge = new DaemonBridge();
    (bridge as any).client = {
      request: async () => {
        throw new Error("rpc unavailable");
      },
    };

    await assert.rejects(
      bridge.submitMessage("oc_chat1", "hello"),
      /rpc unavailable/,
    );

    assert.equal(bridge.isProcessing, false);
    assert.equal((bridge as any).session.hasWatchdog, false);
    assert.equal((bridge as any).session.activeKey, null);
  });

  test("a previous turn's error does not leak into the next turn", async () => {
    const { DaemonBridge } = await import("./gateway.js");
    const bridge = new DaemonBridge();
    (bridge as any).client = {
      request: async () => ({}),
    };
    (bridge as any).session.watchdogMs = 10_000;

    const first = bridge.submitMessage("oc_chat1", "one");
    (bridge as any).handleStreamEvent({ type: "error", message: "boom" });
    await assert.rejects(first, /boom/);

    const second = bridge.submitMessage("oc_chat1", "two");
    (bridge as any).handleStreamEvent({ type: "result" });
    assert.equal(await second, "");
  });
});

describe("DaemonBridge daemon-loss detection", () => {
  test("connect fails when the client already dropped during setup", async () => {
    const { DaemonBridge } = await import("./gateway.js");
    const bridge = new DaemonBridge();
    (bridge as any).connector = {
      discoverAndConnect: async () => ({
        client: { connected: false, onNotification: () => {} },
        info: {
          pid: 42,
          session_id: "feishu",
          cwd: "/tmp",
          socket: "/nonexistent-kervan-test/daemon.sock",
          started_at: new Date().toISOString(),
        },
        clientId: 7,
      }),
    };
    // A dead client never fires onDisconnect, so a "successful" connect
    // here would leave the gateway with no disconnect detection at all.
    await assert.rejects(bridge.connect(), /dropped during connect setup/);
  });

  test("a handler registered after the drop runs immediately", async () => {
    const { DaemonBridge } = await import("./gateway.js");
    const bridge = new DaemonBridge();
    let kicks = 0;
    let registered = 0;
    (bridge as any).client = {
      connected: false,
      onDisconnect: () => {
        registered++;
      },
    };
    bridge.onDisconnect(() => kicks++);
    assert.equal(registered, 1);
    assert.equal(kicks, 1);
  });

  test("a handler registered on a live link waits for the drop", async () => {
    const { DaemonBridge } = await import("./gateway.js");
    const bridge = new DaemonBridge();
    let kicks = 0;
    let stored: (() => void) | null = null;
    (bridge as any).client = {
      connected: true,
      onDisconnect: (h: () => void) => {
        stored = h;
      },
    };
    bridge.onDisconnect(() => kicks++);
    assert.equal(kicks, 0, "must not kick while the link is live");
    stored!(); // simulate the socket dropping later
    assert.equal(kicks, 1);
  });
});

describe("runLarkCliSend subprocess hardening (#754)", () => {
  test("ignores stdout and kills + rejects on timeout", async () => {
    const { EventEmitter } = await import("node:events");
    const { runLarkCliSend } = await import("./gateway.js");
    let capturedStdio: unknown;
    let killedWith: string | undefined;
    const fakeSpawn = ((_cmd: string, _args: string[], opts: any) => {
      capturedStdio = opts?.stdio;
      const proc: any = new EventEmitter();
      proc.stderr = new EventEmitter();
      proc.kill = (sig: string) => {
        killedWith = sig;
      };
      return proc;
    }) as any;

    await assert.rejects(
      () =>
        runLarkCliSend(["im", "+messages-send"], "messages-send", {
          timeoutMs: 25,
          spawnFn: fakeSpawn,
        }),
      /timed out after 25ms/,
    );
    assert.deepEqual(capturedStdio, ["ignore", "ignore", "pipe"]);
    assert.equal(killedWith, "SIGKILL");
  });
});

describe("DaemonBridge idle-aware turn watchdog (#893)", () => {
  test("a live turn is not settled at the old wall-clock deadline", async () => {
    const { DaemonBridge } = await import("./gateway.js");
    const bridge = new DaemonBridge();
    let probes = 0;
    let aborts = 0;
    let releaseBusyProbe!: () => void;
    const holdBusyProbe = new Promise<void>((resolve) => {
      releaseBusyProbe = resolve;
    });

    // Submit never answers: only the idle watchdog can settle this turn.
    (bridge as any).client = {
      request: () => new Promise(() => {}),
    };
    // Both methods are required: the hook probes `call`, while onWatchdog
    // invokes `request("abort")`.
    (bridge as any).control = {
      call: async (method: string) => {
        assert.equal(method, "session.info");
        probes += 1;
        if (probes === 1) await holdBusyProbe; // keep the busy decision observable
        return { turn_busy: probes === 1 };
      },
      request: async (method: string) => {
        assert.equal(method, "abort");
        aborts += 1;
      },
    };
    (bridge as any).session.watchdogMs = 20;

    const submitted = bridge.submitMessage("oc_chat1", "hello");
    let settled = false;
    void submitted.then(
      () => {
        settled = true;
      },
      () => {
        settled = true;
      },
    );

    // Well past the old 20ms deadline. The first probe is held open, so a
    // correct runner has re-armed (or is waiting) and cannot have settled.
    await new Promise((resolve) => setTimeout(resolve, 150));
    assert.equal(probes, 1, "the idle deadline must probe session.info");
    assert.equal(settled, false, "a busy daemon must not settle the turn");
    assert.equal(bridge.isProcessing, true);

    // Busy → re-arm; the next fire sees idle → settle + abort once.
    releaseBusyProbe();
    await assert.rejects(
      submitted,
      /timed out waiting for the daemon response/,
    );
    assert.equal(bridge.isProcessing, false);
    assert.equal(aborts, 1, "only the genuinely idle turn is aborted");
  });
});
