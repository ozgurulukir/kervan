import { describe, it } from "node:test";
import * as assert from "node:assert/strict";
import { isSlashCommand, handleSlashCommand } from "./commands.js";
import { CLOSE_QUIT, QUIT_REASON } from "./wsReject.js";

function createMockWs() {
  const sent: any[] = [];
  return {
    readyState: 1, // WebSocket.OPEN
    send(data: string) {
      sent.push(JSON.parse(data));
    },
    sent,
  };
}

describe("Web Gateway Slash Commands", () => {
  it("isSlashCommand detects slash commands correctly", () => {
    assert.equal(isSlashCommand("/mesh status"), true);
    assert.equal(isSlashCommand("/find test"), true);
    assert.equal(isSlashCommand("  /catalog decisions  "), true);
    assert.equal(isSlashCommand("/team list"), true);
    assert.equal(isSlashCommand("hello world"), false);
    assert.equal(isSlashCommand(""), false);
    assert.equal(isSlashCommand(null), false);
    assert.equal(isSlashCommand(undefined), false);
  });

  it("handles /mesh status and returns live topology without calling submitMessage", async () => {
    const ws = createMockWs();
    let meshStatusCalled = false;
    let submitMessageCalled = false;

    const mockIpc = {
      async request(method: string) {
        if (method === "meshStatus") {
          meshStatusCalled = true;
          return {
            enabled: true,
            node_id: "node_1",
            node_urn: "urn:kervan:node:1",
            alias: "web-node",
            bind_addr: "127.0.0.1",
            listen_port: 7100,
            active_peer_count: 1,
            pending_consent_count: 0,
            pinned_peer_count: 1,
          };
        }
        if (method === "submitMessage") {
          submitMessageCalled = true;
          return {};
        }
        return {};
      },
    };

    const handled = await handleSlashCommand({
      prompt: "/mesh status",
      ipc: mockIpc as any,
      ws: ws as any,
    });

    assert.equal(handled, true);
    assert.equal(meshStatusCalled, true);
    assert.equal(submitMessageCalled, false);

    assert.equal(ws.sent.length, 3);
    assert.equal(ws.sent[0].type, "stream");
    assert.equal(ws.sent[0].data.type, "assistant_chunk");
    assert.match(ws.sent[0].data.content, /Fleet Mesh Topology Status/);
    assert.match(ws.sent[0].data.content, /web-node/);
    assert.equal(ws.sent[1].type, "stream");
    assert.equal(ws.sent[1].data.type, "result");
    assert.equal(ws.sent[2].type, "submitDone");
  });

  it("handles /find and dispatches unified search", async () => {
    const ws = createMockWs();
    let unifiedSearchCalled = false;
    let queryParam = "";

    const mockIpc = {
      async request(method: string, params: any) {
        if (method === "unifiedSearch") {
          unifiedSearchCalled = true;
          queryParam = params.query;
          return {
            results: [
              {
                badge: "MEM",
                title: "Memory item",
                score: 0.95,
                project: "test-proj",
                reference: "ref-1",
                snippet: "Found some rust code",
              },
            ],
          };
        }
        return {};
      },
    };

    const handled = await handleSlashCommand({
      prompt: "/find rust",
      ipc: mockIpc as any,
      ws: ws as any,
    });

    assert.equal(handled, true);
    assert.equal(unifiedSearchCalled, true);
    assert.equal(queryParam, "rust");
    assert.match(ws.sent[0].data.content, /Unified Search Results/);
    assert.match(ws.sent[0].data.content, /Found some rust code/);
  });

  it("handles /catalog decisions and queries architectural decisions", async () => {
    const ws = createMockWs();
    let memoryListCalled = false;

    const mockIpc = {
      async request(method: string) {
        if (method === "memoryList") {
          memoryListCalled = true;
          return {
            count: 1,
            memories: [
              {
                id: "mem-1",
                content: "Use Noise XX for transport",
                category: "decision",
                created_at: "2026-10-10T12:00:00Z",
                importance: 0.95,
                source: "urn:kervan:artifact:adr-002",
              },
            ],
          };
        }
        return {};
      },
    };

    const handled = await handleSlashCommand({
      prompt: "/catalog decisions",
      ipc: mockIpc as any,
      ws: ws as any,
    });

    assert.equal(handled, true);
    assert.equal(memoryListCalled, true);
    assert.match(ws.sent[0].data.content, /Architectural Decisions/);
    assert.match(ws.sent[0].data.content, /Use Noise XX for transport/);
  });

  it("handles /team list and formats output", async () => {
    const ws = createMockWs();
    let teamListCalled = false;

    const mockIpc = {
      async request(method: string) {
        if (method === "teamList") {
          teamListCalled = true;
          return {
            teams: [
              {
                id: "team-web-1",
                mode: "dag",
                status: "completed",
                task: "Audit web gateway",
                // Wire-true AgentTeam shape (counts derive from the roster).
                agents: [
                  { id: "agent-a", name: "recon", status: "completed" },
                  { id: "agent-b", name: "scan", status: "completed" },
                ],
                total_tokens: 600,
                total_cost_usd: 0.01,
                created_at: "2026-11-12T00:00:00Z",
              },
            ],
            count: 1,
          };
        }
        return {};
      },
    };

    const handled = await handleSlashCommand({
      prompt: "/team list",
      ipc: mockIpc as any,
      ws: ws as any,
    });

    assert.equal(handled, true);
    assert.equal(teamListCalled, true);
    assert.match(ws.sent[0].data.content, /team-web-1/);
    assert.match(ws.sent[0].data.content, /Audit web gateway/);
  });

  it("intercepts unknown slash input and shows notice without calling LLM", async () => {
    const ws = createMockWs();
    let submitMessageCalled = false;

    const mockIpc = {
      async request(method: string) {
        if (method === "submitMessage") {
          submitMessageCalled = true;
        }
        return {};
      },
    };

    const handled = await handleSlashCommand({
      prompt: "/unknown_command_foo bar",
      ipc: mockIpc as any,
      ws: ws as any,
    });

    assert.equal(handled, true);
    assert.equal(submitMessageCalled, false);

    assert.equal(ws.sent.length, 3);
    assert.match(ws.sent[0].data.content, /Unknown command/);
    assert.match(ws.sent[0].data.content, /\/unknown_command_foo/);
    assert.match(ws.sent[0].data.content, /\/help/);
  });

  it("ignores non-slash messages and returns false", async () => {
    const ws = createMockWs();
    const mockIpc = {
      async request() {
        return {};
      },
    };

    const handled = await handleSlashCommand({
      prompt: "Can you explain this code?",
      ipc: mockIpc as any,
      ws: ws as any,
    });

    assert.equal(handled, false);
    assert.equal(ws.sent.length, 0);
  });

  it("preserves project session across handleSlashCommand calls sharing sessionState", async () => {
    const ws = createMockWs();
    const switchPrefixes: string[] = [];
    const mockIpc = {
      async request(method: string, params: any) {
        if (method === "projectsSwitch") {
          switchPrefixes.push(params.id_prefix);
          if (params.id_prefix === "home") {
            return {
              project: { id: "home", name: "Home HQ" },
              session_id: "home",
            };
          }
          return {
            project: { id: params.id_prefix, name: "Project" },
            session_id: `cwd-${params.id_prefix}`,
          };
        }
        return {};
      },
    };
    // The server holds one state object per WebSocket connection.
    const sessionState = {
      lastProjectSession: null,
      lastProjectId: null,
      currentSessionId: "web",
    };

    await handleSlashCommand({
      prompt: "/projects p1",
      ipc: mockIpc as any,
      ws: ws as any,
      sessionId: "web",
      sessionState: sessionState as any,
    });
    assert.deepEqual(switchPrefixes, ["p1"]);

    await handleSlashCommand({
      prompt: "/back",
      ipc: mockIpc as any,
      ws: ws as any,
      sessionId: "web",
      sessionState: sessionState as any,
    });
    assert.deepEqual(switchPrefixes, ["p1", "p1"]);
  });
  it("dispatches privileged commands from the web transport as a private session", async () => {
    // Operator-authored decision (commit 75374154, #672): a web session is a
    // single-operator, token-authenticated session, so the bridge must see
    // isPrivateChat: true — the same standing as a DM. Three sibling tests
    // already break if that flag is flipped; this one exists to make the
    // intent readable at the call site, because the token is the
    // entire boundary and the flip must be deliberate.
    const ws = createMockWs();
    let reloaded = false;
    const mockIpc = {
      async request(method: string) {
        if (method === "config.reload") reloaded = true;
        return { success: true };
      },
    };
    const handled = await handleSlashCommand({
      prompt: "/config reload",
      ipc: mockIpc as any,
      ws: ws as any,
    });
    assert.equal(handled, true);
    assert.equal(reloaded, true, "privileged command must reach the daemon");
    assert.doesNotMatch(
      ws.sent[0].data.content,
      /only available in a direct message/,
    );
  });

  it("`/quit` closes with the (code, reason) pair the client classifies on (#783)", async () => {
    const closed: Array<{ code?: number; reason?: string }> = [];
    const ws = {
      readyState: 1,
      send() {},
      close(code?: number, reason?: string) {
        closed.push({ code, reason });
      },
    };
    const mockIpc = { async request() {} };

    const handled = await handleSlashCommand({
      prompt: "/quit",
      ipc: mockIpc as any,
      ws: ws as any,
    });

    assert.equal(handled, true);
    // Behavioural, not a source-text check: a bare `1000` here is the whole of
    // #783 — the client treats it as a transient drop and the tab comes back a
    // second after the operator asked it to quit.
    assert.deepEqual(closed, [{ code: CLOSE_QUIT, reason: QUIT_REASON }]);
    assert.equal(CLOSE_QUIT, 1000, "a clean close, not an application code");
    assert.equal(QUIT_REASON, "Quit requested");
  });
});
