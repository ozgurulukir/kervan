import assert from "node:assert/strict";
import { describe, test } from "node:test";
import {
  abortCommand,
  allModularCommands,
  backCommand,
  clearCommand,
  CommandRegistry,
  cronCommand,
  debugCommand,
  homeCommand,
  memoryCommand,
  meshCommand,
  teamCommand,
  thinkCommand,
  toolsCommand,
  verboseCommand,
  wakeCommand,
} from "./cli/index.js";
import type { CliContext, CommandEntry } from "./cli/types.js";

function createMockContext(overrides: Partial<CliContext> = {}): CliContext {
  const defaultReq = async () => ({});
  return {
    client: {
      connected: true,
      request: defaultReq,
      call: async (method: string, ...args: any[]) => defaultReq(),
      disconnect: async () => {},
    } as any,
    control: {
      request: async () => ({}),
      call: async () => ({}),
      close: async () => {},
    } as any,
    socketPath: "/tmp/mock.sock",
    rl: { prompt: () => {} } as any,
    currentModel: "claude-3-5-sonnet",
    availableModels: ["claude-3-5-sonnet"],
    verboseMode: false,
    thinkingEnabled: false,
    debugMode: false,
    isStreaming: false,
    currentText: "",
    toolCount: 0,
    queryStartTime: 0,
    startSpinner: () => {},
    stopSpinner: () => {},
    updatePrompt: () => {},
    printPrompt: () => {},
    ...overrides,
  };
}

describe("CommandRegistry", () => {
  test("registers command and finds by primary name or alias", () => {
    const registry = new CommandRegistry();
    let executed = false;
    let receivedArgs = "";

    const entry: CommandEntry = {
      names: ["/quit", "/exit", "/q"],
      section: "Session & Info",
      help: "Disconnect",
      handler: async (args: string) => {
        executed = true;
        receivedArgs = args;
      },
    };

    registry.register(entry);

    assert.equal(registry.find("/quit"), entry);
    assert.equal(registry.find("/exit"), entry);
    assert.equal(registry.find("/q"), entry);
    assert.equal(registry.find("/unknown"), undefined);
  });

  test("executes command matching name and passes arguments", async () => {
    const registry = new CommandRegistry();
    let executedArgs = "";

    registry.register({
      names: ["/model"],
      section: "Conversation",
      help: "Select model",
      handler: async (args: string) => {
        executedArgs = args;
      },
    });

    const ctx = createMockContext();

    const res1 = await registry.execute("/model", ctx);
    assert.equal(res1, true);
    assert.equal(executedArgs, "");

    const res2 = await registry.execute("/model gpt-4o", ctx);
    assert.equal(res2, true);
    assert.equal(executedArgs, "gpt-4o");

    const res3 = await registry.execute("hello world", ctx);
    assert.equal(res3, false);

    const res4 = await registry.execute("/unregistered_cmd foo", ctx);
    assert.equal(res4, false);
  });

  test("does not prefix-match glued commands", async () => {
    const registry = new CommandRegistry();
    let executed = false;

    registry.register({
      names: ["/doc"],
      section: "Input",
      help: "Attach document",
      handler: () => {
        executed = true;
      },
    });

    const ctx = createMockContext();
    const handled = await registry.execute("/docx file.docx", ctx);
    assert.equal(handled, false);
    assert.equal(executed, false);
  });

  test("registerCommand registers all aliases", () => {
    const registry = new CommandRegistry();
    registry.registerCommand({
      name: "/clear",
      aliases: ["/cls"],
      section: "Session",
      description: "Clear screen",
      execute: () => {},
    });

    assert.ok(registry.find("/clear"));
    assert.ok(registry.find("/cls"));
  });

  test("allModularCommands registers all submodules without duplicates", () => {
    const registry = new CommandRegistry();
    for (const cmd of allModularCommands) {
      registry.registerCommand(cmd);
    }

    assert.ok(registry.find("/quit"));
    assert.ok(registry.find("/exit"));
    assert.ok(registry.find("/q"));
    assert.ok(registry.find("/clear"));
    assert.ok(registry.find("/verbose"));
    assert.ok(registry.find("/health"));
    assert.ok(registry.find("/tools"));
    assert.ok(registry.find("/mcp"));
    assert.ok(registry.find("/skills"));
    assert.ok(registry.find("/plugins"));
    assert.ok(registry.find("/think"));
    assert.ok(registry.find("/abort"));
    assert.ok(registry.find("/debug"));
    assert.ok(registry.find("/tokens"));
    assert.ok(registry.find("/rate"));
    assert.ok(registry.find("/cost"));
    assert.ok(registry.find("/compact"));
    assert.ok(registry.find("/session"));
    assert.ok(registry.find("/status"));
    assert.ok(registry.find("/export"));
    assert.ok(registry.find("/search"));
    assert.ok(registry.find("/team"));
    assert.ok(registry.find("/teams"));
    assert.ok(registry.find("/projects"));
    assert.ok(registry.find("/project"));
    assert.ok(registry.find("/home"));
    assert.ok(registry.find("/back"));
  });

  test("verboseCommand updates global log level", () => {
    let prompted = false;
    const ctx = createMockContext({
      rl: { prompt: () => (prompted = true) } as any,
    });

    verboseCommand.execute("on", ctx);
    assert.equal((globalThis as any).__kervan_log_level, "verbose");
    assert.equal(prompted, true);

    verboseCommand.execute("off", ctx);
    assert.equal((globalThis as any).__kervan_log_level, "quiet");
  });

  test("debugCommand toggles debugMode flag", () => {
    let prompted = false;
    const ctx = createMockContext({
      rl: { prompt: () => (prompted = true) } as any,
      debugMode: false,
    });

    debugCommand.execute("", ctx);
    assert.equal(ctx.debugMode, true);
    assert.equal(prompted, true);

    debugCommand.execute("", ctx);
    assert.equal(ctx.debugMode, false);
  });

  test("debugCommand re-arms first-query instrumentation when turning on", () => {
    let rearmCount = 0;
    const ctx = createMockContext({
      debugMode: false,
      resetDebugState: () => {
        rearmCount++;
      },
    });

    debugCommand.execute("", ctx);
    assert.equal(ctx.debugMode, true);
    assert.equal(rearmCount, 1, "turning debug on must re-arm instrumentation");

    debugCommand.execute("", ctx);
    assert.equal(ctx.debugMode, false);
    assert.equal(rearmCount, 1, "turning debug off must not re-arm");
  });

  test("thinkCommand honors the launch-flag thinking budget from context", async () => {
    let requestedSettings: any;
    const handleUpdateSettings = async (method: string, params: any) => {
      if (method === "updateSettings") requestedSettings = params.settings;
      return {};
    };
    const ctx = createMockContext({
      thinkingEnabled: false,
      thinkingBudget: 30000,
      client: {
        request: handleUpdateSettings,
        call: async (method: string, params: any) =>
          handleUpdateSettings(method, params),
      } as any,
      rl: { prompt: () => {} } as any,
    });

    await thinkCommand.execute("", ctx);
    assert.deepEqual(requestedSettings, {
      thinking: { mode: "enabled", budget_tokens: 30000 },
    });
  });

  test("backCommand without a previous project refuses without calling the daemon", async () => {
    // Depends on project.ts's module-scope lastProjectTarget being null:
    // no earlier test in this file may execute /projects new|focus.
    let daemonCalled = false;
    const ctx = createMockContext({
      client: {
        request: async () => ({}),
        call: async () => {
          daemonCalled = true;
          return {};
        },
        disconnect: async () => {},
      } as any,
      rl: { prompt: () => {} } as any,
    });

    await backCommand.execute("", ctx);
    assert.equal(daemonCalled, false);
  });

  test("homeCommand switches to the home session via projectsSwitch", async () => {
    let switchTarget: string | undefined;
    const ctx = createMockContext({
      client: {
        request: async () => ({}),
        call: async (_method: string, params: any) => {
          switchTarget = params?.id_prefix;
          return { message_count: 3 };
        },
        disconnect: async () => {},
      } as any,
      rl: { prompt: () => {} } as any,
    });

    await homeCommand.execute("", ctx);
    assert.equal(switchTarget, "home");
  });

  test("abortCommand stops spinner and requests abort on control channel", async () => {
    let spinnerStopped = false;
    let abortRequested = false;
    let prompted = false;

    const ctx = createMockContext({
      stopSpinner: () => (spinnerStopped = true),
      control: {
        request: async (method: string) => {
          if (method === "abort") abortRequested = true;
          return {};
        },
        call: async (method: string) => {
          if (method === "abort") abortRequested = true;
          return { aborted: true };
        },
      } as any,
      rl: { prompt: () => (prompted = true) } as any,
      isStreaming: true,
      currentText: "generating...",
    });

    await abortCommand.execute("", ctx);
    assert.equal(spinnerStopped, true);
    assert.equal(abortRequested, true);
    assert.equal(ctx.isStreaming, false);
    assert.equal(ctx.currentText, "");
    assert.equal(prompted, true);
  });

  test("thinkCommand updates daemon settings", async () => {
    let requestedSettings: any = null;
    let prompted = false;

    const handleUpdateSettings = async (method: string, params: any) => {
      if (method === "updateSettings") requestedSettings = params.settings;
      return {};
    };

    const ctx = createMockContext({
      thinkingEnabled: false,
      client: {
        request: handleUpdateSettings,
        call: async (method: string, params: any) =>
          handleUpdateSettings(method, params),
      } as any,
      rl: { prompt: () => (prompted = true) } as any,
    });

    await thinkCommand.execute("", ctx);
    assert.equal(ctx.thinkingEnabled, true);
    assert.deepEqual(requestedSettings, {
      thinking: { mode: "enabled", budget_tokens: 10000 },
    });
    assert.equal(prompted, true);
  });

  test("toolsCommand queries listTools and prompts", async () => {
    let queried = false;
    let prompted = false;

    const handleListTools = async (method: string) => {
      if (method === "listTools") {
        queried = true;
        return {
          tools: [
            {
              name: "bash",
              description: "Execute bash",
              type: "builtin",
            },
          ],
          count: 1,
        };
      }
      return {};
    };

    const ctx = createMockContext({
      client: {
        request: handleListTools,
        call: async (method: string) => handleListTools(method),
      } as any,
      rl: { prompt: () => (prompted = true) } as any,
    });

    await toolsCommand.execute("", ctx);
    assert.equal(queried, true);
    assert.equal(prompted, true);
  });

  test("teamCommand queries team.list and prompts", async () => {
    let queried = false;
    let prompted = false;

    const handleTeamList = async (method: string) => {
      if (method === "teamList") {
        queried = true;
        return {
          teams: [
            {
              team_id: "team_1",
              name: "Review Team",
              status: "running",
              agent_count: 2,
            },
          ],
        };
      }
      return {};
    };

    const ctx = createMockContext({
      client: {
        request: handleTeamList,
        call: async (method: string) => handleTeamList(method),
      } as any,
      rl: { prompt: () => (prompted = true) } as any,
    });

    await teamCommand.execute("list", ctx);
    assert.equal(queried, true);
    assert.equal(prompted, true);
  });

  test("state proxies correctly mutate outer scope variables", () => {
    let outerThinking = false;
    let outerDebug = false;

    const ctx = createMockContext();
    Object.defineProperty(ctx, "thinkingEnabled", {
      get: () => outerThinking,
      set: (v) => {
        outerThinking = !!v;
      },
    });
    Object.defineProperty(ctx, "debugMode", {
      get: () => outerDebug,
      set: (v) => {
        outerDebug = !!v;
      },
    });

    debugCommand.execute("", ctx);
    assert.equal(outerDebug, true);

    debugCommand.execute("", ctx);
    assert.equal(outerDebug, false);
  });

  test("meshCommand queries meshStatus and prompts", async () => {
    let queried = false;
    let prompted = false;

    const handleMeshStatus = async (method: string) => {
      if (method === "meshStatus") {
        queried = true;
        return {
          enabled: true,
          node_id: "node_1",
          node_urn: "urn:kervan:node:1",
          alias: "local-node",
          bind_addr: "127.0.0.1",
          listen_port: 7100,
          active_peer_count: 0,
          pending_consent_count: 0,
          pinned_peer_count: 0,
        };
      }
      return {};
    };

    const ctx = createMockContext({
      client: {
        request: handleMeshStatus,
        call: async (method: string) => handleMeshStatus(method),
      } as any,
      rl: { prompt: () => (prompted = true) } as any,
    });

    await meshCommand.execute("status", ctx);
    assert.equal(queried, true);
    assert.equal(prompted, true);
  });

  test("meshCommand executes pair with direct endpoint", async () => {
    let pairedEndpoint = "";
    let prompted = false;

    const handleMeshPair = async (method: string, params: any) => {
      if (method === "meshPair") {
        pairedEndpoint = params.endpoint;
        return {
          status: "established",
          peer: {
            alias: "remote-1",
            node_urn: "urn:kervan:node:r1",
            node_id: "r1",
            trust_tier: "worker",
          },
        };
      }
      return {};
    };

    const ctx = createMockContext({
      client: {
        request: handleMeshPair,
        call: async (method: string, params: any) =>
          handleMeshPair(method, params),
      } as any,
      rl: { prompt: () => (prompted = true) } as any,
    });

    await meshCommand.execute("pair 192.168.1.100:7100", ctx);
    assert.equal(pairedEndpoint, "192.168.1.100:7100");
    assert.equal(prompted, true);
  });

  test("meshCommand executes pair with alias resolved via scan", async () => {
    let pairedEndpoint = "";
    let prompted = false;

    const handleRpc = async (method: string, params: any) => {
      if (method === "meshScan") {
        return {
          discovered: [
            {
              alias: "desktop-node",
              node_id: "desktop_id",
              node_urn: "urn:kervan:node:desktop",
              endpoint: "192.168.1.55:7100",
            },
          ],
        };
      }
      if (method === "meshPair") {
        pairedEndpoint = params.endpoint;
        return {
          status: "pending_consent",
          candidate_peer: {
            alias: "desktop-node",
            node_urn: "urn:kervan:node:desktop",
            node_id: "desktop_id",
          },
          sas_code: "987654",
        };
      }
      return {};
    };

    const ctx = createMockContext({
      client: {
        request: handleRpc,
        call: async (method: string, params: any) => handleRpc(method, params),
      } as any,
      rl: { prompt: () => (prompted = true) } as any,
    });

    await meshCommand.execute("pair desktop-node", ctx);
    assert.equal(pairedEndpoint, "192.168.1.55:7100");
    assert.equal(prompted, true);
  });

  test("cronCommand add sends cronAdd with parsed name, schedule, prompt", async () => {
    let prompted = false;
    const requests: Array<{ method: string; params: any }> = [];
    const ctx = createMockContext({
      client: {
        request: async (method: string, params: any) => {
          requests.push({ method, params });
          return { job: { id: "job1", name: "nightly", schedule: "every 1h" } };
        },
        call: async () => ({}),
        disconnect: async () => {},
      } as any,
      rl: { prompt: () => (prompted = true) } as any,
    });

    await cronCommand.execute('add "nightly" "every 1h" run the backups', ctx);
    assert.equal(requests.length, 1);
    assert.equal(requests[0].method, "cronAdd");
    assert.deepEqual(requests[0].params, {
      name: "nightly",
      schedule: "every 1h",
      prompt: "run the backups",
    });
    assert.equal(prompted, true);
  });

  test("cronCommand add with malformed input refuses without calling the daemon", async () => {
    let prompted = false;
    let daemonCalled = false;
    const ctx = createMockContext({
      client: {
        request: async () => {
          daemonCalled = true;
          return {};
        },
        call: async () => {
          daemonCalled = true;
          return {};
        },
        disconnect: async () => {},
      } as any,
      rl: { prompt: () => (prompted = true) } as any,
    });

    await cronCommand.execute('add "no-schedule-slot', ctx);
    assert.equal(daemonCalled, false);
    assert.equal(prompted, true);
  });

  test("cronCommand list queries cronList", async () => {
    let queried = false;
    let prompted = false;
    const ctx = createMockContext({
      client: {
        request: async (method: string) => {
          if (method === "cronList") queried = true;
          return { jobs: [], count: 0 };
        },
        call: async () => ({}),
        disconnect: async () => {},
      } as any,
      rl: { prompt: () => (prompted = true) } as any,
    });

    await cronCommand.execute("list", ctx);
    assert.equal(queried, true);
    assert.equal(prompted, true);
  });

  test("cronCommand remove sends cronRemove with the job id", async () => {
    let prompted = false;
    let receivedMethod = "";
    let receivedParams: any;
    const ctx = createMockContext({
      client: {
        request: async (method: string, params: any) => {
          receivedMethod = method;
          receivedParams = params;
          return { removed: true };
        },
        call: async () => ({}),
        disconnect: async () => {},
      } as any,
      rl: { prompt: () => (prompted = true) } as any,
    });

    await cronCommand.execute("remove job9", ctx);
    assert.equal(receivedMethod, "cronRemove");
    assert.deepEqual(receivedParams, { id: "job9" });
    assert.equal(prompted, true);
  });

  test("cronCommand toggle sends cronToggle with the job id", async () => {
    let prompted = false;
    let receivedMethod = "";
    let receivedParams: any;
    const ctx = createMockContext({
      client: {
        request: async (method: string, params: any) => {
          receivedMethod = method;
          receivedParams = params;
          return { enabled: false };
        },
        call: async () => ({}),
        disconnect: async () => {},
      } as any,
      rl: { prompt: () => (prompted = true) } as any,
    });

    await cronCommand.execute("toggle job2", ctx);
    assert.equal(receivedMethod, "cronToggle");
    assert.deepEqual(receivedParams, { id: "job2" });
    assert.equal(prompted, true);
  });

  test("wakeCommand add sends wakeAdd with parsed name, pattern, prompt", async () => {
    let prompted = false;
    const requests: Array<{ method: string; params: any }> = [];
    const ctx = createMockContext({
      client: {
        request: async (method: string, params: any) => {
          requests.push({ method, params });
          return {
            subscription: {
              id: "sub1",
              name: "deploy",
              event_pattern: "task.completed",
            },
          };
        },
        call: async () => ({}),
        disconnect: async () => {},
      } as any,
      rl: { prompt: () => (prompted = true) } as any,
    });

    await wakeCommand.execute(
      'add "deploy" "task.completed" notify the channel',
      ctx,
    );
    assert.equal(requests.length, 1);
    assert.equal(requests[0].method, "wakeAdd");
    assert.deepEqual(requests[0].params, {
      name: "deploy",
      event_pattern: "task.completed",
      prompt: "notify the channel",
    });
    assert.equal(prompted, true);
  });

  test("wakeCommand list queries wakeList", async () => {
    let queried = false;
    let prompted = false;
    const ctx = createMockContext({
      client: {
        request: async (method: string) => {
          if (method === "wakeList") queried = true;
          return { subscriptions: [], count: 0 };
        },
        call: async () => ({}),
        disconnect: async () => {},
      } as any,
      rl: { prompt: () => (prompted = true) } as any,
    });

    await wakeCommand.execute("list", ctx);
    assert.equal(queried, true);
    assert.equal(prompted, true);
  });

  test("wakeCommand history queries wakeStatus", async () => {
    let queried = false;
    let prompted = false;
    const ctx = createMockContext({
      client: {
        request: async (method: string) => {
          if (method === "wakeStatus") queried = true;
          return { history: [], fired_total: 0, skipped_total: 0 };
        },
        call: async () => ({}),
        disconnect: async () => {},
      } as any,
      rl: { prompt: () => (prompted = true) } as any,
    });

    await wakeCommand.execute("history", ctx);
    assert.equal(queried, true);
    assert.equal(prompted, true);
  });

  test("wakeCommand remove sends wakeRemove with the subscription id", async () => {
    let prompted = false;
    let receivedMethod = "";
    let receivedParams: any;
    const ctx = createMockContext({
      client: {
        request: async (method: string, params: any) => {
          receivedMethod = method;
          receivedParams = params;
          return { removed: true };
        },
        call: async () => ({}),
        disconnect: async () => {},
      } as any,
      rl: { prompt: () => (prompted = true) } as any,
    });

    await wakeCommand.execute("remove sub7", ctx);
    assert.equal(receivedMethod, "wakeRemove");
    assert.deepEqual(receivedParams, { id: "sub7" });
    assert.equal(prompted, true);
  });

  test("wakeCommand toggle sends wakeToggle with the subscription id", async () => {
    let prompted = false;
    let receivedMethod = "";
    let receivedParams: any;
    const ctx = createMockContext({
      client: {
        request: async (method: string, params: any) => {
          receivedMethod = method;
          receivedParams = params;
          return { enabled: true };
        },
        call: async () => ({}),
        disconnect: async () => {},
      } as any,
      rl: { prompt: () => (prompted = true) } as any,
    });

    await wakeCommand.execute("toggle sub3", ctx);
    assert.equal(receivedMethod, "wakeToggle");
    assert.deepEqual(receivedParams, { id: "sub3" });
    assert.equal(prompted, true);
  });

  test("wakeCommand remove without an id refuses without calling the daemon", async () => {
    let prompted = false;
    let daemonCalled = false;
    const ctx = createMockContext({
      client: {
        request: async () => {
          daemonCalled = true;
          return {};
        },
        call: async () => {
          daemonCalled = true;
          return {};
        },
        disconnect: async () => {},
      } as any,
      rl: { prompt: () => (prompted = true) } as any,
    });

    await wakeCommand.execute("remove", ctx);
    assert.equal(daemonCalled, false);
    assert.equal(prompted, true);
  });

  // ── /memory ──
  test("memoryCommand list queries memoryList", async () => {
    let prompted = false;
    const requests: string[] = [];
    const ctx = createMockContext({
      client: {
        request: async (method: string) => {
          requests.push(method);
          return { memories: [], count: 0 };
        },
        call: async () => ({}),
        disconnect: async () => {},
      } as any,
      rl: { prompt: () => (prompted = true) } as any,
    });

    await memoryCommand.execute("list", ctx);
    assert.deepEqual(requests, ["memoryList"]);
    assert.equal(prompted, true);
  });

  test("memoryCommand add defaults to fact category without a prefix", async () => {
    let prompted = false;
    const requests: Array<{ method: string; params: any }> = [];
    const ctx = createMockContext({
      client: {
        request: async (method: string, params: any) => {
          requests.push({ method, params });
          return { memory: { id: "m1", content: "likes tea" } };
        },
        call: async () => ({}),
        disconnect: async () => {},
      } as any,
      rl: { prompt: () => (prompted = true) } as any,
    });

    await memoryCommand.execute("add likes tea", ctx);
    assert.equal(requests.length, 1);
    assert.equal(requests[0].method, "memoryAdd");
    assert.deepEqual(requests[0].params, {
      content: "likes tea",
      category: "fact",
    });
    assert.equal(prompted, true);
  });

  test("memoryCommand add parses an explicit category prefix", async () => {
    const requests: Array<{ method: string; params: any }> = [];
    const ctx = createMockContext({
      client: {
        request: async (method: string, params: any) => {
          requests.push({ method, params });
          return { memory: { id: "m2", content: "dark mode" } };
        },
        call: async () => ({}),
        disconnect: async () => {},
      } as any,
      rl: { prompt: () => {} } as any,
    });

    await memoryCommand.execute("add preference dark mode", ctx);
    assert.deepEqual(requests[0].params, {
      content: "dark mode",
      category: "preference",
    });
  });

  test("memoryCommand add without content refuses without calling the daemon", async () => {
    let prompted = false;
    let daemonCalled = false;
    const ctx = createMockContext({
      client: {
        request: async () => {
          daemonCalled = true;
          return {};
        },
        call: async () => {
          daemonCalled = true;
          return {};
        },
        disconnect: async () => {},
      } as any,
      rl: { prompt: () => (prompted = true) } as any,
    });

    await memoryCommand.execute("add", ctx);
    assert.equal(daemonCalled, false);
    assert.equal(prompted, true);
  });

  test("memoryCommand delete sends memoryDelete with the id", async () => {
    let prompted = false;
    const requests: Array<{ method: string; params: any }> = [];
    const ctx = createMockContext({
      client: {
        request: async (method: string, params: any) => {
          requests.push({ method, params });
          return { deleted: true };
        },
        call: async () => ({}),
        disconnect: async () => {},
      } as any,
      rl: { prompt: () => (prompted = true) } as any,
    });

    await memoryCommand.execute("delete m1", ctx);
    assert.equal(requests[0].method, "memoryDelete");
    assert.deepEqual(requests[0].params, { id: "m1" });
    assert.equal(prompted, true);
  });

  test("memoryCommand delete without an id refuses without calling the daemon", async () => {
    let prompted = false;
    let daemonCalled = false;
    const ctx = createMockContext({
      client: {
        request: async () => {
          daemonCalled = true;
          return {};
        },
        call: async () => {
          daemonCalled = true;
          return {};
        },
        disconnect: async () => {},
      } as any,
      rl: { prompt: () => (prompted = true) } as any,
    });

    await memoryCommand.execute("delete", ctx);
    assert.equal(daemonCalled, false);
    assert.equal(prompted, true);
  });

  test("memoryCommand clear queries memoryClear", async () => {
    let prompted = false;
    const requests: string[] = [];
    const ctx = createMockContext({
      client: {
        request: async (method: string) => {
          requests.push(method);
          return { cleared: 3 };
        },
        call: async () => ({}),
        disconnect: async () => {},
      } as any,
      rl: { prompt: () => (prompted = true) } as any,
    });

    await memoryCommand.execute("clear", ctx);
    assert.deepEqual(requests, ["memoryClear"]);
    assert.equal(prompted, true);
  });

  test("memoryCommand stats queries memoryStats", async () => {
    let prompted = false;
    const requests: string[] = [];
    const ctx = createMockContext({
      client: {
        request: async (method: string) => {
          requests.push(method);
          return { total: 2 };
        },
        call: async () => ({}),
        disconnect: async () => {},
      } as any,
      rl: { prompt: () => (prompted = true) } as any,
    });

    await memoryCommand.execute("stats", ctx);
    assert.deepEqual(requests, ["memoryStats"]);
    assert.equal(prompted, true);
  });

  test("memoryCommand archive sends memoryArchive with the id", async () => {
    let prompted = false;
    const requests: Array<{ method: string; params: any }> = [];
    const ctx = createMockContext({
      client: {
        request: async (method: string, params: any) => {
          requests.push({ method, params });
          return { archived: { id: "m1", content: "likes tea" } };
        },
        call: async () => ({}),
        disconnect: async () => {},
      } as any,
      rl: { prompt: () => (prompted = true) } as any,
    });

    await memoryCommand.execute("archive m1", ctx);
    assert.equal(requests[0].method, "memoryArchive");
    assert.deepEqual(requests[0].params, { id: "m1" });
    assert.equal(prompted, true);
  });

  test("memoryCommand archive without an id refuses without calling the daemon", async () => {
    let prompted = false;
    let daemonCalled = false;
    const ctx = createMockContext({
      client: {
        request: async () => {
          daemonCalled = true;
          return {};
        },
        call: async () => {
          daemonCalled = true;
          return {};
        },
        disconnect: async () => {},
      } as any,
      rl: { prompt: () => (prompted = true) } as any,
    });

    await memoryCommand.execute("archive", ctx);
    assert.equal(daemonCalled, false);
    assert.equal(prompted, true);
  });

  test("memoryCommand restore sends memoryRestore with the id", async () => {
    let prompted = false;
    const requests: Array<{ method: string; params: any }> = [];
    const ctx = createMockContext({
      client: {
        request: async (method: string, params: any) => {
          requests.push({ method, params });
          return { restored: { id: "m1", content: "likes tea" } };
        },
        call: async () => ({}),
        disconnect: async () => {},
      } as any,
      rl: { prompt: () => (prompted = true) } as any,
    });

    await memoryCommand.execute("restore m1", ctx);
    assert.equal(requests[0].method, "memoryRestore");
    assert.deepEqual(requests[0].params, { id: "m1" });
    assert.equal(prompted, true);
  });

  test("memoryCommand restore without an id refuses without calling the daemon", async () => {
    let prompted = false;
    let daemonCalled = false;
    const ctx = createMockContext({
      client: {
        request: async () => {
          daemonCalled = true;
          return {};
        },
        call: async () => {
          daemonCalled = true;
          return {};
        },
        disconnect: async () => {},
      } as any,
      rl: { prompt: () => (prompted = true) } as any,
    });

    await memoryCommand.execute("restore", ctx);
    assert.equal(daemonCalled, false);
    assert.equal(prompted, true);
  });

  test("memoryCommand archives queries memoryArchiveList", async () => {
    let prompted = false;
    const requests: string[] = [];
    const ctx = createMockContext({
      client: {
        request: async (method: string) => {
          requests.push(method);
          return { archived: [], count: 0 };
        },
        call: async () => ({}),
        disconnect: async () => {},
      } as any,
      rl: { prompt: () => (prompted = true) } as any,
    });

    await memoryCommand.execute("archives", ctx);
    assert.deepEqual(requests, ["memoryArchiveList"]);
    assert.equal(prompted, true);
  });

  test("memoryCommand cleanup queries memoryCleanup", async () => {
    let prompted = false;
    const requests: string[] = [];
    const ctx = createMockContext({
      client: {
        request: async (method: string) => {
          requests.push(method);
          return { archived_count: 1, deleted_count: 2, duration_ms: 5 };
        },
        call: async () => ({}),
        disconnect: async () => {},
      } as any,
      rl: { prompt: () => (prompted = true) } as any,
    });

    await memoryCommand.execute("cleanup", ctx);
    assert.deepEqual(requests, ["memoryCleanup"]);
    assert.equal(prompted, true);
  });
});
