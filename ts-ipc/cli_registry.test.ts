import assert from "node:assert/strict";
import { describe, mock, test } from "node:test";
import {
  abortCommand,
  allModularCommands,
  backCommand,
  clearCommand,
  CommandRegistry,
  debugCommand,
  homeCommand,
  meshCommand,
  teamCommand,
  thinkCommand,
  toolsCommand,
  verboseCommand,
} from "./cli/index.js";
import { renderTeamResults } from "./cli/commands/teamResults.js";
import type { TeamResultsResult } from "./protocol/payloads.js";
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

  test("teamCommand results dispatches teamResults and renders per-agent outcomes", async () => {
    let queriedMethod = "";
    let queriedParams: unknown = null;
    let prompted = false;

    const payload = {
      team_id: "team-7f1c",
      status: "completed",
      results: { agent_a: "All checks passed." },
      agents: [
        {
          id: "agent_a",
          status: "completed",
          result: "All checks passed.",
          error: null,
          tokens_used: 1200,
          cost_usd: 0.0123,
        },
        {
          id: "agent_b",
          status: "completed",
          result: null,
          error: null,
          tokens_used: 90,
          cost_usd: 0.0009,
        },
        {
          id: "agent_c",
          status: "failed",
          result: null,
          error: "boom",
          tokens_used: 300,
          cost_usd: 0.003,
        },
        {
          id: "agent_d",
          status: "skipped",
          result: null,
          error: null,
          tokens_used: 0,
          cost_usd: 0,
        },
        {
          id: "agent_e",
          status: "failed",
          result: null,
          error: null,
          tokens_used: 0,
          cost_usd: 0,
        },
      ],
      total_tokens: 1590,
      total_cost_usd: 0.0162,
    };

    // Pure renderer layer: assert the actual output lines (fragments must not
    // cross ANSI color boundaries so they hold with and without colors).
    const lines = renderTeamResults(payload);
    assert.ok(
      lines.some(
        (l) =>
          l.includes("Team Results") &&
          l.includes("team-7f1c") &&
          l.includes("completed"),
      ),
      "header names the team and its status",
    );
    assert.ok(
      lines.includes("    All checks passed."),
      "completed agent prints its result text",
    );
    assert.ok(
      lines.some((l) => l.includes("(no result text)")),
      "completed agent without result text gets a placeholder",
    );
    assert.ok(
      lines.some((l) => l.includes("boom")),
      "failed agent prints its error text",
    );
    assert.ok(
      lines.some((l) => l.includes("(no error text)")),
      "failed agent without error text gets a placeholder",
    );
    assert.ok(
      lines.some((l) => l.includes("agent_d") && l.includes("skipped")),
      "skipped agent shows its status",
    );
    assert.ok(
      lines.some((l) =>
        l.includes(
          `${(1200).toLocaleString()} tokens · $${(0.0123).toFixed(4)}`,
        ),
      ),
      "per-agent tokens and cost meta line",
    );
    assert.ok(
      lines.some((l) =>
        l.includes(
          `${(1590).toLocaleString()} tokens · $${(0.0162).toFixed(4)}`,
        ),
      ),
      "totals footer with tokens and cost",
    );

    // Command layer: dispatches the RPC and prints the rendered lines.
    const logs: string[] = [];
    const logMock = mock.method(console, "log", (...args: unknown[]) => {
      logs.push(args.map(String).join(" "));
    });
    const handleRpc = async (method: string, params: any) => {
      if (method === "teamResults") {
        queriedMethod = method;
        queriedParams = params;
        return payload;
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

    try {
      await teamCommand.execute("results team-7f1c", ctx);
    } finally {
      logMock.mock.restore();
    }
    const printed = logs.join("\n");
    assert.equal(queriedMethod, "teamResults");
    assert.deepEqual(queriedParams, { team_id: "team-7f1c" });
    assert.ok(printed.includes("team-7f1c"), "header is printed");
    assert.ok(
      printed.includes("All checks passed."),
      "rendered lines are printed by the command",
    );
    assert.equal(prompted, true);
  });

  test("teamCommand results renders an in-flight team without completed results yet", async () => {
    let queriedMethod = "";
    let prompted = false;

    const payload = {
      team_id: "team-live",
      status: "running",
      results: {},
      agents: [
        {
          id: "agent_a",
          status: "running",
          result: null,
          error: null,
          tokens_used: 42,
          cost_usd: 0.001,
        },
      ],
      total_tokens: 42,
      total_cost_usd: 0.001,
    };

    // Pure renderer layer: an in-flight team with no completed results still
    // points at /team status for progress.
    assert.ok(
      renderTeamResults(payload).some((l) =>
        l.includes(
          "No completed agent results yet — /team status team-live for progress",
        ),
      ),
      "empty results note points at /team status",
    );

    const handleRpc = async (method: string) => {
      queriedMethod = method;
      return payload;
    };

    const ctx = createMockContext({
      client: {
        request: handleRpc,
        call: async (method: string) => handleRpc(method),
      } as any,
      rl: { prompt: () => (prompted = true) } as any,
    });

    const logs: string[] = [];
    const logMock = mock.method(console, "log", (...args: unknown[]) => {
      logs.push(args.map(String).join(" "));
    });
    try {
      await teamCommand.execute("results team-live", ctx);
    } finally {
      logMock.mock.restore();
    }

    assert.equal(queriedMethod, "teamResults");
    assert.ok(
      logs.join("\n").includes("No completed agent results yet"),
      "empty results note is printed",
    );
    assert.equal(prompted, true);
  });

  test("teamCommand results for a finished team with no results drops the progress pointer", () => {
    // Regression (review P3-2): the "yet — /team status <id> for progress"
    // hint is only meaningful while the team can still produce results.
    const finished: TeamResultsResult = {
      team_id: "team-dead",
      status: "failed",
      results: {},
      agents: [],
      total_tokens: 0,
      total_cost_usd: 0,
    };

    const lines = renderTeamResults(finished);
    assert.ok(
      lines.some((l) => l.includes("No completed agent results.")),
      "finished teams get a plain empty-results note",
    );
    assert.ok(
      lines.every((l) => !l.includes("/team status")),
      "no progress pointer for teams that will not advance",
    );
  });

  test("teamCommand results without an id prints usage and never calls the daemon", async () => {
    let daemonCalled = false;
    let prompted = false;

    const ctx = createMockContext({
      client: {
        request: async () => ({}),
        call: async () => {
          daemonCalled = true;
          return {};
        },
        disconnect: async () => {},
      } as any,
      rl: { prompt: () => (prompted = true) } as any,
    });

    await teamCommand.execute("results", ctx);
    assert.equal(daemonCalled, false);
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
});
