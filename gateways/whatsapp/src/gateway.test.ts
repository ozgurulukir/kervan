import { strict as assert } from "node:assert";
import test from "node:test";
import * as fs from "fs";
import * as path from "path";
import * as os from "os";
import { DEFAULT_WHATSAPP_CONFIG } from "kervan-ipc/config";
import { dispatchCommand } from "./commands.js";
import { boundedQuotedMedia, WhatsAppGateway } from "./gateway.js";

function createMockSock() {
  const listeners: Record<string, ((...args: unknown[]) => unknown)[]> = {};
  const sentMessages: { jid: string; content: any }[] = [];

  return {
    ev: {
      on(event: string, cb: (...args: unknown[]) => unknown) {
        if (!listeners[event]) listeners[event] = [];
        listeners[event].push(cb);
      },
      emit(event: string, data: any) {
        if (listeners[event]) {
          for (const cb of listeners[event]) {
            cb(data);
          }
        }
      },
      off(event: string, cb: (...args: unknown[]) => unknown) {
        listeners[event] = (listeners[event] ?? []).filter((l) => l !== cb);
      },
    },
    async sendMessage(jid: string, content: any) {
      sentMessages.push({ jid, content });
      return {
        key: { id: "msg_reply_" + Math.random().toString(36).substring(7) },
      };
    },
    readMessages: undefined as any,
    sentMessages,
    listeners,
  };
}

function createMockIpcClient() {
  const notificationListeners: Record<
    string,
    ((...args: unknown[]) => unknown)[]
  > = {};
  const requests: { method: string; params: any }[] = [];
  let shouldFailSubmit = false;

  return {
    connected: true,
    onNotification(event: string, cb: (...args: unknown[]) => unknown) {
      if (!notificationListeners[event]) notificationListeners[event] = [];
      notificationListeners[event].push(cb);
    },
    emitNotification(event: string, params: any) {
      if (notificationListeners[event]) {
        for (const cb of notificationListeners[event]) {
          cb(params);
        }
      }
    },
    async request(method: string, params: any) {
      requests.push({ method, params });
      if (shouldFailSubmit && method === "submitMessage") {
        throw new Error("RPC Connection Failed");
      }
      return { success: true };
    },
    setShouldFailSubmit(fail: boolean) {
      shouldFailSubmit = fail;
    },
    requests,
    notificationListeners,
    onDisconnect(_cb: (...args: unknown[]) => unknown) {},
  };
}

test("WhatsAppGateway start throws error when allowFrom is empty or invalid", async () => {
  const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), "gateway-test-"));
  const configPath = path.join(tmpDir, "config.json");

  fs.writeFileSync(
    configPath,
    JSON.stringify({
      // The shared loader reads the `whatsapp` section; a flat config used to
      // fall back to defaults (enabled:false) and process.exit the test runner.
      whatsapp: {
        enabled: true,
        allowFrom: [],
        sharedSessionId: "test-session",
      },
    }),
  );

  const gateway = new WhatsAppGateway({ configPath });

  // `start()` reaches the state root (adoption + log file), so it gets seams: a
  // unit test must never touch the operator's real `~/.kervan/whatsapp-auth`.
  const seams = {
    resolve: () => path.join(tmpDir, "state"),
    userHome: () => path.join(tmpDir, "home"),
    warn: () => {},
    logSink: () => {}, // the process logger is global: keep it out of a tempdir
  };

  await assert.rejects(
    async () => {
      await gateway.start(seams);
    },
    (err: Error) => {
      assert.match(
        err.message,
        /Cannot start WhatsApp gateway because allowFrom is empty or invalid/,
      );
      return true;
    },
  );

  // The throw above is *after* the state-root step, so these assertions pin that
  // `start()` still calls `prepareRun()`: deleting the call leaves a dead gateway
  // (no session, no adoption) that would otherwise pass every test in the repo.
  const stateRootDir = path.join(tmpDir, "state");
  assert.equal(
    (gateway as any).session.authDir,
    path.join(stateRootDir, "whatsapp-auth"),
  );
  assert.equal(
    (gateway as any).pidFile,
    path.join(tmpDir, "state", "whatsapp-gateway.pid"),
  );

  fs.rmSync(tmpDir, { recursive: true, force: true });
});

test("a rootless host is refused, not reported as disabled in configuration", async () => {
  // Ground truth for the round-3 SHOULD-FIX: `loadWhatsAppConfig("")` returns the
  // default (`enabled: false`) because there is no state root to read a config
  // from, so the old code exited 0 with "disabled in configuration" — hiding the
  // real cause. The refusal goes through `seams.exit`, so it is assertable.
  const exitSpy = (code: number) => {
    throw new Error(`exit ${code}`);
  };
  const rootless = new WhatsAppGateway({ configPath: "" });
  await assert.rejects(async () => rootless.start({ exit: exitSpy }), /exit 1/);

  // …and a real config that says `enabled: false` still exits 0 with its own
  // message: the two causes must not be confused in either direction.
  const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), "gateway-disabled-"));
  const configPath = path.join(tmpDir, "config.json");
  fs.writeFileSync(
    configPath,
    JSON.stringify({ whatsapp: { enabled: false } }),
  );
  const disabled = new WhatsAppGateway({ configPath });
  await assert.rejects(async () => disabled.start({ exit: exitSpy }), /exit 0/);
  fs.rmSync(tmpDir, { recursive: true, force: true });
});

test("WhatsAppGateway PID file management", () => {
  const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), "gateway-pid-test-"));
  const pidFile = path.join(tmpDir, "whatsapp-gateway.pid");
  const gateway = new WhatsAppGateway();
  // `start()` resolves the pid path in `prepareRun()`; do the same, hermetically.
  (gateway as any).prepareRun(
    {
      resolve: () => tmpDir,
      userHome: () => path.join(tmpDir, "home"),
      warn: () => {},
      logSink: () => {},
    },
    { ...DEFAULT_WHATSAPP_CONFIG },
  );
  assert.equal((gateway as any).pidFile, pidFile);

  // Call writePidFile
  (gateway as any).writePidFile();
  assert.equal(fs.existsSync(pidFile), true);

  const content = JSON.parse(fs.readFileSync(pidFile, "utf-8"));
  assert.equal(content.pid, process.pid);

  // Call removePidFile
  (gateway as any).removePidFile();
  assert.equal(fs.existsSync(pidFile), false);

  fs.rmSync(tmpDir, { recursive: true, force: true });
});

test("setupInboundHandler filters disallowed senders", async () => {
  const gateway = new WhatsAppGateway();
  const mockSock = createMockSock();

  (gateway as any).config = {
    allowFrom: ["+1234567890"],
    groupPolicy: "allow",
    dmPolicy: "allow",
    maxQueueSize: 10,
  };

  (gateway as any).setupInboundHandler(mockSock);

  // Emit inbound message from unauthorized number
  mockSock.ev.emit("messages.upsert", {
    messages: [
      {
        key: { id: "msg_1", remoteJid: "9999999999@s.whatsapp.net" },
        message: { conversation: "Hello from unknown" },
      },
    ],
  });

  // Check no messages sent and message queue is empty
  assert.equal(mockSock.sentMessages.length, 0);
  assert.equal((gateway as any).messageQueue.hasQueued("+9999999999"), false);
});

test("setupInboundHandler skips broadcast messages and respects dmPolicy/groupPolicy", async () => {
  const gateway = new WhatsAppGateway();
  const mockSock = createMockSock();

  (gateway as any).config = {
    allowFrom: ["+1234567890"],
    groupPolicy: "ignore",
    dmPolicy: "ignore",
    maxQueueSize: 10,
  };

  (gateway as any).setupInboundHandler(mockSock);

  // 1. Broadcast message
  mockSock.ev.emit("messages.upsert", {
    messages: [
      {
        key: { id: "msg_bcast", remoteJid: "status@broadcast" },
        message: { conversation: "Broadcast msg" },
      },
    ],
  });

  // 2. Group message (ignored per groupPolicy)
  mockSock.ev.emit("messages.upsert", {
    messages: [
      {
        key: {
          id: "msg_group",
          remoteJid: "1234567890-12345@g.us",
          participant: "1234567890@s.whatsapp.net",
        },
        message: { conversation: "Group msg" },
      },
    ],
  });

  // 3. DM message (ignored per dmPolicy)
  mockSock.ev.emit("messages.upsert", {
    messages: [
      {
        key: { id: "msg_dm", remoteJid: "1234567890@s.whatsapp.net" },
        message: { conversation: "DM msg" },
      },
    ],
  });

  assert.equal(mockSock.sentMessages.length, 0);
  assert.equal((gateway as any).messageQueue.hasQueued("+1234567890"), false);
});

test("setupInboundHandler deduplicates messages and handles unknown commands", async () => {
  const gateway = new WhatsAppGateway();
  const mockSock = createMockSock();

  (gateway as any).config = {
    allowFrom: ["+1234567890"],
    groupPolicy: "allow",
    dmPolicy: "allow",
    maxQueueSize: 10,
  };

  (gateway as any).setupInboundHandler(mockSock);

  // Pre-mark message ID as duplicate
  (gateway as any).messageQueue.isDuplicate("msg_dup_1");

  // Send duplicate message
  mockSock.ev.emit("messages.upsert", {
    messages: [
      {
        key: { id: "msg_dup_1", remoteJid: "1234567890@s.whatsapp.net" },
        message: { conversation: "Duplicate message" },
      },
    ],
  });

  assert.equal(mockSock.sentMessages.length, 0);

  // Send unknown command
  mockSock.ev.emit("messages.upsert", {
    messages: [
      {
        key: { id: "msg_cmd_unknown", remoteJid: "1234567890@s.whatsapp.net" },
        message: { conversation: "/unknowncommand test" },
      },
    ],
  });

  assert.equal(mockSock.sentMessages.length, 1);
  assert.match(
    mockSock.sentMessages[0].content.text,
    /Unknown command \/unknowncommand/,
  );
});

test("setupInboundHandler handles rate limiting", async () => {
  const gateway = new WhatsAppGateway();
  const mockSock = createMockSock();

  (gateway as any).config = {
    allowFrom: ["+1234567890"],
    groupPolicy: "allow",
    dmPolicy: "allow",
    maxQueueSize: 10,
  };

  (gateway as any).setupInboundHandler(mockSock);

  // Exhaust rate limit tokens for +1234567890 based on rateLimiter's maxMessages
  const rateLimiter = (gateway as any).rateLimiter;
  const maxMessages = (rateLimiter as any).maxMessages ?? 20;
  for (let i = 0; i < maxMessages; i++) {
    rateLimiter.tryConsume("+1234567890");
  }

  // Send message when rate limited
  mockSock.ev.emit("messages.upsert", {
    messages: [
      {
        key: { id: "msg_ratelimit", remoteJid: "1234567890@s.whatsapp.net" },
        message: { conversation: "Fast message" },
      },
    ],
  });

  assert.equal(mockSock.sentMessages.length, 1);
  assert.match(mockSock.sentMessages[0].content.text, /Rate limit exceeded/);
});

test("setupStreamHandler processes chunks, tool use, permission, error and result events", async () => {
  const gateway = new WhatsAppGateway();
  const mockSock = createMockSock();
  const mockIpc = createMockIpcClient();

  (gateway as any).ipcClient = mockIpc;
  (gateway as any).senderTracker.registerSender(
    "+1234567890",
    "1234567890@s.whatsapp.net",
  );

  (gateway as any).setupStreamHandler(mockSock);
  // Start a real turn through the queue; events emitted synchronously
  // below land while it is pending (the mock RPC resolves on a
  // microtask, after this synchronous block).
  (gateway as any).messageQueue.enqueue("+1234567890", "hi", 10);
  const queuePromise = (gateway as any).processQueue("+1234567890", mockSock);

  // 1. assistant_chunk events (accumulated by TurnSession)
  mockIpc.emitNotification("stream/event", {
    type: "assistant_chunk",
    content: "Hello, ",
  });
  mockIpc.emitNotification("stream/event", {
    type: "assistant_chunk",
    content: "WhatsApp world!",
  });

  // 2. tool_use event
  mockIpc.emitNotification("stream/event", {
    type: "tool_use",
    tool_name: "bash",
  });

  assert.equal(mockSock.sentMessages.length, 1);
  assert.match(mockSock.sentMessages[0].content.text, /⚡ bash/);

  // 3. permission_request event
  mockIpc.emitNotification("stream/event", {
    type: "permission_request",
    tool_use_id: "req_100",
    tool_name: "bash",
    description: "Run command ls",
  });

  assert.equal(mockSock.sentMessages.length, 2);
  assert.match(mockSock.sentMessages[1].content.text, /Permission Request/);

  // 4. result event: TurnSession settles, processQueue sends the answer
  mockIpc.emitNotification("stream/event", {
    type: "result",
  });
  await queuePromise;

  assert.equal(mockSock.sentMessages.length, 3);
  assert.equal(mockSock.sentMessages[2].content.text, "Hello, WhatsApp world!");
  assert.equal((gateway as any).turnSession.isProcessing, false);
});

test("permission_request registers before the prompt send settles (#1038)", async () => {
  const gateway = new WhatsAppGateway();
  const mockSock = createMockSock();
  const mockIpc = createMockIpcClient();

  (gateway as any).ipcClient = mockIpc;
  (gateway as any).senderTracker.registerSender(
    "+1234567890",
    "1234567890@s.whatsapp.net",
  );

  // The permission prompt send hangs forever (slow Baileys); other sends
  // behave normally. Registration must not wait for it: onEvent is
  // fire-and-forget, so an await-first registration could land after
  // this turn settled and supersede the NEXT turn's permission request.
  const realSend = mockSock.sendMessage.bind(mockSock);
  (mockSock as any).sendMessage = (jid: string, content: any) => {
    if (String(content?.text ?? "").includes("Permission Request")) {
      return new Promise(() => {});
    }
    return realSend(jid, content);
  };

  (gateway as any).setupStreamHandler(mockSock);
  (gateway as any).messageQueue.enqueue("+1234567890", "hi", 10);
  const queuePromise = (gateway as any).processQueue("+1234567890", mockSock);

  mockIpc.emitNotification("stream/event", {
    type: "permission_request",
    tool_use_id: "req_hang",
    tool_name: "bash",
    description: "Run command ls",
  });

  // Registered synchronously, despite the hung send.
  const pending = (gateway as any).permissionManager.getPending("+1234567890");
  assert.ok(pending, "permission must be registered while the send hangs");
  assert.equal(pending.tool_use_id, "req_hang");

  // The turn still settles normally; the hung send must not wedge it.
  mockIpc.emitNotification("stream/event", { type: "result" });
  await queuePromise;
});

test("setupStreamHandler handles error events and clears state", async () => {
  const gateway = new WhatsAppGateway();
  const mockSock = createMockSock();
  const mockIpc = createMockIpcClient();

  (gateway as any).ipcClient = mockIpc;
  (gateway as any).senderTracker.registerSender(
    "+1234567890",
    "1234567890@s.whatsapp.net",
  );

  (gateway as any).setupStreamHandler(mockSock);
  (gateway as any).messageQueue.enqueue("+1234567890", "hi", 10);
  const queuePromise = (gateway as any).processQueue("+1234567890", mockSock);

  // Emit assistant_chunk then error
  mockIpc.emitNotification("stream/event", {
    type: "assistant_chunk",
    content: "Partial content",
  });

  mockIpc.emitNotification("stream/event", {
    type: "error",
    code: "TIMEOUT",
    message: "Operation timed out",
  });
  await queuePromise;

  assert.equal(mockSock.sentMessages.length, 1);
  assert.match(mockSock.sentMessages[0].content.text, /Operation timed out/);
  assert.equal((gateway as any).turnSession.isProcessing, false);
});

test("processQueue handles submitMessage RPC failure", async () => {
  const gateway = new WhatsAppGateway();
  const mockSock = createMockSock();
  const mockIpc = createMockIpcClient();

  mockIpc.setShouldFailSubmit(true);
  (gateway as any).ipcClient = mockIpc;
  (gateway as any).config = { maxQueueSize: 10 };
  (gateway as any).senderTracker.registerSender(
    "+1234567890",
    "1234567890@s.whatsapp.net",
  );

  (gateway as any).messageQueue.enqueue("+1234567890", "Hello test", 10);

  await (gateway as any).processQueue("+1234567890", mockSock);

  assert.equal(mockSock.sentMessages.length, 1);
  assert.match(mockSock.sentMessages[0].content.text, /RPC Connection Failed/);
  assert.equal((gateway as any).turnSession.isProcessing, false);
});

test("processQueue answers TURN_LOST when the RPC resolves without a terminal event (#1040 backstop)", async () => {
  const gateway = new WhatsAppGateway();
  const mockSock = createMockSock();
  const mockIpc = createMockIpcClient();

  (gateway as any).ipcClient = mockIpc;
  (gateway as any).senderTracker.registerSender(
    "+1234567890",
    "1234567890@s.whatsapp.net",
  );
  (gateway as any).setupStreamHandler(mockSock);
  (gateway as any).messageQueue.enqueue("+1234567890", "hi", 10);

  // No terminal event is ever emitted: the mock RPC resolves, so the
  // runner backstop settles the turn as lost after flushing events.
  await (gateway as any).processQueue("+1234567890", mockSock);

  assert.equal(mockSock.sentMessages.length, 1);
  assert.match(mockSock.sentMessages[0].content.text, /Turn response was lost/);
  assert.equal((gateway as any).turnSession.isProcessing, false);
  assert.equal((gateway as any).messageQueue.queueLength("+1234567890"), 0);
});

test("reconnect dispose mid-turn drops the submitted entry with a TURN_LOST notice (#1040)", async () => {
  const gateway = new WhatsAppGateway();
  const mockSock = createMockSock();
  const mockIpc = createMockIpcClient();

  (gateway as any).ipcClient = mockIpc;
  (gateway as any).senderTracker.registerSender(
    "+1234567890",
    "1234567890@s.whatsapp.net",
  );
  (gateway as any).setupStreamHandler(mockSock);
  (gateway as any).messageQueue.enqueue("+1234567890", "hi", 10);
  const queuePromise = (gateway as any).processQueue("+1234567890", mockSock);

  // Dispose synchronously while the turn is pending (the reconnect
  // path), before the mock RPC's microtask backstop can fire. The turn
  // WAS submitted, so its entry is dropped with a notice — requeueing
  // could execute the prompt twice on the new connection.
  (gateway as any).turnSession.dispose();
  await queuePromise;

  assert.equal(mockSock.sentMessages.length, 1);
  assert.match(mockSock.sentMessages[0].content.text, /Turn response was lost/);
  assert.equal(
    (gateway as any).messageQueue.queueLength("+1234567890"),
    0,
    "a submitted-then-disposed entry is dropped, not requeued",
  );
  assert.equal((gateway as any).turnSession.isProcessing, false);
});

test("daemon disconnect requeues unsubmitted messages, notices once, resumes on reconnect (#1040)", async () => {
  const gateway = new WhatsAppGateway();
  const mockSock = createMockSock();
  const mockIpc = createMockIpcClient();
  mockIpc.connected = false;

  (gateway as any).ipcClient = mockIpc;
  (gateway as any).senderTracker.registerSender(
    "+1234567890",
    "1234567890@s.whatsapp.net",
  );
  (gateway as any).setupStreamHandler(mockSock);
  (gateway as any).messageQueue.enqueue("+1234567890", "first", 10);
  (gateway as any).messageQueue.enqueue("+1234567890", "second", 10);

  await (gateway as any).processQueue("+1234567890", mockSock);

  // Nothing was submitted (pre-flight failure), both messages survive,
  // and the outage produced exactly one queued-notice — not one
  // RPC_ERROR per message.
  assert.equal(
    mockIpc.requests.filter(
      (r: { method: string }) => r.method === "submitMessage",
    ).length,
    0,
    "no submitMessage RPC may fire while disconnected",
  );
  assert.equal((gateway as any).messageQueue.queueLength("+1234567890"), 2);
  assert.equal(mockSock.sentMessages.length, 1);
  assert.match(mockSock.sentMessages[0].content.text, /queued/);

  // Reconnect mirrors production: a FRESH ipc client (the old client's
  // listeners die with it), then setupStreamHandler retries the parked
  // sender. Its submitMessage RPC hangs so the backstop cannot settle
  // the second turn before its events land. (`this.sock` is what the
  // retry path sends on; production assigns it before
  // setupStreamHandler in start()/reconnectDaemon().)
  const mockIpc2 = createMockIpcClient();
  const realRequest2 = mockIpc2.request.bind(mockIpc2);
  mockIpc2.request = (method: string, params: any) => {
    if (method === "submitMessage") {
      mockIpc2.requests.push({ method, params });
      return new Promise(() => {});
    }
    return realRequest2(method, params);
  };
  (gateway as any).ipcClient = mockIpc2;
  (gateway as any).sock = mockSock;
  (gateway as any).setupStreamHandler(mockSock);
  // The first turn is pending synchronously, so its events land now.
  mockIpc2.emitNotification("stream/event", {
    type: "assistant_chunk",
    content: "answer one",
  });
  mockIpc2.emitNotification("stream/event", { type: "result" });

  // Wait until the second turn has actually been submitted, then
  // settle it the same way.
  for (let i = 0; i < 100; i++) {
    const submits = mockIpc2.requests.filter(
      (r: { method: string }) => r.method === "submitMessage",
    ).length;
    if (submits >= 2) break;
    await new Promise((resolve) => setTimeout(resolve, 5));
  }
  mockIpc2.emitNotification("stream/event", {
    type: "assistant_chunk",
    content: "answer two",
  });
  mockIpc2.emitNotification("stream/event", { type: "result" });

  for (let i = 0; i < 100; i++) {
    if (
      mockSock.sentMessages.some((m: any) => m.content.text === "answer two")
    ) {
      break;
    }
    await new Promise((resolve) => setTimeout(resolve, 5));
  }

  const texts = mockSock.sentMessages.map((m: any) => m.content.text);
  assert.ok(texts.includes("answer one"), `first answer sent: ${texts}`);
  assert.ok(texts.includes("answer two"), `second answer sent: ${texts}`);
  assert.equal((gateway as any).messageQueue.queueLength("+1234567890"), 0);
  assert.equal((gateway as any).turnSession.isProcessing, false);
});

async function waitFor(pred: () => boolean, what: string): Promise<void> {
  for (let i = 0; i < 100; i++) {
    if (pred()) return;
    await new Promise((resolve) => setTimeout(resolve, 5));
  }
  assert.fail(`timed out waiting for: ${what}`);
}

test("daemon disconnect requeue keeps the entry's image files (#1040 review)", async () => {
  const gateway = new WhatsAppGateway();
  const mockSock = createMockSock();
  const mockIpc = createMockIpcClient();
  mockIpc.connected = false;

  const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), "gateway-image-"));
  const imagePath = path.join(tmpDir, "img.jpg");
  fs.writeFileSync(imagePath, "fake-image");
  (gateway as any).mediaHandler = {
    cleanup: (p: string) => fs.unlinkSync(p),
  };
  (gateway as any).ipcClient = mockIpc;
  (gateway as any).senderTracker.registerSender(
    "+1234567890",
    "1234567890@s.whatsapp.net",
  );
  (gateway as any).setupStreamHandler(mockSock);
  (gateway as any).messageQueue.enqueue(
    "+1234567890",
    `look\n[Image path: ${imagePath}]`,
    10,
  );

  await (gateway as any).processQueue("+1234567890", mockSock);

  assert.equal(
    (gateway as any).messageQueue.queueLength("+1234567890"),
    1,
    "unsubmitted image entry is requeued",
  );
  assert.equal(
    fs.existsSync(imagePath),
    true,
    "image file must survive a pre-flight requeue (the prompt references it)",
  );
  fs.rmSync(tmpDir, { recursive: true, force: true });
});

test("a submitted image turn cleans up its image files (#1040)", async () => {
  const gateway = new WhatsAppGateway();
  const mockSock = createMockSock();
  const mockIpc = createMockIpcClient();

  const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), "gateway-image-"));
  const imagePath = path.join(tmpDir, "img.jpg");
  fs.writeFileSync(imagePath, "fake-image");
  (gateway as any).mediaHandler = {
    cleanup: (p: string) => fs.unlinkSync(p),
  };
  (gateway as any).ipcClient = mockIpc;
  (gateway as any).senderTracker.registerSender(
    "+1234567890",
    "1234567890@s.whatsapp.net",
  );
  (gateway as any).setupStreamHandler(mockSock);
  (gateway as any).messageQueue.enqueue(
    "+1234567890",
    `look\n[Image path: ${imagePath}]`,
    10,
  );

  const queuePromise = (gateway as any).processQueue("+1234567890", mockSock);
  mockIpc.emitNotification("stream/event", { type: "result" });
  await queuePromise;

  assert.equal(
    fs.existsSync(imagePath),
    false,
    "image files are cleaned up once the request was attempted",
  );
  fs.rmSync(tmpDir, { recursive: true, force: true });
});

test("gateway holds the attachment charge across a disconnect requeue, releases on settle (#1040)", async () => {
  const gateway = new WhatsAppGateway();
  const mockSock = createMockSock();
  const mockIpc = createMockIpcClient();
  mockIpc.connected = false;

  (gateway as any).ipcClient = mockIpc;
  (gateway as any).senderTracker.registerSender(
    "+1234567890",
    "1234567890@s.whatsapp.net",
  );
  (gateway as any).setupStreamHandler(mockSock);
  const attachment = {
    type: "document",
    source: { type: "base64", media_type: "application/pdf", data: "AAAA" },
  };
  (gateway as any).messageQueue.enqueue(
    "+1234567890",
    "[Document uploaded: report.pdf]",
    10,
    [attachment],
  );

  await (gateway as any).processQueue("+1234567890", mockSock);
  assert.equal((gateway as any).messageQueue.queueLength("+1234567890"), 1);
  assert.ok(
    (gateway as any).messageQueue.currentAttachmentBytes() > 0,
    "requeued entry keeps its budget charge held",
  );

  // Reconnect on the same client and drain: settle releases the charge.
  mockIpc.connected = true;
  const queuePromise = (gateway as any).processQueue("+1234567890", mockSock);
  mockIpc.emitNotification("stream/event", { type: "result" });
  await queuePromise;
  assert.equal(
    (gateway as any).messageQueue.currentAttachmentBytes(),
    0,
    "settled entry releases its budget charge",
  );
});

test("reconnect retry landing mid-settle is deferred, not lost (#1040 review)", async () => {
  const gateway = new WhatsAppGateway();
  const mockSock = createMockSock();
  const mockIpc = createMockIpcClient();
  mockIpc.connected = false;

  // Gate the disconnect-notice send: the sender parks, then the notice
  // await holds this loop in `isProcessing` — the window in which a
  // reconnect retry used to consume the marker and stall the sender.
  let releaseNotice: () => void = () => {};
  const noticeGate = new Promise<void>((resolve) => {
    releaseNotice = resolve;
  });
  let noticeEntered = false;
  const origSend = mockSock.sendMessage.bind(mockSock);
  mockSock.sendMessage = async (jid: string, content: any) => {
    if (content?.text?.includes("queued")) {
      noticeEntered = true;
      await noticeGate;
    }
    return origSend(jid, content);
  };

  (gateway as any).ipcClient = mockIpc;
  (gateway as any).senderTracker.registerSender(
    "+1234567890",
    "1234567890@s.whatsapp.net",
  );
  (gateway as any).setupStreamHandler(mockSock);
  (gateway as any).messageQueue.enqueue("+1234567890", "first", 10);

  const queuePromise = (gateway as any).processQueue("+1234567890", mockSock);
  await waitFor(() => noticeEntered, "disconnect notice send entered");

  // Reconnect while the old loop is still settling: fresh client, then
  // setupStreamHandler retries the parked sender.
  const mockIpc2 = createMockIpcClient();
  (gateway as any).ipcClient = mockIpc2;
  (gateway as any).sock = mockSock;
  (gateway as any).setupStreamHandler(mockSock);
  assert.equal(
    (gateway as any).deferredRetrySenders.has("+1234567890"),
    true,
    "mid-settle retry is deferred, not consumed",
  );

  releaseNotice();
  await queuePromise;

  // The deferred drain submitted on the new client from the old loop's
  // finally; settle that turn and expect its answer.
  mockIpc2.emitNotification("stream/event", {
    type: "assistant_chunk",
    content: "answer one",
  });
  mockIpc2.emitNotification("stream/event", { type: "result" });
  await waitFor(
    () =>
      mockSock.sentMessages.some((m: any) => m.content.text === "answer one"),
    "deferred drain answer sent",
  );
  assert.equal((gateway as any).messageQueue.queueLength("+1234567890"), 0);
  assert.equal((gateway as any).waitingSenders.size, 0);
});

test("processQueue forwards queued attachment blocks to submitMessage (#967)", async () => {
  const gateway = new WhatsAppGateway();
  const mockSock = createMockSock();
  const mockIpc = createMockIpcClient();

  (gateway as any).ipcClient = mockIpc;
  (gateway as any).config = { maxQueueSize: 10 };
  (gateway as any).senderTracker.registerSender(
    "+1234567890",
    "1234567890@s.whatsapp.net",
    false,
  );
  (gateway as any).setupStreamHandler(mockSock);

  const attachment = {
    type: "document",
    source: { type: "base64", media_type: "application/pdf", data: "AAAA" },
  };
  (gateway as any).messageQueue.enqueue(
    "+1234567890",
    "[Document uploaded: report.pdf]",
    10,
    [attachment],
  );

  const queuePromise = (gateway as any).processQueue("+1234567890", mockSock);
  // Complete the turn with a result event while it is pending (the
  // daemon orders the terminal event before the RPC response).
  mockIpc.emitNotification("stream/event", { type: "result" });
  await queuePromise;

  const submit = mockIpc.requests.find(
    (r: { method: string; params: any }) => r.method === "submitMessage",
  );
  assert.ok(submit);
  assert.deepEqual(submit.params.attachments, [attachment]);
  assert.match(submit.params.prompt, /Document uploaded/);
});

test("a document refused by the attachment budget is answered, not swallowed (#967 review)", async () => {
  const gateway = new WhatsAppGateway();
  const mockSock = createMockSock();
  const mockIpc = createMockIpcClient();

  (gateway as any).ipcClient = mockIpc;
  (gateway as any).config = {
    allowFrom: ["+1234567890"],
    mediaEnabled: true,
    maxQueueSize: 10,
  };
  // The budget is nearly exhausted: a 40 MiB filler is queued, so the
  // document's 30 MiB block (70 MiB total) must be rejected by the byte cap,
  // and the sender answered in place of a queue entry that would never be
  // drained.
  const filler = {
    type: "document",
    source: {
      type: "base64",
      media_type: "application/pdf",
      data: "A".repeat(40 * 1024 * 1024),
    },
  };
  assert.equal(
    (gateway as any).messageQueue.enqueue("+1234567890", "filler", 10, [
      filler,
    ]),
    true,
  );
  (gateway as any).mediaHandler = {
    handleDocument: async () => ({
      attachment: {
        type: "document",
        source: {
          type: "base64",
          media_type: "application/pdf",
          data: "Q".repeat(30 * 1024 * 1024),
        },
      },
      fileName: "report.pdf",
    }),
  };

  (gateway as any).setupInboundHandler(mockSock);
  mockSock.ev.emit("messages.upsert", {
    messages: [
      {
        key: { id: "doc_budget", remoteJid: "1234567890@s.whatsapp.net" },
        message: {
          documentMessage: {
            fileName: "report.pdf",
            mimetype: "application/pdf",
          },
        },
      },
    ],
  });
  // Let the async handler run to its reply.
  await new Promise((r) => setTimeout(r, 20));

  const reply = mockSock.sentMessages.find((m: { content: any }) =>
    /Document queue is full/.test(m.content?.text ?? ""),
  );
  assert.ok(reply, "the sender gets a visible queue-full reply");
  assert.equal(
    (gateway as any).messageQueue.queueLength("+1234567890"),
    1,
    "only the filler entry is queued — the refused document never enters",
  );
  assert.equal(
    mockIpc.requests.some(
      (r: { method: string }) => r.method === "submitMessage",
    ),
    false,
    "the refused document is never submitted",
  );
});

test("setupInboundHandler calls readMessages to mark inbound messages as read", async () => {
  const gateway = new WhatsAppGateway();
  const mockSock = createMockSock();
  let readKeys: any[] = [];
  mockSock.readMessages = async (keys: any[]) => {
    readKeys.push(...keys);
  };

  (gateway as any).config = {
    allowFrom: ["+1234567890"],
    groupPolicy: "allow",
    dmPolicy: "allow",
    maxQueueSize: 10,
  };

  (gateway as any).setupInboundHandler(mockSock);

  const msgKey = { id: "msg_read_1", remoteJid: "1234567890@s.whatsapp.net" };
  mockSock.ev.emit("messages.upsert", {
    messages: [
      {
        key: msgKey,
        message: { conversation: "Hello read marker" },
      },
    ],
  });

  assert.equal(readKeys.length, 1);
  assert.deepEqual(readKeys[0], msgKey);
});

test("setupInboundHandler logs warning when readMessages throws an error", async () => {
  const gateway = new WhatsAppGateway();
  const mockSock = createMockSock();
  mockSock.readMessages = async () => {
    throw new Error("Failed to send read receipt");
  };

  (gateway as any).config = {
    allowFrom: ["+1234567890"],
    groupPolicy: "allow",
    dmPolicy: "allow",
    maxQueueSize: 10,
  };

  (gateway as any).setupInboundHandler(mockSock);

  const msgKey = {
    id: "msg_read_fail",
    remoteJid: "1234567890@s.whatsapp.net",
  };

  // Should not throw even when readMessages fails
  assert.doesNotThrow(() => {
    mockSock.ev.emit("messages.upsert", {
      messages: [
        {
          key: msgKey,
          message: { conversation: "Message with read failure" },
        },
      ],
    });
  });

  // The handler awaits readMessages before enqueuing; yield so the async
  // handler reaches the queue. Processing continues past the read-receipt
  // failure: with no daemon connection the turn fails fast pre-flight
  // and the message requeues until reconnect (#1040, was #959 fail-fast).
  await new Promise((r) => setTimeout(r, 20));
  assert.equal(
    (gateway as any).messageQueue.isProcessing("+1234567890"),
    false,
    "message processing must continue after a read-receipt failure",
  );
  assert.match(
    mockSock.sentMessages.map((m: any) => m.content.text).join("\n"),
    /queued/,
  );
  assert.equal(
    (gateway as any).messageQueue.queueLength("+1234567890"),
    1,
    "the unsubmitted message is preserved for reconnect, not dropped",
  );
});

// ── #470: ownership / reply-target / wedge hardening ───────────────────

test("cross-client permission_request is ignored by the WhatsApp gateway", async () => {
  const gateway = new WhatsAppGateway();
  const mockSock = createMockSock();
  const mockIpc = createMockIpcClient();

  (gateway as any).ipcClient = mockIpc;
  (gateway as any).ownClientId = 42;
  (gateway as any).control = { request: async () => ({}) };
  (gateway as any).senderTracker.registerSender(
    "+1234567890",
    "1234567890@s.whatsapp.net",
    false,
  );
  (gateway as any).setupStreamHandler(mockSock);
  // Start a pending turn so stream events reach the session hooks.
  (gateway as any).messageQueue.enqueue("+1234567890", "hi", 10);
  const queuePromise = (gateway as any).processQueue("+1234567890", mockSock);

  // Foreign client's permission request must not be posted or registered.
  mockIpc.emitNotification("stream/event", {
    type: "permission_request",
    client_id: 99,
    tool_use_id: "foreign_req",
    tool_name: "bash",
    description: "foreign tool call",
  });
  assert.equal(mockSock.sentMessages.length, 0);
  assert.equal(
    (gateway as any).permissionManager.getPending("+1234567890"),
    null,
  );

  // Our own client's request is still processed.
  mockIpc.emitNotification("stream/event", {
    type: "permission_request",
    client_id: 42,
    tool_use_id: "own_req",
    tool_name: "bash",
    description: "Run command ls",
  });
  assert.equal(mockSock.sentMessages.length, 1);
  assert.match(mockSock.sentMessages[0].content.text, /Permission Request/);

  // Settle the turn explicitly instead of leaving it to the backstop
  // after the assertions (#1040: no dangling processQueue turns).
  mockIpc.emitNotification("stream/event", { type: "result" });
  await queuePromise;
});

test("an in-flight DM turn keeps posting to the DM after a group message retargets the tracker", async () => {
  const gateway = new WhatsAppGateway();
  const mockSock = createMockSock();
  const mockIpc = createMockIpcClient();

  const dmJid = "1234567890@s.whatsapp.net";
  const groupJid = "1234567890-99999@g.us";

  (gateway as any).ipcClient = mockIpc;
  (gateway as any).senderTracker.registerSender("+1234567890", dmJid, false);
  (gateway as any).setupStreamHandler(mockSock);
  // Turn starts as a DM → target pinned at dequeue.
  (gateway as any).messageQueue.enqueue("+1234567890", "hi", 10);
  const queuePromise = (gateway as any).processQueue("+1234567890", mockSock);

  // Same phone sends from a group; tracker is overwritten for FUTURE turns.
  (gateway as any).senderTracker.registerSender("+1234567890", groupJid, true);
  assert.equal((gateway as any).senderTracker.getJid("+1234567890"), groupJid);

  // Accumulate + terminal result: must still go to the pinned DM target.
  mockIpc.emitNotification("stream/event", {
    type: "assistant_chunk",
    content: "private answer",
  });
  mockIpc.emitNotification("stream/event", { type: "result" });
  await queuePromise;

  assert.equal(mockSock.sentMessages.length, 1);
  assert.equal(mockSock.sentMessages[0].jid, dmJid);
  assert.notEqual(mockSock.sentMessages[0].jid, groupJid);
});

test("result event completes the turn (terminal precedes the RPC response on the wire)", async () => {
  const gateway = new WhatsAppGateway();
  const mockSock = createMockSock();
  const mockIpc = createMockIpcClient();

  // The daemon writes the terminal stream event before the
  // submitMessage RPC response on the ordered socket
  // (shared_client/session.rs drain_submit_events), so simulate
  // that ordering: emit chunk+result, then resolve the RPC.
  let activeKeyAtResponse: string | null | undefined;
  mockIpc.request = async (method: string, params: any) => {
    mockIpc.requests.push({ method, params });
    mockIpc.emitNotification("stream/event", {
      type: "assistant_chunk",
      content: "the answer",
    });
    mockIpc.emitNotification("stream/event", { type: "result" });
    activeKeyAtResponse = (gateway as any).turnSession?.activeKey;
    return { success: true };
  };

  (gateway as any).ipcClient = mockIpc;
  (gateway as any).config = { maxQueueSize: 10 };
  (gateway as any).senderTracker.registerSender(
    "+1234567890",
    "1234567890@s.whatsapp.net",
    false,
  );
  (gateway as any).messageQueue.enqueue("+1234567890", "Hello", 10);
  (gateway as any).setupStreamHandler(mockSock);

  await (gateway as any).processQueue("+1234567890", mockSock);

  assert.equal(
    activeKeyAtResponse,
    "+1234567890",
    "the slot stays held until the terminal event settles the turn",
  );
  assert.equal(mockSock.sentMessages.length, 1);
  assert.equal(mockSock.sentMessages[0].content.text, "the answer");
  assert.equal((gateway as any).turnSession.isProcessing, false);
  assert.equal((gateway as any).turnSession.activeKey, null);
});

test("a lost terminal event triggers the watchdog, releases the slot and notifies", async () => {
  const gateway = new WhatsAppGateway();
  const mockSock = createMockSock();
  const mockIpc = createMockIpcClient();
  const dmJid = "1234567890@s.whatsapp.net";

  // The submit RPC never resolves (daemon accepted the turn, then
  // went silent): no terminal event and no backstop — only the
  // idle watchdog can release the slot.
  mockIpc.request = (method: string, params: any) => {
    mockIpc.requests.push({ method, params });
    return new Promise(() => {});
  };

  (gateway as any).ipcClient = mockIpc;
  (gateway as any).config = { maxQueueSize: 10 };
  (gateway as any).senderTracker.registerSender("+1234567890", dmJid, false);
  (gateway as any).setupStreamHandler(mockSock);
  (gateway as any).turnSession.watchdogMs = 20;
  (gateway as any).messageQueue.enqueue("+1234567890", "Hello", 10);
  const queuePromise = (gateway as any).processQueue("+1234567890", mockSock);

  await new Promise((resolve) => setTimeout(resolve, 80));
  await queuePromise;

  assert.equal((gateway as any).turnSession.isProcessing, false);
  assert.equal((gateway as any).turnSession.activeKey, null);
  assert.equal(mockSock.sentMessages.length, 1);
  assert.equal(mockSock.sentMessages[0].jid, dmJid);
  assert.match(mockSock.sentMessages[0].content.text, /lost|released|retry/i);
});

test("queued messages while slot is held are preserved and retried when slot frees (#534)", async () => {
  const gateway = new WhatsAppGateway();
  const mockSock = createMockSock();
  const mockIpc = createMockIpcClient();

  // submitMessage stays pending until the test completes the turn
  // (daemon ordering: terminal event first, RPC response after).
  const submitResolvers: Array<() => void> = [];
  mockIpc.request = (method: string, params: any) => {
    mockIpc.requests.push({ method, params });
    if (method === "submitMessage") {
      return new Promise((resolve) =>
        submitResolvers.push(() => resolve({ success: true })),
      );
    }
    return Promise.resolve({ success: true });
  };
  const completeTurn = (chunk: string) => {
    mockIpc.emitNotification("stream/event", {
      type: "assistant_chunk",
      content: chunk,
    });
    mockIpc.emitNotification("stream/event", { type: "result" });
    submitResolvers.shift()?.();
  };

  (gateway as any).ipcClient = mockIpc;
  (gateway as any).sock = mockSock;
  (gateway as any).config = { maxQueueSize: 10 };
  (gateway as any).setupStreamHandler(mockSock);

  const sender1 = "+1111111111";
  const sender2 = "+2222222222";
  (gateway as any).senderTracker.registerSender(
    sender1,
    "11111@s.whatsapp.net",
  );
  (gateway as any).senderTracker.registerSender(
    sender2,
    "22222@s.whatsapp.net",
  );

  // Sender 1 starts processing
  (gateway as any).messageQueue.enqueue(sender1, "Msg 1 from S1", 10);
  const p1 = (gateway as any).processQueue(sender1, mockSock);
  await new Promise((r) => setTimeout(r, 10));

  assert.equal((gateway as any).turnSession.activeKey, sender1);

  // Sender 2 enqueues messages while Sender 1 holds the slot
  (gateway as any).messageQueue.enqueue(sender2, "Msg 1 from S2", 10);
  (gateway as any).messageQueue.enqueue(sender2, "Msg 2 from S2", 10);

  // processQueue for sender2 should see slot is busy, notify, park in waitingSenders, but NOT discard items!
  await (gateway as any).processQueue(sender2, mockSock);

  assert.equal((gateway as any).messageQueue.queueLength(sender2), 2);
  assert.equal((gateway as any).waitingSenders.has(sender2), true);

  // Sender 1 completes; its settle should retry Sender 2
  completeTurn("Reply to S1");
  await p1;
  await new Promise((r) => setTimeout(r, 20));
  assert.equal((gateway as any).turnSession.activeKey, sender2);

  // Complete Sender 2's first turn
  completeTurn("Reply to S2-1");
  await new Promise((r) => setTimeout(r, 20));

  // Complete Sender 2's second turn
  completeTurn("Reply to S2-2");

  // Wait for queue to drain
  for (let i = 0; i < 20; i++) {
    if ((gateway as any).messageQueue.queueLength(sender2) === 0) break;
    await new Promise((r) => setTimeout(r, 20));
  }

  assert.equal((gateway as any).messageQueue.queueLength(sender2), 0);
});

test("tool_result truncates oversized error messages (#534)", async () => {
  const gateway = new WhatsAppGateway();
  const mockSock = createMockSock();
  const mockIpc = createMockIpcClient();

  (gateway as any).ipcClient = mockIpc;
  (gateway as any).senderTracker.registerSender(
    "+1234567890",
    "1234567890@s.whatsapp.net",
  );
  (gateway as any).setupStreamHandler(mockSock);
  // Start a pending turn so the event reaches the session hooks.
  (gateway as any).messageQueue.enqueue("+1234567890", "hi", 10);
  const queuePromise = (gateway as any).processQueue("+1234567890", mockSock);

  const hugeError = "E".repeat(2000);
  mockIpc.emitNotification("stream/event", {
    type: "tool_result",
    is_error: true,
    output: hugeError,
  });

  assert.equal(mockSock.sentMessages.length, 1);
  const text = mockSock.sentMessages[0].content.text;
  assert.ok(text.length < 650);
  assert.match(text, /\.\.\.$/);

  // Settle explicitly; a dangling turn would settle via backstop later.
  mockIpc.emitNotification("stream/event", { type: "result" });
  await queuePromise;
});

test("malformed inbound payloads are contained without crashing the handler", async () => {
  const gateway = new WhatsAppGateway();
  const mockSock = createMockSock();

  (gateway as any).config = {
    allowFrom: ["+1234567890"],
    groupPolicy: "allow",
    dmPolicy: "allow",
    maxQueueSize: 10,
  };
  (gateway as any).setupInboundHandler(mockSock);

  const lines: string[] = [];
  const originalError = console.error;
  console.error = (line?: unknown) => {
    lines.push(String(line));
  };
  try {
    // Message with no key at all, and a message whose key has no remoteJid —
    // both used to throw inside the unawaited event callback.
    mockSock.ev.emit("messages.upsert", {
      messages: [{ message: { conversation: "hi" } }],
    });
    mockSock.ev.emit("messages.upsert", {
      messages: [{ key: { id: "msg_nojid" }, message: { conversation: "hi" } }],
    });
  } finally {
    console.error = originalError;
  }

  assert.equal(mockSock.sentMessages.length, 0);
  assert.equal((gateway as any).messageQueue.hasQueued("+1234567890"), false);
});

test("a throw inside inbound processing is contained and logged", async () => {
  const gateway = new WhatsAppGateway();
  const mockSock = createMockSock();

  (gateway as any).config = {
    allowFrom: ["+1234567890"],
    groupPolicy: "allow",
    dmPolicy: "allow",
    maxQueueSize: 10,
  };
  (gateway as any).setupInboundHandler(mockSock);
  (gateway as any).processIncomingMessage = async () => {
    throw new Error("simulated handler bug");
  };

  const lines: string[] = [];
  const originalError = console.error;
  console.error = (line?: unknown) => {
    lines.push(String(line));
  };
  try {
    mockSock.ev.emit("messages.upsert", {
      messages: [
        {
          key: { id: "msg_1", remoteJid: "1234567890@s.whatsapp.net" },
          message: { conversation: "hello" },
        },
      ],
    });
    // The throw surfaces through a microtask (the unawaited event callback
    // awaits processIncomingMessage); give it a macrotask to land.
    await new Promise((resolve) => setTimeout(resolve, 10));
  } finally {
    console.error = originalError;
  }

  const joined = lines.join("\n");
  assert.match(joined, /Inbound message handler error/);
  assert.match(joined, /simulated handler bug/);
});

test("a throw inside stream/event processing is contained and logged", async () => {
  const gateway = new WhatsAppGateway();
  const mockSock = createMockSock();
  const mockIpc = createMockIpcClient();

  (gateway as any).ipcClient = mockIpc;
  (gateway as any).senderTracker.registerSender(
    "+1234567890",
    "1234567890@s.whatsapp.net",
  );
  (gateway as any).setupStreamHandler(mockSock);
  (gateway as any).handleTurnEvent = async () => {
    throw new Error("simulated stream bug");
  };
  // A pending turn is required for the session to invoke the hook.
  (gateway as any).messageQueue.enqueue("+1234567890", "hi", 10);
  const queuePromise = (gateway as any).processQueue("+1234567890", mockSock);

  const lines: string[] = [];
  const originalError = console.error;
  console.error = (line?: unknown) => {
    lines.push(String(line));
  };
  try {
    mockIpc.emitNotification("stream/event", { type: "assistant_chunk" });
    // The callback is invoked without awaiting; give the rejection a
    // microtask to surface.
    await new Promise((resolve) => setTimeout(resolve, 10));
  } finally {
    console.error = originalError;
  }

  const joined = lines.join("\n");
  assert.match(joined, /stream\/event handler error/);
  assert.match(joined, /simulated stream bug/);

  // Settle the turn explicitly instead of leaving it dangling (#1040).
  mockIpc.emitNotification("stream/event", { type: "result" });
  await queuePromise;
});

// Regression (#705): resolving the credential directory used to run inside the
// constructor, so a bare `new WhatsAppGateway()` with `KERVAN_HOME` set moved the
// operator's real `~/.kervan/whatsapp-auth` — every unit test did it.
test("constructing a gateway never moves credentials", () => {
  const base = fs.mkdtempSync(path.join(os.tmpdir(), "kervan-wa-hermetic-"));
  const home = path.join(base, "home");
  const root = path.join(base, "state");
  const legacy = path.join(home, ".kervan", "whatsapp-auth");
  fs.mkdirSync(legacy, { recursive: true });
  fs.writeFileSync(path.join(legacy, "creds.json"), '{"me":{"id":"1"}}');
  fs.mkdirSync(root);
  const saved = {
    home: process.env.HOME,
    kervan: process.env.KERVAN_HOME,
    config: process.env.KERVAN_CONFIG_PATH,
  };
  try {
    process.env.HOME = home;
    process.env.KERVAN_HOME = root;
    process.env.KERVAN_CONFIG_PATH = path.join(base, "config.json");
    const gateway = new WhatsAppGateway();
    assert.ok(gateway, "construction must succeed without touching the fs");
    assert.ok(
      fs.existsSync(path.join(legacy, "creds.json")),
      "the legacy credential directory must still be in place",
    );
    assert.equal(fs.existsSync(path.join(root, "whatsapp-auth")), false);
  } finally {
    for (const [key, value] of Object.entries({
      HOME: saved.home,
      KERVAN_HOME: saved.kervan,
      KERVAN_CONFIG_PATH: saved.config,
    })) {
      if (value === undefined) delete process.env[key];
      else process.env[key] = value;
    }
    fs.rmSync(base, { recursive: true, force: true });
  }
});

test("prepareRun honours its seams: no ambient home, state root decides all", () => {
  // Round-3 blocking finding: `start(seams)` merely *passed* a seam; nothing
  // asserted the consequence, so `prepareStateRoot({})` moved the operator's real
  // `~/.kervan/whatsapp-auth` while every test stayed green. This drives the same
  // step with a seeded decoy home and asserts every path it resolves.
  const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), "gateway-run-test-"));
  const root = path.join(tmpDir, "state");
  const home = path.join(tmpDir, "home");
  const legacy = path.join(home, ".kervan", "whatsapp-auth");
  fs.mkdirSync(legacy, { recursive: true });
  fs.writeFileSync(path.join(legacy, "creds.json"), "{}");

  const seams = {
    resolve: () => root,
    userHome: () => home,
    warn: () => {},
    logSink: () => {},
  };
  const configPath = path.join(tmpDir, "config.json");
  fs.writeFileSync(
    configPath,
    JSON.stringify({ whatsapp: { enabled: true, allowFrom: [] } }),
  );
  const gateway = new WhatsAppGateway({ configPath });
  const { logFile } = (gateway as any).prepareRun(seams, {
    ...DEFAULT_WHATSAPP_CONFIG,
    phoneNumber: "+15550000001",
    proxy: "socks5://127.0.0.1:1080",
  });

  assert.equal(logFile, path.join(root, "logs", "kervan-whatsapp.log"));
  assert.equal(
    (gateway as any).session.authDir,
    path.join(root, "whatsapp-auth"),
    "the session must read the state root's credential dir, not os.homedir()",
  );
  // The operator's proxy and pairing hint reach the session: dropping them leaves
  // the gateway connecting directly, silently bypassing the configured proxy.
  assert.equal((gateway as any).session.proxyUrl, "socks5://127.0.0.1:1080");
  assert.equal((gateway as any).session.pairingPhone, "+15550000001");
  assert.equal(
    (gateway as any).pidFile,
    path.join(root, "whatsapp-gateway.pid"),
  );
  assert.equal(
    fs.existsSync(path.join(root, "whatsapp-auth", "creds.json")),
    true,
  );
  assert.equal(fs.existsSync(legacy), false, "the decoy home must be emptied");
  assert.equal(fs.existsSync(path.join(home, ".kervan", "logs")), false);

  fs.rmSync(tmpDir, { recursive: true, force: true });
});

test("start() orchestrates prepareRun -> connect -> publishRunState (#707)", async () => {
  const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), "gateway-start-707-"));
  const root = path.join(tmpDir, "state");
  const configPath = path.join(tmpDir, "config.json");
  fs.writeFileSync(
    configPath,
    JSON.stringify({
      whatsapp: {
        enabled: true,
        allowFrom: ["+15550000001"],
        sharedSessionId: "test-session-707",
      },
    }),
  );

  const mockSock = createMockSock();
  const mockIpc = createMockIpcClient();
  let disconnectRegistered = false;
  mockIpc.onDisconnect = () => {
    disconnectRegistered = true;
  };
  let errorHandlersInstalled = false;
  let shutdownSock: unknown = null;

  const gateway = new WhatsAppGateway({ configPath });
  try {
    await gateway.start({
      resolve: () => root,
      userHome: () => path.join(tmpDir, "home"),
      warn: () => {},
      logSink: () => {},
      connect: async () => {
        (gateway as any).ipcClient = mockIpc;
        (gateway as any).sock = mockSock;
        return { sock: mockSock, client: mockIpc as any };
      },
      installErrorHandlers: () => {
        errorHandlersInstalled = true;
      },
      setupShutdown: (sock) => {
        shutdownSock = sock;
      },
    });

    const expectedLogFile = path.join(root, "logs", "kervan-whatsapp.log");
    const status = await dispatchCommand({
      ipcClient: mockIpc as any,
      control: mockIpc as any,
      args: "/gateway status",
      sender: "+15550000001",
      jid: "15550000001@s.whatsapp.net",
      isPrivateChat: true,
      sock: mockSock,
    });
    assert.ok(status, "/gateway status must return output");
    assert.match(
      status,
      new RegExp(
        `Log: ${expectedLogFile.replace(/[.*+?^${}()|[\]\\]/g, "\\$&")}`,
      ),
      "setGatewayInfo must receive the resolved logFile from prepareRun",
    );

    const pidFile = path.join(root, "whatsapp-gateway.pid");
    assert.equal(
      fs.existsSync(pidFile),
      true,
      "writePidFile() must be called during start()",
    );
    const pidData = JSON.parse(fs.readFileSync(pidFile, "utf-8"));
    assert.equal(pidData.pid, process.pid);

    assert.equal(disconnectRegistered, true, "onDisconnect must be wired");
    assert.equal(
      mockSock.listeners["messages.upsert"]?.length,
      1,
      "inbound handler must be wired",
    );
    assert.equal(
      errorHandlersInstalled,
      true,
      "error handlers must be installed",
    );
    assert.equal(shutdownSock, mockSock, "shutdown handlers must be wired");
  } finally {
    (gateway as any).configWatcher?.close();
    fs.rmSync(tmpDir, { recursive: true, force: true });
  }
});

test("connect() initializes session, connects daemon, attaches control, and tracks client_id (#707)", async () => {
  const gateway = new WhatsAppGateway();
  const mockSock = createMockSock();
  const mockIpc = createMockIpcClient();
  const mockControl = { request: async () => ({}), close: async () => {} };
  const fakeInfo = {
    pid: 4321,
    session_id: "sess-707",
    cwd: "/tmp/proj",
    socket: "/tmp/kervan.sock",
  };

  (gateway as any).config = {
    ...DEFAULT_WHATSAPP_CONFIG,
    sharedSessionId: "shared-707",
  };
  (gateway as any).session = {
    initialize: async () => mockSock,
  };
  (gateway as any).daemonConnector = {
    reconnectCount: 2,
    lastConnectAt: new Date(),
    discoverAndConnect: async () => ({
      client: mockIpc,
      info: fakeInfo,
      clientId: 11,
    }),
  };

  let attachArgs: any = null;
  const result = await (gateway as any).connect({
    attachControl: async (opts: any) => {
      attachArgs = opts;
      return mockControl;
    },
  });

  assert.equal(result.sock, mockSock);
  assert.equal(result.client, mockIpc);
  assert.equal((gateway as any).sock, mockSock);
  assert.equal((gateway as any).ipcClient, mockIpc);
  assert.equal((gateway as any).daemonInfo, fakeInfo);
  assert.equal((gateway as any).ownClientId, 11);
  assert.equal((gateway as any).control, mockControl);
  assert.equal(attachArgs.socketPath, fakeInfo.socket);

  mockIpc.emitNotification("client_id_changed", { client_id: 22 });
  assert.equal((gateway as any).ownClientId, 22);
});

test("publishRunState() publishes logFile, writes PID file, and wires handlers (#707)", async () => {
  const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), "gateway-pub-707-"));
  const pidFile = path.join(tmpDir, "whatsapp-gateway.pid");
  const logFile = path.join(tmpDir, "logs", "kervan-whatsapp.log");

  const gateway = new WhatsAppGateway();
  const mockSock = createMockSock();
  const mockIpc = createMockIpcClient();
  let disconnectWired = false;
  mockIpc.onDisconnect = () => {
    disconnectWired = true;
  };
  (gateway as any).ipcClient = mockIpc;
  (gateway as any).pidFile = pidFile;

  let errorHandlersCalled = false;
  let shutdownCalled = false;
  (gateway as any).publishRunState(mockSock, mockIpc, logFile, {
    installErrorHandlers: () => {
      errorHandlersCalled = true;
    },
    setupShutdown: () => {
      shutdownCalled = true;
    },
  });

  const status = await dispatchCommand({
    ipcClient: mockIpc as any,
    control: mockIpc as any,
    args: "/gateway status",
    sender: "+15550000001",
    jid: "15550000001@s.whatsapp.net",
    isPrivateChat: true,
    sock: mockSock,
  });
  assert.ok(status && status.includes(`Log: ${logFile}`));
  assert.equal(fs.existsSync(pidFile), true);
  assert.equal(disconnectWired, true);
  assert.equal(mockSock.listeners["messages.upsert"]?.length, 1);
  assert.equal(errorHandlersCalled, true);
  assert.equal(shutdownCalled, true);

  fs.rmSync(tmpDir, { recursive: true, force: true });
});

test("daemon reconnect callbacks never restore a superseded Baileys socket (#1227)", async () => {
  const gateway = new WhatsAppGateway() as any;
  const dead = createMockSock();
  const live = createMockSock();
  const ipc = createMockIpcClient();
  let onDisconnect: (() => void) | null = null;
  ipc.onDisconnect = (cb: () => void) => {
    onDisconnect = cb;
  };
  gateway.config = { ...DEFAULT_WHATSAPP_CONFIG, reconnectMaxMs: 1 };
  gateway.ipcClient = ipc;
  gateway.publishRunState(dead, ipc, null, {
    installErrorHandlers: () => {},
    setupShutdown: () => {},
  });
  gateway.rebindSocketHandlers(live);

  let reconnectArg: unknown = "not-called";
  gateway.reconnectDaemon = async (arg?: unknown) => {
    reconnectArg = arg;
  };
  (onDisconnect as (() => void) | null)?.();

  assert.equal(reconnectArg, undefined);
  assert.equal(gateway.sock, live);
  assert.equal(dead.listeners["messages.upsert"]?.length, 0);
  assert.equal(live.listeners["messages.upsert"]?.length, 1);
});

test("reconnectDaemon subscribes the fresh IPC client and keeps the live socket (#1227)", async () => {
  const gateway = new WhatsAppGateway() as any;
  const live = createMockSock();
  const fresh = createMockIpcClient();
  const info = {
    pid: 4321,
    session_id: "sess-1201",
    cwd: "/tmp/proj",
    socket: "/tmp/kervan.sock",
  };
  gateway.config = { ...DEFAULT_WHATSAPP_CONFIG, reconnectMaxMs: 1 };
  gateway.sock = live;
  gateway.control = { close: async () => {} };
  gateway.daemonConnector = {
    reconnectCount: 1,
    lastConnectAt: new Date(),
    discoverAndConnect: async () => ({
      client: fresh,
      info,
      clientId: 9,
    }),
  };
  gateway.setupInboundHandler(live);

  await gateway.reconnectDaemon({
    sleep: async () => {},
    attachControl: async () => ({
      request: async () => ({}),
      close: async () => {},
    }),
  });

  assert.equal(gateway.sock, live);
  assert.equal(gateway.streamSock, live);
  assert.equal(live.listeners["messages.upsert"]?.length, 1);
  assert.equal(fresh.notificationListeners["stream/event"]?.length, 1);
});

test("a quoted /help still dispatches the command instead of queueing media (#1227)", async () => {
  const gateway = new WhatsAppGateway() as any;
  const sock = createMockSock();
  gateway.config = {
    ...DEFAULT_WHATSAPP_CONFIG,
    allowFrom: ["+1234567890"],
    dmPolicy: "allow",
    groupPolicy: "allow",
    mediaEnabled: true,
  };
  gateway.ipcClient = createMockIpcClient();
  gateway.control = { request: async () => ({}) };
  gateway.mediaHandler = {
    handleImage: async () => {
      throw new Error("quoted download must not run for commands");
    },
    cleanup: () => {},
  };
  gateway.setupInboundHandler(sock);
  sock.ev.emit("messages.upsert", {
    messages: [
      {
        key: { id: "quoted_cmd", remoteJid: "1234567890@s.whatsapp.net" },
        message: {
          extendedTextMessage: {
            text: "/help",
            contextInfo: { quotedMessage: { imageMessage: {} } },
          },
        },
      },
    ],
  });
  await new Promise((r) => setTimeout(r, 20));

  assert.ok(
    sock.sentMessages.some((m) => /Commands|commands/.test(m.content.text)),
    "quoted /help must still dispatch the command",
  );
  assert.equal(gateway.messageQueue.queueLength("+1234567890"), 0);
});

test("unsupported quoted media keeps the user's text in the queue (#1227)", async () => {
  const gateway = new WhatsAppGateway() as any;
  const sock = createMockSock();
  gateway.config = {
    ...DEFAULT_WHATSAPP_CONFIG,
    allowFrom: ["+1234567890"],
    dmPolicy: "allow",
    groupPolicy: "allow",
    mediaEnabled: true,
  };
  gateway.ipcClient = createMockIpcClient();
  gateway.control = { request: async () => ({}) };
  gateway.setupInboundHandler(sock);
  sock.ev.emit("messages.upsert", {
    messages: [
      {
        key: { id: "quoted_audio", remoteJid: "1234567890@s.whatsapp.net" },
        message: {
          extendedTextMessage: {
            text: "Translate this voice note",
            contextInfo: {
              quotedMessage: { audioMessage: { fileLength: 100 } },
            },
          },
        },
      },
    ],
  });
  await new Promise((r) => setTimeout(r, 20));

  assert.ok(
    gateway.ipcClient.requests.some(
      (r: { method: string; params: any }) =>
        r.method === "submitMessage" &&
        r.params?.prompt === "Translate this voice note",
    ),
    "the user's text must still reach the daemon",
  );
  assert.ok(
    sock.sentMessages.some((m) => /not supported/.test(m.content.text)),
    "the user must see why the quote was not attached",
  );
});

test("a no-caption quoted image is attached instead of dropped (#1227 review)", async () => {
  const gateway = new WhatsAppGateway() as any;
  const sock = createMockSock();
  gateway.config = {
    ...DEFAULT_WHATSAPP_CONFIG,
    allowFrom: ["+1234567890"],
    dmPolicy: "allow",
    groupPolicy: "allow",
    mediaEnabled: true,
  };
  gateway.ipcClient = createMockIpcClient();
  gateway.control = { request: async () => ({}) };
  gateway.mediaHandler = {
    handleImage: async () => "/tmp/quoted-no-caption.png",
    cleanup: () => {},
  };
  gateway.setupInboundHandler(sock);
  sock.ev.emit("messages.upsert", {
    messages: [
      {
        key: {
          id: "quoted_no_caption",
          remoteJid: "1234567890@s.whatsapp.net",
        },
        message: {
          extendedTextMessage: {
            text: "",
            contextInfo: { quotedMessage: { imageMessage: {} } },
          },
        },
      },
    ],
  });
  await new Promise((r) => setTimeout(r, 20));

  assert.ok(
    gateway.ipcClient.requests.some(
      (r: { method: string; params: any }) =>
        r.method === "submitMessage" &&
        /Please describe this quoted image/.test(r.params?.prompt ?? "") &&
        /quoted-no-caption\.png/.test(r.params?.prompt ?? ""),
    ),
    "a no-caption quoted image must reach the daemon as an attachment",
  );
});

test("a timed-out quoted image still cleans a late-written temp file (#1227 round 2)", async () => {
  const cleaned: string[] = [];
  let release: ((path: string) => void) | null = null;
  const work = new Promise<string>((resolve) => {
    release = resolve;
  });
  const result = await boundedQuotedMedia(
    work,
    "test image",
    (late) => cleaned.push(late),
    5,
  );
  assert.equal(result, null);
  (release as unknown as (value: string) => void)("/tmp/kervan-wa-late.png");
  await new Promise((r) => setTimeout(r, 10));
  assert.deepEqual(cleaned, ["/tmp/kervan-wa-late.png"]);
});
