import assert from "node:assert/strict";
import * as os from "node:os";
import { describe, mock, test } from "node:test";
import { stripVTControlCharacters } from "node:util";
import { getCliLogLevel } from "./logger.js";
import {
  abortCommand,
  allModularCommands,
  backCommand,
  CommandRegistry,
  cronCommand,
  debugCommand,
  docCommands,
  historyCommands,
  gitCommand,
  homeCommand,
  memoryCommand,
  meshCommand,
  modelCommand,
  permissionCommand,
  permissionsCommand,
  specCommand,
  taskCommand,
  telemetryCommand,
  teamCommand,
  telegramCommands,
  templateCommand,
  thinkCommand,
  toolsCommand,
  verboseCommand,
  wakeCommand,
} from "./cli/index.js";
import { buildCommandTable } from "./cli/commandTable.js";
import { renderTeamResults } from "./cli/commands/teamResults.js";
import type { TeamResultsResult } from "./protocol/payloads.js";
import type { CliContext, CommandEntry } from "./cli/types.js";

function createMockContext(overrides: Partial<CliContext> = {}): CliContext {
  const defaultReq = async () => ({});
  return {
    client: {
      connected: true,
      request: defaultReq,
      call: async (_method: string, ..._args: any[]) => defaultReq(),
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
    stageAttachment: () => {},
    printPrompt: () => {},

    ...overrides,
  };
}

describe("CommandRegistry", () => {
  test("registers command and finds by primary name or alias", () => {
    const registry = new CommandRegistry();
    const entry: CommandEntry = {
      names: ["/quit", "/exit", "/q"],
      section: "Session & Info",
      help: "Disconnect",
      handler: async (_args: string) => {},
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
    assert.equal(getCliLogLevel(), "verbose");
    assert.equal(prompted, true);

    verboseCommand.execute("off", ctx);
    assert.equal(getCliLogLevel(), "quiet");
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
    let turnReset = false;

    const ctx = createMockContext({
      stopSpinner: () => (spinnerStopped = true),
      resetTurnState: () => (turnReset = true),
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
    // The /abort path must synchronously clear the turn lifecycle via
    // the seam, not just the proxy fields (#1508).
    assert.equal(turnReset, true);
    assert.equal(ctx.isStreaming, false);
    assert.equal(ctx.currentText, "");
    assert.equal(prompted, true);
  });

  test("/abort after resetTurnState renders a late tool_result unprefixed (#1508)", async () => {
    const { createStreamView } = await import("./cli/streamView.js");
    const { getCliLogLevel, setCliLogLevel } = await import("./logger.js");
    const prevLevel = getCliLogLevel();
    setCliLogLevel("verbose");
    try {
      const parts: string[] = [];
      const view = createStreamView({
        sink: {
          write: (s) => parts.push(s),
          log: (s = "") => parts.push(s + "\n"),
        },
        onPermissionRequest: () => {},
        reprompt: () => {},
        spinner: { start: () => {}, stop: () => {}, setMessage: () => {} },
      });
      view.beginTurn();
      view.handleEvent({
        type: "turn_start",
        turn_id: 1,
        parent_turn_id: null,
        agent_label: null,
      });
      view.handleEvent({
        type: "tool_use",
        tool_name: "Bash",
        input: { command: "ls" },
        tool_use_id: "t1",
      });

      // /abort: the command drives the seam wired to the stream view.
      const ctx = createMockContext({
        resetTurnState: () => view.resetTurnState(),
        stopSpinner: () => {},
        rl: { prompt: () => {} } as any,
      });
      // Accessors mirror the real CLI proxy getters/setters.
      Object.defineProperties(ctx, {
        isStreaming: {
          get: () => view.isStreaming,
          set: (v: boolean) => (view.isStreaming = v),
          configurable: true,
        },
        currentText: {
          get: () => view.currentText,
          set: (v: string) => (view.currentText = v),
          configurable: true,
        },
        toolCount: {
          get: () => view.toolCount,
          set: (v: number) => (view.toolCount = v),
          configurable: true,
        },
        queryStartTime: {
          get: () => view.queryStartTime,
          set: (v: number) => (view.queryStartTime = v),
          configurable: true,
        },
      });
      await abortCommand.execute("", ctx);

      const before = parts.join("");
      view.handleEvent({
        type: "tool_result",
        tool_use_id: "t1",
        output: "STALE SHELL OUTPUT",
        is_error: false,
      });
      const staleLine = parts.join("").slice(before.length);
      assert.match(staleLine, /STALE SHELL OUTPUT/);
      assert.doesNotMatch(
        staleLine,
        /│ [^\n]*STALE SHELL OUTPUT/,
        "/abort must clear the turn stack before the late result renders",
      );
    } finally {
      setCliLogLevel(prevLevel);
    }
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

  test("memoryCommand reload queries memoryReload and prints per-store summary", async () => {
    let prompted = false;
    const requests: string[] = [];
    const lines: string[] = [];
    const originalLog = console.log;
    console.log = (...args: unknown[]) => {
      lines.push(args.join(" "));
    };
    try {
      const ctx = createMockContext({
        client: {
          request: async (method: string) => {
            requests.push(method);
            return {
              success: false,
              stores: [
                {
                  path: "/tmp/memory.jsonl",
                  entries_loaded: 2,
                  degraded: true,
                  error: "read failed: EISDIR",
                },
              ],
            };
          },
          call: async () => ({}),
          disconnect: async () => {},
        } as any,
        rl: { prompt: () => (prompted = true) } as any,
      });
      await memoryCommand.execute("reload", ctx);
    } finally {
      console.log = originalLog;
    }
    assert.deepEqual(requests, ["memoryReload"]);
    assert.equal(prompted, true);
    assert.ok(
      lines.some(
        (l) => l.includes("/tmp/memory.jsonl") && l.includes("entries=2"),
      ),
      `expected per-store summary, got ${JSON.stringify(lines)}`,
    );
    assert.ok(
      lines.some((l) => l.includes("read failed: EISDIR")),
      `expected error reporting, got ${JSON.stringify(lines)}`,
    );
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

  test("memoryCommand proposals queries memoryProposals and prints pending records", async () => {
    let prompted = false;
    const requests: string[] = [];
    const logs: string[] = [];
    const origLog = console.log;
    console.log = (...args: unknown[]) => logs.push(args.join(" "));
    try {
      const ctx = createMockContext({
        client: {
          request: async (method: string) => {
            requests.push(method);
            return {
              count: 1,
              proposals: [
                {
                  proposal_id: "prop:abc",
                  kind: "merge",
                  entry_ids: ["d1", "d2"],
                  rationale: "same fact",
                  created_at: "2026-01-01T00:00:00Z",
                  status: "pending",
                },
              ],
            };
          },
          call: async () => ({}),
          disconnect: async () => {},
        } as any,
        rl: { prompt: () => (prompted = true) } as any,
      });
      await memoryCommand.execute("proposals", ctx);
    } finally {
      console.log = origLog;
    }
    assert.deepEqual(requests, ["memoryProposals"]);
    assert.equal(prompted, true);
    assert.ok(logs.some((l) => l.includes("prop:abc") && l.includes("merge")));
  });

  test("memoryCommand proposals --json prints raw JSON", async () => {
    const logs: string[] = [];
    const origLog = console.log;
    console.log = (...args: unknown[]) => logs.push(args.join(" "));
    try {
      const ctx = createMockContext({
        client: {
          request: async () => ({ count: 0, proposals: [] }),
          call: async () => ({}),
          disconnect: async () => {},
        } as any,
      });
      await memoryCommand.execute("proposals --json", ctx);
    } finally {
      console.log = origLog;
    }
    assert.ok(logs.some((l) => l.includes('"count": 0')));
  });

  test("memoryCommand approve sends memoryProposalsApprove with the id", async () => {
    const requests: Array<{ method: string; params: any }> = [];
    const ctx = createMockContext({
      client: {
        request: async (method: string, params: any) => {
          requests.push({ method, params });
          return { applied: true, proposal: { status: "approved" } };
        },
        call: async () => ({}),
        disconnect: async () => {},
      } as any,
    });

    await memoryCommand.execute("approve prop:abc", ctx);
    assert.deepEqual(requests, [
      { method: "memoryProposalsApprove", params: { id: "prop:abc" } },
    ]);
  });

  test("memoryCommand reject sends memoryProposalsReject with the id", async () => {
    const requests: Array<{ method: string; params: any }> = [];
    const ctx = createMockContext({
      client: {
        request: async (method: string, params: any) => {
          requests.push({ method, params });
          return { rejected: true, proposal: { status: "rejected" } };
        },
        call: async () => ({}),
        disconnect: async () => {},
      } as any,
    });

    await memoryCommand.execute("reject prop:abc", ctx);
    assert.deepEqual(requests, [
      { method: "memoryProposalsReject", params: { id: "prop:abc" } },
    ]);
  });

  // ── /task ──
  test("taskCommand run sends taskCreate with description and prompt", async () => {
    let prompted = false;
    const requests: Array<{ method: string; params: any }> = [];
    const ctx = createMockContext({
      client: {
        request: async (method: string, params: any) => {
          requests.push({ method, params });
          return { task_id: "t1" };
        },
        call: async () => ({}),
        disconnect: async () => {},
      } as any,
      rl: { prompt: () => (prompted = true) } as any,
    });

    await taskCommand.execute('run "refactor the parser"', ctx);
    assert.equal(requests.length, 1);
    assert.equal(requests[0].method, "taskCreate");
    assert.deepEqual(requests[0].params, {
      description: "refactor the parser",
      prompt: "refactor the parser",
    });
    assert.equal(prompted, true);
  });

  test("taskCommand run without a description refuses without calling the daemon", async () => {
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

    await taskCommand.execute("run", ctx);
    assert.equal(daemonCalled, false);
    assert.equal(prompted, true);
  });

  test("taskCommand list queries taskList", async () => {
    let prompted = false;
    const requests: string[] = [];
    const ctx = createMockContext({
      client: {
        request: async (method: string) => {
          requests.push(method);
          return { tasks: [], count: 0 };
        },
        call: async () => ({}),
        disconnect: async () => {},
      } as any,
      rl: { prompt: () => (prompted = true) } as any,
    });

    await taskCommand.execute("list", ctx);
    assert.deepEqual(requests, ["taskList"]);
    assert.equal(prompted, true);
  });

  test("taskCommand status sends taskStatus with the task id", async () => {
    let prompted = false;
    const requests: Array<{ method: string; params: any }> = [];
    const ctx = createMockContext({
      client: {
        request: async (method: string, params: any) => {
          requests.push({ method, params });
          return {
            id: "t1",
            description: "work",
            status: "Running",
            created_at: "2026-01-01",
            completed_at: null,
            result: null,
          };
        },
        call: async () => ({}),
        disconnect: async () => {},
      } as any,
      rl: { prompt: () => (prompted = true) } as any,
    });

    await taskCommand.execute("status t1", ctx);
    assert.equal(requests[0].method, "taskStatus");
    assert.deepEqual(requests[0].params, { task_id: "t1" });
    assert.equal(prompted, true);
  });

  test("taskCommand stop sends taskStop with the task id", async () => {
    let prompted = false;
    const requests: Array<{ method: string; params: any }> = [];
    const ctx = createMockContext({
      client: {
        request: async (method: string, params: any) => {
          requests.push({ method, params });
          return { stopped: true };
        },
        call: async () => ({}),
        disconnect: async () => {},
      } as any,
      rl: { prompt: () => (prompted = true) } as any,
    });

    await taskCommand.execute("stop t1", ctx);
    assert.equal(requests[0].method, "taskStop");
    assert.deepEqual(requests[0].params, { task_id: "t1" });
    assert.equal(prompted, true);
  });

  // ── /template ──
  test("templateCommand list queries templateList", async () => {
    let prompted = false;
    const requests: string[] = [];
    const ctx = createMockContext({
      client: {
        request: async (method: string) => {
          requests.push(method);
          return { templates: [], count: 0 };
        },
        call: async () => ({}),
        disconnect: async () => {},
      } as any,
      rl: { prompt: () => (prompted = true) } as any,
    });

    await templateCommand.execute("list", ctx);
    assert.deepEqual(requests, ["templateList"]);
    assert.equal(prompted, true);
  });

  test("templateCommand create sends templateCreate with parsed template json", async () => {
    let prompted = false;
    const requests: Array<{ method: string; params: any }> = [];
    const ctx = createMockContext({
      client: {
        request: async (method: string, params: any) => {
          requests.push({ method, params });
          return {};
        },
        call: async () => ({}),
        disconnect: async () => {},
      } as any,
      rl: { prompt: () => (prompted = true) } as any,
    });

    await templateCommand.execute(
      "create deploy on-save Deploy the service",
      ctx,
    );
    assert.equal(requests.length, 1);
    assert.equal(requests[0].method, "templateCreate");
    assert.deepEqual(JSON.parse(requests[0].params.json), {
      name: "deploy",
      trigger: "on-save",
      description: "Deploy the service",
      version: "1.0.0",
      workflow: [],
      variables: {},
    });
    assert.equal(prompted, true);
  });

  test("templateCommand create without name/trigger/description refuses without calling the daemon", async () => {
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

    await templateCommand.execute("create only-name", ctx);
    assert.equal(daemonCalled, false);
    assert.equal(prompted, true);
  });

  test("templateCommand delete sends templateDelete with the name", async () => {
    let prompted = false;
    const requests: Array<{ method: string; params: any }> = [];
    const ctx = createMockContext({
      client: {
        request: async (method: string, params: any) => {
          requests.push({ method, params });
          return {};
        },
        call: async () => ({}),
        disconnect: async () => {},
      } as any,
      rl: { prompt: () => (prompted = true) } as any,
    });

    await templateCommand.execute("delete deploy", ctx);
    assert.equal(requests[0].method, "templateDelete");
    assert.deepEqual(requests[0].params, { name: "deploy" });
    assert.equal(prompted, true);
  });

  test("templateCommand export sends templateExport with the name", async () => {
    let prompted = false;
    const requests: Array<{ method: string; params: any }> = [];
    const ctx = createMockContext({
      client: {
        request: async (method: string, params: any) => {
          requests.push({ method, params });
          return { name: "deploy", template: { steps: [] } };
        },
        call: async () => ({}),
        disconnect: async () => {},
      } as any,
      rl: { prompt: () => (prompted = true) } as any,
    });

    await templateCommand.execute("export deploy", ctx);
    assert.equal(requests[0].method, "templateExport");
    assert.deepEqual(requests[0].params, { name: "deploy" });
    assert.equal(prompted, true);
  });

  test("templateCommand import sends templateImport with the url", async () => {
    let prompted = false;
    const requests: Array<{ method: string; params: any }> = [];
    const ctx = createMockContext({
      client: {
        request: async (method: string, params: any) => {
          requests.push({ method, params });
          return { success: true, name: "deploy", trigger: "on-save" };
        },
        call: async () => ({}),
        disconnect: async () => {},
      } as any,
      rl: { prompt: () => (prompted = true) } as any,
    });

    await templateCommand.execute("import https://example.com/t.json", ctx);
    assert.equal(requests[0].method, "templateImport");
    assert.deepEqual(requests[0].params, {
      url: "https://example.com/t.json",
    });
    assert.equal(prompted, true);
  });

  // ── /spec ──
  test("specCommand list queries specList", async () => {
    let prompted = false;
    const requests: Array<{ method: string; params: any }> = [];
    const ctx = createMockContext({
      client: {
        request: async (method: string, params: any) => {
          requests.push({ method, params });
          return { specs: [] };
        },
        call: async () => ({}),
        disconnect: async () => {},
      } as any,
      rl: { prompt: () => (prompted = true) } as any,
    });

    await specCommand.execute("list", ctx);
    assert.equal(requests[0].method, "specList");
    assert.equal(prompted, true);
  });

  test("specCommand new sends specNew with feature name and design workflow", async () => {
    let prompted = false;
    const requests: Array<{ method: string; params: any }> = [];
    const ctx = createMockContext({
      client: {
        request: async (method: string, params: any) => {
          requests.push({ method, params });
          return {
            feature_name: "auth",
            config: { workflow: "design", phase: "spec", spec_type: "feature" },
          };
        },
        call: async () => ({}),
        disconnect: async () => {},
      } as any,
      rl: { prompt: () => (prompted = true) } as any,
    });

    await specCommand.execute("new auth design", ctx);
    assert.equal(requests[0].method, "specNew");
    assert.deepEqual(requests[0].params, {
      feature_name: "auth",
      workflow: "design",
    });
    assert.equal(prompted, true);
  });

  test("specCommand new without a name refuses without calling the daemon", async () => {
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

    await specCommand.execute("new", ctx);
    assert.equal(daemonCalled, false);
    assert.equal(prompted, true);
  });

  test("specCommand show sends specShow with the feature name", async () => {
    let prompted = false;
    const requests: Array<{ method: string; params: any }> = [];
    const ctx = createMockContext({
      client: {
        request: async (method: string, params: any) => {
          requests.push({ method, params });
          return {
            feature_name: "auth",
            workflow: "design",
            phase: "spec",
            spec_type: "feature",
          };
        },
        call: async () => ({}),
        disconnect: async () => {},
      } as any,
      rl: { prompt: () => (prompted = true) } as any,
    });

    await specCommand.execute("show auth", ctx);
    assert.equal(requests[0].method, "specShow");
    assert.deepEqual(requests[0].params, { feature_name: "auth" });
    assert.equal(prompted, true);
  });

  test("specCommand status sends specStatus with the feature name", async () => {
    let prompted = false;
    const requests: Array<{ method: string; params: any }> = [];
    const ctx = createMockContext({
      client: {
        request: async (method: string, params: any) => {
          requests.push({ method, params });
          return { total: 4, completed: 1, in_progress: 1 };
        },
        call: async () => ({}),
        disconnect: async () => {},
      } as any,
      rl: { prompt: () => (prompted = true) } as any,
    });

    await specCommand.execute("status auth", ctx);
    assert.equal(requests[0].method, "specStatus");
    assert.deepEqual(requests[0].params, { feature_name: "auth" });
    assert.equal(prompted, true);
  });

  test("specCommand run sends specRun with the feature name", async () => {
    let prompted = false;
    const requests: Array<{ method: string; params: any }> = [];
    const ctx = createMockContext({
      client: {
        request: async (method: string, params: any) => {
          requests.push({ method, params });
          return {
            status: "next_task",
            task_id: "t2",
            task_description: "write tests",
          };
        },
        call: async () => ({}),
        disconnect: async () => {},
      } as any,
      rl: { prompt: () => (prompted = true) } as any,
    });

    await specCommand.execute("run auth", ctx);
    assert.equal(requests[0].method, "specRun");
    assert.deepEqual(requests[0].params, { feature_name: "auth" });
    assert.equal(prompted, true);
  });

  // ── /permission ──
  test("permissionCommand status queries permissionStatus", async () => {
    let prompted = false;
    const requests: string[] = [];
    const ctx = createMockContext({
      client: {
        request: async (method: string) => {
          requests.push(method);
          return { rules: [], count: 0 };
        },
        call: async () => ({}),
        disconnect: async () => {},
      } as any,
      rl: { prompt: () => (prompted = true) } as any,
    });

    await permissionCommand.execute("status", ctx);
    assert.deepEqual(requests, ["permissionStatus"]);
    assert.equal(prompted, true);
  });

  test("permissionCommand grant sends permissionGrant with tool, action, target", async () => {
    let prompted = false;
    const requests: Array<{ method: string; params: any }> = [];
    const ctx = createMockContext({
      client: {
        request: async (method: string, params: any) => {
          requests.push({ method, params });
          return {};
        },
        call: async () => ({}),
        disconnect: async () => {},
      } as any,
      rl: { prompt: () => (prompted = true) } as any,
    });

    await permissionCommand.execute("grant bash edit src/**", ctx);
    assert.equal(requests[0].method, "permissionGrant");
    assert.deepEqual(requests[0].params, {
      tool: "bash",
      action: "edit",
      target: "src/**",
      permanent: false,
    });
    assert.equal(prompted, true);
  });

  test("permissionCommand revoke sends permissionRevoke with tool, action, target", async () => {
    let prompted = false;
    const requests: Array<{ method: string; params: any }> = [];
    const ctx = createMockContext({
      client: {
        request: async (method: string, params: any) => {
          requests.push({ method, params });
          return { success: true, removed: 2 };
        },
        call: async () => ({}),
        disconnect: async () => {},
      } as any,
      rl: { prompt: () => (prompted = true) } as any,
    });

    await permissionCommand.execute("revoke bash edit src/**", ctx);
    assert.equal(requests[0].method, "permissionRevoke");
    assert.deepEqual(requests[0].params, {
      tool: "bash",
      action: "edit",
      target: "src/**",
    });
    assert.equal(prompted, true);
  });

  test("permissionCommand grant without a target refuses without calling the daemon", async () => {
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

    await permissionCommand.execute("grant bash edit", ctx);
    assert.equal(daemonCalled, false);
    assert.equal(prompted, true);
  });

  // ── /permissions ──
  test("permissionsCommand overview queries permissions.info", async () => {
    let prompted = false;
    const requests: Array<{ method: string; params: any }> = [];
    const ctx = createMockContext({
      client: {
        request: async (method: string, params: any) => {
          requests.push({ method, params });
          return { mode: "default" };
        },
        call: async () => ({}),
        disconnect: async () => {},
      } as any,
      rl: { prompt: () => (prompted = true) } as any,
    });

    await permissionsCommand.execute("", ctx);
    assert.equal(requests[0].method, "permissions.info");
    assert.equal(prompted, true);
  });

  test("permissionsCommand mode sends permissions.setMode", async () => {
    let prompted = false;
    const requests: Array<{ method: string; params: any }> = [];
    const ctx = createMockContext({
      client: {
        request: async (method: string, params: any) => {
          requests.push({ method, params });
          return {};
        },
        call: async () => ({}),
        disconnect: async () => {},
      } as any,
      rl: { prompt: () => (prompted = true) } as any,
    });

    await permissionsCommand.execute("mode bypass", ctx);
    assert.equal(requests[0].method, "permissions.setMode");
    assert.deepEqual(requests[0].params, { mode: "bypass" });
    assert.equal(prompted, true);
  });

  test("permissionsCommand timeout sends permissions.setAskTimeout", async () => {
    let prompted = false;
    const requests: Array<{ method: string; params: any }> = [];
    const ctx = createMockContext({
      client: {
        request: async (method: string, params: any) => {
          requests.push({ method, params });
          return {};
        },
        call: async () => ({}),
        disconnect: async () => {},
      } as any,
      rl: { prompt: () => (prompted = true) } as any,
    });

    await permissionsCommand.execute("timeout 600", ctx);
    assert.equal(requests[0].method, "permissions.setAskTimeout");
    assert.deepEqual(requests[0].params, { seconds: 600 });
    assert.equal(prompted, true);
  });

  test("permissionsCommand persist sends permissions.setPersistGrants", async () => {
    let prompted = false;
    const requests: Array<{ method: string; params: any }> = [];
    const ctx = createMockContext({
      client: {
        request: async (method: string, params: any) => {
          requests.push({ method, params });
          return {};
        },
        call: async () => ({}),
        disconnect: async () => {},
      } as any,
      rl: { prompt: () => (prompted = true) } as any,
    });

    await permissionsCommand.execute("persist off", ctx);
    assert.equal(requests[0].method, "permissions.setPersistGrants");
    assert.deepEqual(requests[0].params, { enabled: false });
    assert.equal(prompted, true);
  });

  test("permissionsCommand allow sends permissions.addRule with category and optional glob", async () => {
    let prompted = false;
    const requests: Array<{ method: string; params: any }> = [];
    const ctx = createMockContext({
      client: {
        request: async (method: string, params: any) => {
          requests.push({ method, params });
          return {};
        },
        call: async () => ({}),
        disconnect: async () => {},
      } as any,
      rl: { prompt: () => (prompted = true) } as any,
    });

    await permissionsCommand.execute("allow Bash git *", ctx);
    assert.equal(requests[0].method, "permissions.addRule");
    assert.deepEqual(requests[0].params, {
      category: "allow",
      tool_name: "Bash",
      rule_content: "git",
    });
    assert.equal(prompted, true);
  });

  test("permissionsCommand remove sends permissions.removeRule with category and tool", async () => {
    let prompted = false;
    const requests: Array<{ method: string; params: any }> = [];
    const ctx = createMockContext({
      client: {
        request: async (method: string, params: any) => {
          requests.push({ method, params });
          return {};
        },
        call: async () => ({}),
        disconnect: async () => {},
      } as any,
      rl: { prompt: () => (prompted = true) } as any,
    });

    await permissionsCommand.execute("remove deny Bash", ctx);
    assert.equal(requests[0].method, "permissions.removeRule");
    assert.deepEqual(requests[0].params, {
      category: "deny",
      tool_name: "Bash",
      rule_content: null,
    });
    assert.equal(prompted, true);
  });

  test("permissionsCommand timeout with invalid seconds refuses without calling the daemon", async () => {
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

    await permissionsCommand.execute("timeout notanumber", ctx);
    assert.equal(daemonCalled, false);
    assert.equal(prompted, true);
  });

  // ── /telemetry ──
  test("telemetryCommand on and off send telemetry.setEnabled", async () => {
    let prompted = false;
    const requests: Array<{ method: string; params: any }> = [];
    const ctx = createMockContext({
      client: {
        request: async (method: string, params: any) => {
          requests.push({ method, params });
          return { success: true, enabled: params.enabled };
        },
        call: async () => ({}),
        disconnect: async () => {},
      } as any,
      rl: { prompt: () => (prompted = true) } as any,
    });

    await telemetryCommand.execute("on", ctx);
    await telemetryCommand.execute("off", ctx);
    assert.equal(requests.length, 2);
    assert.equal(requests[0].method, "telemetry.setEnabled");
    assert.deepEqual(requests[0].params, { enabled: true });
    assert.deepEqual(requests[1].params, { enabled: false });
    assert.equal(prompted, true);
  });

  test("telemetryCommand status shows the recording state via telemetryStats", async () => {
    let prompted = false;
    const requests: Array<{ method: string; params: any }> = [];
    const ctx = createMockContext({
      client: {
        request: async (method: string, params: any) => {
          requests.push({ method, params });
          return { enabled: true };
        },
        call: async () => ({}),
        disconnect: async () => {},
      } as any,
      rl: { prompt: () => (prompted = true) } as any,
    });

    await telemetryCommand.execute("status", ctx);
    assert.deepEqual(requests, [{ method: "telemetryStats", params: {} }]);
    assert.equal(prompted, true);
  });

  test("telemetryCommand stats queries telemetryStats and renders via the shared formatter", async () => {
    let prompted = false;
    let spinnerUsed = false;
    const requests: string[] = [];
    const ctx = createMockContext({
      client: {
        request: async (method: string) => {
          requests.push(method);
          return {
            enabled: true,
            total_turns: 12,
            failed_turns: 2,
            aborted_turns: 1,
            total_tokens: 45000,
            total_cost_usd: 0.1234,
            total_tools_called: 19,
            sessions_count: 3,
            files_modified: 4,
            avg_response_time_ms: 842.3,
            most_used_tool: "Bash",
            turns_by_origin: { cron: 5, team: 2 },
            tokens_by_origin: { cron: 12345 },
          };
        },
        call: async () => ({}),
        disconnect: async () => {},
      } as any,
      startSpinner: () => (spinnerUsed = true),
      stopSpinner: () => {},
      rl: { prompt: () => (prompted = true) } as any,
    });

    const logs: string[] = [];
    const logMock = mock.method(console, "log", (...args: unknown[]) => {
      logs.push(args.map(String).join(" "));
    });
    try {
      await telemetryCommand.execute("stats", ctx);
    } finally {
      logMock.mock.restore();
    }
    const printed = stripVTControlCharacters(logs.join("\n"));
    assert.deepEqual(requests, ["telemetryStats"]);
    assert.equal(spinnerUsed, true);
    assert.equal(prompted, true);
    // Shared formatter (#1134): REPL output matches `kervan telemetry stats`.
    assert.match(printed, /Recording:\s+on/);
    assert.match(printed, /12 \(2 failed, 1 aborted\)/);
    assert.match(printed, /Promise Nudges: 0/);
    assert.match(printed, /Turns by Origin:/);
    assert.match(printed, /cron 5 turns · 12345 tok/);
    assert.match(printed, /team 2 turns · 0 tok/);
  });

  test("telemetryCommand stats renders the stable Turns by Origin: none line when no origins", async () => {
    let prompted = false;
    const ctx = createMockContext({
      client: {
        request: async (method: string) => {
          assert.equal(method, "telemetryStats");
          return {
            enabled: false,
            total_turns: 0,
            total_tokens: 0,
            total_cost_usd: 0,
            total_tools_called: 0,
            sessions_count: 0,
            files_modified: 0,
            avg_response_time_ms: 0,
            most_used_tool: null,
          };
        },
        call: async () => ({}),
        disconnect: async () => {},
      } as any,
      startSpinner: () => {},
      stopSpinner: () => {},
      rl: { prompt: () => (prompted = true) } as any,
    });

    const logs: string[] = [];
    const logMock = mock.method(console, "log", (...args: unknown[]) => {
      logs.push(args.map(String).join(" "));
    });
    try {
      await telemetryCommand.execute("stats", ctx);
    } finally {
      logMock.mock.restore();
    }
    const printed = stripVTControlCharacters(logs.join("\n"));
    assert.match(printed, /Recording:\s+off/);
    assert.match(printed, /Turns by Origin: none/);
    assert.equal(prompted, true);
  });

  test("telemetryCommand trends queries telemetryTrends with parsed days", async () => {
    let prompted = false;
    const requests: Array<{ method: string; params: any }> = [];
    const ctx = createMockContext({
      client: {
        request: async (method: string, params: any) => {
          requests.push({ method, params });
          return { days: 30, daily: [], count: 0 };
        },
        call: async () => ({}),
        disconnect: async () => {},
      } as any,
      startSpinner: () => {},
      stopSpinner: () => {},
      rl: { prompt: () => (prompted = true) } as any,
    });

    await telemetryCommand.execute("trends 30", ctx);
    assert.equal(requests[0].method, "telemetryTrends");
    assert.deepEqual(requests[0].params, { days: 30 });
    assert.equal(prompted, true);
  });

  test("telemetryCommand export queries telemetryExport with the format", async () => {
    let prompted = false;
    const requests: Array<{ method: string; params: any }> = [];
    const ctx = createMockContext({
      client: {
        request: async (method: string, params: any) => {
          requests.push({ method, params });
          return { format: "json", data: "{}" };
        },
        call: async () => ({}),
        disconnect: async () => {},
      } as any,
      startSpinner: () => {},
      stopSpinner: () => {},
      rl: { prompt: () => (prompted = true) } as any,
    });

    await telemetryCommand.execute("export json", ctx);
    assert.equal(requests[0].method, "telemetryExport");
    assert.deepEqual(requests[0].params, { format: "json" });
    assert.equal(prompted, true);
  });

  test("telemetryCommand export with an invalid format refuses without calling the daemon", async () => {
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
      startSpinner: () => {},
      stopSpinner: () => {},
      rl: { prompt: () => (prompted = true) } as any,
    });

    await telemetryCommand.execute("export xml", ctx);
    assert.equal(daemonCalled, false);
    assert.equal(prompted, true);
  });

  // ── /git ──
  test("gitCommand bare invocation queries gitStatus", async () => {
    let prompted = false;
    let spinnerStarted = false;
    const requests: string[] = [];
    const ctx = createMockContext({
      client: {
        request: async (method: string) => {
          requests.push(method);
          return {
            branch: "main",
            has_changes: false,
            staged_files: [],
            modified_files: [],
            untracked_files: [],
          };
        },
        call: async () => ({}),
        disconnect: async () => {},
      } as any,
      startSpinner: () => (spinnerStarted = true),
      stopSpinner: () => {},
      rl: { prompt: () => (prompted = true) } as any,
    });

    await gitCommand.execute("", ctx);
    assert.deepEqual(requests, ["gitStatus"]);
    assert.equal(spinnerStarted, true);
    assert.equal(prompted, true);
  });

  test("gitCommand pr list queries gitPrList", async () => {
    let prompted = false;
    const requests: string[] = [];
    const ctx = createMockContext({
      client: {
        request: async (method: string) => {
          requests.push(method);
          return { pull_requests: [] };
        },
        call: async () => ({}),
        disconnect: async () => {},
      } as any,
      startSpinner: () => {},
      stopSpinner: () => {},
      rl: { prompt: () => (prompted = true) } as any,
    });

    await gitCommand.execute("pr list", ctx);
    assert.deepEqual(requests, ["gitPrList"]);
    assert.equal(prompted, true);
  });

  test("gitCommand pr create sends gitPrCreate with the title", async () => {
    let prompted = false;
    const requests: Array<{ method: string; params: any }> = [];
    const ctx = createMockContext({
      client: {
        request: async (method: string, params: any) => {
          requests.push({ method, params });
          return { success: true, number: 7, url: "https://example.com/pr/7" };
        },
        call: async () => ({}),
        disconnect: async () => {},
      } as any,
      startSpinner: () => {},
      stopSpinner: () => {},
      rl: { prompt: () => (prompted = true) } as any,
    });

    await gitCommand.execute("pr create Refactor the parser", ctx);
    assert.equal(requests[0].method, "gitPrCreate");
    assert.deepEqual(requests[0].params, {
      title: "Refactor the parser",
      body: "",
      base: "",
      head: "",
    });
    assert.equal(prompted, true);
  });

  test("gitCommand pr create without a title refuses without calling the daemon", async () => {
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
      startSpinner: () => {},
      stopSpinner: () => {},
      rl: { prompt: () => (prompted = true) } as any,
    });

    await gitCommand.execute("pr create", ctx);
    assert.equal(daemonCalled, false);
    assert.equal(prompted, true);
  });

  test("gitCommand branch queries gitBranchList", async () => {
    let prompted = false;
    const requests: string[] = [];
    const ctx = createMockContext({
      client: {
        request: async (method: string) => {
          requests.push(method);
          return { branches: [] };
        },
        call: async () => ({}),
        disconnect: async () => {},
      } as any,
      startSpinner: () => {},
      stopSpinner: () => {},
      rl: { prompt: () => (prompted = true) } as any,
    });

    await gitCommand.execute("branch", ctx);
    assert.deepEqual(requests, ["gitBranchList"]);
    assert.equal(prompted, true);
  });

  test("gitCommand conflict queries gitConflictCheck", async () => {
    let prompted = false;
    const requests: string[] = [];
    const ctx = createMockContext({
      client: {
        request: async (method: string) => {
          requests.push(method);
          return { has_conflicts: false };
        },
        call: async () => ({}),
        disconnect: async () => {},
      } as any,
      startSpinner: () => {},
      stopSpinner: () => {},
      rl: { prompt: () => (prompted = true) } as any,
    });

    await gitCommand.execute("conflict", ctx);
    assert.deepEqual(requests, ["gitConflictCheck"]);
    assert.equal(prompted, true);
  });

  // ── /model ──
  test("modelCommand with a model name sends switchModel", async () => {
    let prompted = false;
    const requests: Array<{ method: string; params: any }> = [];
    const ctx = createMockContext({
      client: {
        request: async (method: string, params: any) => {
          requests.push({ method, params });
          return { model: "gpt-4o" };
        },
        call: async () => ({}),
        disconnect: async () => {},
      } as any,
      rl: { prompt: () => (prompted = true) } as any,
    });

    await modelCommand.execute("gpt-4o", ctx);
    assert.equal(requests[0].method, "switchModel");
    assert.deepEqual(requests[0].params, { model: "gpt-4o" });
    assert.equal(prompted, true);
  });

  test("modelCommand list queries modelList", async () => {
    let prompted = false;
    const requests: string[] = [];
    const ctx = createMockContext({
      client: {
        request: async (method: string) => {
          requests.push(method);
          return { models: [], count: 0 };
        },
        call: async () => ({}),
        disconnect: async () => {},
      } as any,
      rl: { prompt: () => (prompted = true) } as any,
    });

    await modelCommand.execute("list", ctx);
    assert.deepEqual(requests, ["modelList"]);
    assert.equal(prompted, true);
  });

  test("modelCommand route sends modelRoute with the task description", async () => {
    let prompted = false;
    const requests: Array<{ method: string; params: any }> = [];
    const ctx = createMockContext({
      client: {
        request: async (method: string, params: any) => {
          requests.push({ method, params });
          return {
            selected_model: "claude-sonnet",
            reason: "balanced",
            confidence: 0.9,
          };
        },
        call: async () => ({}),
        disconnect: async () => {},
      } as any,
      rl: { prompt: () => (prompted = true) } as any,
    });

    await modelCommand.execute("route refactor the parser module", ctx);
    assert.equal(requests[0].method, "modelRoute");
    assert.deepEqual(requests[0].params, {
      task: "refactor the parser module",
    });
    assert.equal(prompted, true);
  });

  test("modelCommand route without a task refuses without calling the daemon", async () => {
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

    await modelCommand.execute("route", ctx);
    assert.equal(daemonCalled, false);
    assert.equal(prompted, true);
  });

  test("modelCommand budget queries modelBudget", async () => {
    let prompted = false;
    const requests: string[] = [];
    const ctx = createMockContext({
      client: {
        request: async (method: string) => {
          requests.push(method);
          return {
            daily_limit: 10,
            monthly_limit: 100,
            current_daily: 1,
            current_monthly: 10,
            remaining_daily: 9,
            remaining_monthly: 90,
          };
        },
        call: async () => ({}),
        disconnect: async () => {},
      } as any,
      rl: { prompt: () => (prompted = true) } as any,
    });

    await modelCommand.execute("budget", ctx);
    assert.deepEqual(requests, ["modelBudget"]);
    assert.equal(prompted, true);
  });

  test("modelCommand bare status probes session.info for the daemon's active model", async () => {
    // Hermetic: point loadConfig at a nonexistent temp path so the config
    // fallback chain uses createDefaultConfig() instead of ~/.kervan.
    const prevConfigPath = process.env.KERVAN_CONFIG_PATH;
    process.env.KERVAN_CONFIG_PATH =
      os.tmpdir() + "/kervan-test-nonexistent-config.json";
    try {
      let prompted = false;
      const requests: string[] = [];
      const ctx = createMockContext({
        client: {
          request: async (method: string) => {
            requests.push(method);
            if (method === "session.info") return { model: "daemon-model" };
            return { primary: { model: "x" } };
          },
          call: async () => ({}),
          disconnect: async () => {},
        } as any,
        rl: { prompt: () => (prompted = true) } as any,
      });

      await modelCommand.execute("", ctx);
      assert.equal(requests[0], "session.info");
      assert.equal(requests[1], "config.model");
      assert.equal(prompted, true);
    } finally {
      if (prevConfigPath === undefined) {
        delete process.env.KERVAN_CONFIG_PATH;
      } else {
        process.env.KERVAN_CONFIG_PATH = prevConfigPath;
      }
    }
  });

  test("every modular command name and alias appears in the /help table (drift guard)", () => {
    // cmd_help renders ONLY the display table (cli/commandTable.ts), while
    // dispatch is served by allModularCommands. Any modular command without
    // a display row in that table silently disappears from /help — this
    // guard makes such drift fail loudly instead.
    const table = buildCommandTable({
      voice: async () => {},
      help: async () => {},
    });

    const rowNames = new Set<string>(table.flatMap((e) => e.names));

    const missing: string[] = [];
    for (const cmd of allModularCommands) {
      for (const name of [cmd.name, ...(cmd.aliases ?? [])]) {
        if (!rowNames.has(name)) missing.push(name);
      }
    }
    assert.deepEqual(
      missing,
      [],
      `/help drift — modular commands without a display row in the command table: ${missing.join(", ")}`,
    );

    // #289 contract: display-only label rows (non-dispatchable, names: [])
    // are part of /help's output and must never be deleted.
    const labelRows = table.filter((e) => e.names.length === 0 && e.label);
    assert.ok(
      labelRows.length >= 4,
      `display-only label rows must survive (found ${labelRows.length}): ${labelRows.map((e) => e.label).join(", ")}`,
    );
  });

  test("/doc stages the uploaded attachment through the CliContext seam", async () => {
    const staged: Array<Record<string, unknown>> = [];
    let prompted = 0;
    const ctx = createMockContext({
      stageAttachment: (att) => staged.push(att),
      printPrompt: () => {
        prompted += 1;
      },
      client: {
        connected: true,
        request: async () => ({
          attachment: { id: "att-1", path: "docs/spec.pdf", kind: "pdf" },
          file_path: "docs/spec.pdf",
        }),
        call: async () => ({}),
        disconnect: async () => {},
      } as any,
    });
    await docCommands[0].execute("docs/spec.pdf", ctx);
    assert.equal(
      staged.length,
      1,
      "attachment must be staged for the next message",
    );
    assert.equal((staged[0] as any).id, "att-1");
    assert.equal(prompted, 1);
  });

  test("/history delegates to the shared showHistory with a default count of 10", async () => {
    let requested: unknown = null;
    const ctx = createMockContext({
      client: {
        connected: true,
        request: async (_method: string, params?: unknown) => {
          requested = params;
          return { messages: [], count: 0, total: 0 };
        },
        call: async () => ({}),
        disconnect: async () => {},
      } as any,
    });
    await historyCommands[0].execute("", ctx);
    assert.deepEqual(requested, { count: 10 });
  });

  test("/telegram with no subcommand renders usage and re-prompts", async () => {
    let prompted = 0;
    const ctx = createMockContext({
      printPrompt: () => {
        prompted += 1;
      },
    });
    await telegramCommands[0].execute("", ctx);
    assert.equal(prompted, 1);
  });
});
