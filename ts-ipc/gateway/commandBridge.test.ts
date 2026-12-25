import { describe, it } from "node:test";
import * as assert from "node:assert/strict";
import * as fs from "node:fs";
import { fileURLToPath } from "node:url";
import {
  CANONICAL_COMMAND_REGISTRY,
  extractBotMention,
  GatewayCommandBridge,
  isPrivilegedCommand,
  isRegisteredCommand,
  parseCommand,
  type GatewaySessionState,
} from "./commandBridge.js";
import { markdownFormatter } from "./formatters/markdown.js";

describe("Gateway CommandBridge", () => {
  it("parseCommand parses slash command and arguments", () => {
    assert.equal(parseCommand("not a command"), null);
    assert.equal(parseCommand("  /tools"), null);
    assert.equal(parseCommand("/"), null);
    assert.equal(parseCommand("/ args"), null);
    assert.deepEqual(parseCommand("/tools"), { command: "/tools", args: "" });
    assert.deepEqual(parseCommand("/model gpt-4o"), {
      command: "/model",
      args: "gpt-4o",
    });
    assert.deepEqual(parseCommand("/task run some task"), {
      command: "/task",
      args: "run some task",
    });
  });

  it("parseCommand splits on any whitespace, matching Rust parse_command (#1291)", () => {
    assert.deepEqual(parseCommand("/model\ngpt-4o"), {
      command: "/model",
      args: "gpt-4o",
    });
    assert.deepEqual(parseCommand("/model\tgpt-4o"), {
      command: "/model",
      args: "gpt-4o",
    });
    assert.deepEqual(parseCommand("/model\r\ngpt-4o"), {
      command: "/model",
      args: "gpt-4o",
    });
    assert.deepEqual(parseCommand("/model\uFEFFgpt-4o"), {
      command: "/model",
      args: "gpt-4o",
    });
    // JS `\s` excludes U+0085 (NEL); the Rust mirror excludes it too.
    assert.deepEqual(parseCommand("/model\u0085gpt-4o"), {
      command: "/model\u0085gpt-4o",
      args: "",
    });
    assert.equal(isRegisteredCommand("/"), false);
  });

  it("isRegisteredCommand detects known commands", () => {
    assert.equal(isRegisteredCommand("/tools"), true);
    assert.equal(isRegisteredCommand("/compact"), true);
    assert.equal(isRegisteredCommand("/unknown_foo"), false);
  });

  it("parseCommand matches shared Rust/TS parity vectors (#1316)", () => {
    const path = new URL(
      "../../kervan-web/tests/command_parity_vectors.json",
      import.meta.url,
    );
    const vectors = JSON.parse(fs.readFileSync(path, "utf8")) as [
      string,
      string | null,
      string | null,
    ][];
    assert.ok(vectors.length >= 15);
    for (const [input, command, args] of vectors) {
      assert.deepEqual(
        parseCommand(input),
        command === null ? null : { command, args: args ?? "" },
        `input: ${JSON.stringify(input)}`,
      );
    }
  });

  it("extractBotMention extracts trailing @botname suffix (#1316)", () => {
    assert.equal(extractBotMention("/model@kervan_bot gpt-oss"), "kervan_bot");
    assert.equal(extractBotMention("/MODEL@Other_Bot"), "other_bot");
    assert.equal(extractBotMention("/model@bot@other x"), "other");
    assert.equal(extractBotMention("/model gpt-oss"), null);
    assert.equal(extractBotMention("/model@"), null);
    assert.equal(extractBotMention("/model@bot-x"), null);
    assert.equal(extractBotMention("/@other_bot"), null);
    assert.equal(extractBotMention("  /model@other_bot"), null);
    assert.equal(extractBotMention("hello @other_bot"), null);
  });

  it("handleHistory rejects invalid counts instead of defaulting (#1315)", async () => {
    const calls: unknown[] = [];
    const bridge = new GatewayCommandBridge(
      {
        async request(method: string, params?: unknown) {
          calls.push({ method, params });
          return { messages: [] };
        },
      },
      markdownFormatter,
    );
    for (const bad of ["5abc", "-3", "0", "2.0", "1e0"]) {
      const out = await bridge.handleHistory(bad);
      assert.match(out, /positive integer/i, bad);
    }
    assert.equal(calls.length, 0);
    await bridge.handleHistory("");
    await bridge.handleHistory("15");
    assert.deepEqual(calls, [
      { method: "talkTail", params: { count: 10 } },
      { method: "talkTail", params: { count: 15 } },
    ]);
  });

  it("isRegisteredCommand rejects Object.prototype keys (#752)", () => {
    assert.equal(isRegisteredCommand("toString"), false);
    assert.equal(isRegisteredCommand("constructor"), false);
    assert.equal(isRegisteredCommand("__proto__"), false);
    assert.equal(isRegisteredCommand("hasOwnProperty"), false);
  });

  it("dispatches compact command and formats result", async () => {
    const mockClient = {
      async request(method: string) {
        assert.equal(method, "compact");
        return {
          tokens_saved: 500,
          summary_tokens: 100,
          tokens_before: 1000,
          tokens_after: 500,
        };
      },
    };

    const bridge = new GatewayCommandBridge(mockClient, markdownFormatter);
    const output = await bridge.handleCompact();
    assert.match(output, /Context Compacted/);
    assert.match(output, /500/);
    assert.match(output, /50%/);
  });

  it("dispatches git status command", async () => {
    const mockClient = {
      async request(method: string) {
        assert.equal(method, "gitStatus");
        return {
          branch: "master",
          has_changes: true,
          staged_files: ["src/a.ts"],
          modified_files: ["src/b.ts"],
          untracked_files: [],
        };
      },
    };

    const bridge = new GatewayCommandBridge(mockClient, markdownFormatter);
    const output = await bridge.handleGit();
    assert.match(output, /Git Status/);
    assert.match(output, /master/);
    assert.match(output, /src\/a\.ts/);
    assert.match(output, /src\/b\.ts/);
  });

  it("dispatches /rate and names the rated trajectory (#1052)", async () => {
    const mockClient = {
      async request(method: string, params: any) {
        assert.equal(method, "evolution.rateTrajectory");
        assert.deepEqual(params, { rating: "good" });
        return {
          success: true,
          message:
            "rating recorded for trajectory abc12345-x at 2026-12-11T10:00:00Z",
          trajectory_id: "abc12345-x",
          timestamp: "2026-12-11T10:00:00Z",
          session_id: "sess-1",
        };
      },
    };

    const bridge = new GatewayCommandBridge(mockClient, markdownFormatter);
    const output = await bridge.handleRate("good");
    assert.match(output, /Rating .*good.* recorded/);
    assert.match(output, /2026-12-11T10:00:00Z/);
    assert.match(output, /trajectory abc12345/);
  });

  it("names the extracted candidate after /rate (#1053)", async () => {
    const mockClient = {
      async request(method: string) {
        assert.equal(method, "evolution.rateTrajectory");
        return {
          success: true,
          message: "rating recorded",
          trajectory_id: "abc12345-x",
          timestamp: "2026-12-11T10:00:00Z",
          session_id: "sess-1",
          candidate_name: "deploy-flaky-fix",
          pending_candidates: 7,
        };
      },
    };

    const bridge = new GatewayCommandBridge(mockClient, markdownFormatter);
    const output = await bridge.handleRate("good");
    assert.match(output, /Candidate .*deploy-flaky-fix.* extracted/);
    assert.match(output, /7 pending, cap 200/);
  });

  it("lists pending candidates via /evolution (#1053)", async () => {
    const mockClient = {
      async request(method: string, params: any) {
        assert.equal(method, "evolution.candidates");
        assert.deepEqual(params, { limit: 2 });
        return {
          success: true,
          total: 9,
          candidates: [
            {
              name: "deploy-flaky-fix",
              created_at: "2026-12-11T10:00:00Z",
              source_trajectory_id: "traj-1",
              rating: "good",
            },
            {
              name: "parser-retry",
              created_at: "2026-12-10T09:00:00Z",
              source_trajectory_id: "traj-2",
              rating: null,
            },
          ],
        };
      },
    };

    const bridge = new GatewayCommandBridge(mockClient, markdownFormatter);
    const output = await bridge.handleEvolution("candidates --limit 2");
    assert.match(output, /deploy-flaky-fix/);
    assert.match(output, /rating good/);
    assert.match(output, /rating unrated/);
    assert.match(output, /9 pending, cap 200/);
  });

  it("rejects trailing-junk --limit and clamps oversize (#1071)", async () => {
    const strictClient = {
      async request() {
        assert.fail("junk --limit must not reach the daemon");
      },
    };
    const bridge = new GatewayCommandBridge(strictClient, markdownFormatter);
    for (const bad of ["candidates --limit 5abc", "candidates --limit 5.9"]) {
      const output = await bridge.handleEvolution(bad);
      assert.match(output, /Invalid --limit/, bad);
    }

    const clampClient = {
      async request(method: string, params: any) {
        assert.equal(method, "evolution.candidates");
        assert.deepEqual(params, { limit: 200 });
        return { success: true, total: 0, candidates: [] };
      },
    };
    const clamped = new GatewayCommandBridge(clampClient, markdownFormatter);
    assert.match(
      await clamped.handleEvolution("candidates --limit 9999"),
      /No pending skill candidates/,
    );
  });

  it("surfaces /rate RPC failure as an error, never as recorded (#1052)", async () => {
    const mockClient = {
      async request(method: string) {
        assert.equal(method, "evolution.rateTrajectory");
        throw new Error(
          "no trajectory to rate in this session (sess-1) — nothing has completed in this session yet",
        );
      },
    };

    const bridge = new GatewayCommandBridge(mockClient, markdownFormatter);
    const output = await bridge.handleRate("good");
    assert.doesNotMatch(output, /recorded\. Thank you/);
    assert.match(output, /Could not record rating/);
    assert.match(output, /no trajectory to rate in this session/);
  });

  it("shows /rate usage for an invalid rating (#1052)", async () => {
    const mockClient = {
      async request() {
        throw new Error("must not be called for an invalid rating");
      },
    };

    const bridge = new GatewayCommandBridge(mockClient, markdownFormatter);
    const output = await bridge.handleRate("great");
    assert.match(output, /Usage:/);
    assert.match(output, /\/rate <good\|bad\|neutral>/);
    assert.match(output, /last interaction in this session/);
  });

  it("dispatches commit with message validation", async () => {
    let committedMessage = "";
    const mockClient = {
      async request(method: string, params: any) {
        assert.equal(method, "gitCommit");
        committedMessage = params.message;
        return { hash: "abc1234", message: params.message };
      },
    };

    const bridge = new GatewayCommandBridge(mockClient, markdownFormatter);
    const emptyRes = await bridge.handleCommit("  ");
    assert.match(emptyRes, /Missing commit message/);

    const successRes = await bridge.handleCommit("feat: new bridge");
    assert.equal(committedMessage, "feat: new bridge");
    assert.match(successRes, /Committed/);
    assert.match(successRes, /abc1234/);
  });

  it("isRegisteredCommand detects /team", () => {
    assert.equal(isRegisteredCommand("/team"), true);
    assert.equal(isRegisteredCommand("/team list"), true);
  });

  it("dispatches /team list and formats output", async () => {
    const mockClient = {
      async request(method: string) {
        assert.equal(method, "teamList");
        return {
          teams: [
            {
              id: "team-123",
              mode: "dag",
              status: "completed",
              task: "Run comprehensive security audit",
              // Wire-true AgentTeam shape: counts derive from the roster,
              // there is no completed_agents/total_agents on the wire.
              agents: [
                { id: "agent-a", name: "recon", status: "completed" },
                { id: "agent-b", name: "scan", status: "completed" },
                { id: "agent-c", name: "report", status: "completed" },
              ],
              total_tokens: 1500,
              total_cost_usd: 0.02,
              created_at: "2026-11-12T00:00:00Z",
            },
          ],
          count: 1,
        };
      },
    };

    const bridge = new GatewayCommandBridge(mockClient, markdownFormatter);
    const output = await bridge.dispatch("/team", "list");
    assert.ok(output);
    assert.match(output, /team-123/);
    assert.match(output, /dag/);
    assert.match(output, /completed/);
    assert.match(output, /Run comprehensive security audit/);
    // Drift guard: the counts must be real numbers derived from the roster,
    // not the "undefined/undefined" the phantom *_agents fields produced.
    assert.match(output, /3\/3/);
    assert.doesNotMatch(output, /undefined/);
  });

  it("dispatches /team status and formats team card", async () => {
    const mockClient = {
      async request(method: string, params: any) {
        assert.equal(method, "teamStatus");
        assert.equal(params.team_id, "team-456");
        return {
          team: {
            id: "team-456",
            mode: "parallel",
            status: "running",
            task: "Analyze dependencies",
            agents: [
              { id: "agent-1", name: "scanner", status: "completed" },
              { id: "agent-2", name: "verifier", status: "running" },
            ],
            total_tokens: 800,
            total_cost_usd: 0.012,
          },
          // Wire-true TeamSummary shape (engine::team::types::TeamSummary):
          // counts are *_count fields, never completed_agents/failed_agents.
          summary: {
            total_agents: 2,
            pending_count: 0,
            running_count: 1,
            completed_count: 1,
            failed_count: 0,
            skipped_count: 0,
            total_tokens: 800,
            total_cost_usd: 0.012,
          },
        };
      },
    };

    const bridge = new GatewayCommandBridge(mockClient, markdownFormatter);
    const output = await bridge.dispatch("/team", "status team-456");
    assert.ok(output);
    assert.match(output, /team-456/);
    assert.match(output, /PARALLEL/);
    assert.match(output, /agent-1/);
    assert.match(output, /agent-2/);
    // Drift guard: real progress and the named agent label render.
    assert.match(output, /1\/2 completed/);
    assert.doesNotMatch(output, /undefined/);
  });

  it("dispatches /team abort and formats result", async () => {
    const mockClient = {
      async request(method: string, params: any) {
        assert.equal(method, "teamAbort");
        assert.equal(params.team_id, "team-789");
        return { team_id: "team-789", aborted: true };
      },
    };

    const bridge = new GatewayCommandBridge(mockClient, markdownFormatter);
    const output = await bridge.dispatch("/team", "abort team-789");
    assert.ok(output);
    assert.match(output, /Team Aborted/);
    assert.match(output, /team-789/);
  });

  it("dispatches /team results and formats per-agent outcomes", async () => {
    const mockClient = {
      async request(method: string, params: any) {
        assert.equal(method, "teamResults");
        assert.equal(params.team_id, "team-res-1");
        // Wire-true TeamResultsResult shape (protocol/payloads.ts): result and
        // error are string | null, never optional.
        return {
          team_id: "team-res-1",
          status: "completed",
          results: { "agent-1": "Found 3 stale deps." },
          agents: [
            {
              id: "agent-1",
              status: "completed",
              result: "Found 3 stale deps.",
              error: null,
              tokens_used: 1200,
              cost_usd: 0.018,
            },
            {
              id: "agent-2",
              status: "failed",
              result: null,
              error: "sandbox denied network",
              tokens_used: 300,
              cost_usd: 0.004,
            },
          ],
          total_tokens: 1500,
          total_cost_usd: 0.022,
        };
      },
    };

    const bridge = new GatewayCommandBridge(mockClient, markdownFormatter);
    const output = await bridge.dispatch("/team", "results team-res-1");
    assert.ok(output);
    assert.match(output, /Team Results/);
    assert.match(output, /team-res-1/);
    assert.match(output, /agent-1/);
    assert.match(output, /Found 3 stale deps\./);
    assert.match(output, /sandbox denied network/);
    // toLocaleString() is host-locale-dependent ("," or "." grouping) — match either.
    assert.match(output, /1[.,]200 tokens/);
    assert.match(output, /1[.,]500 tokens/);
    assert.doesNotMatch(output, /undefined/);
  });

  it("running team results shows the in-flight status hint", async () => {
    const mockClient = {
      async request(method: string, params: any) {
        assert.equal(method, "teamResults");
        assert.equal(params.team_id, "team-live");
        return {
          team_id: "team-live",
          status: "running",
          results: {},
          agents: [],
          total_tokens: 0,
          total_cost_usd: 0,
        };
      },
    };

    const bridge = new GatewayCommandBridge(mockClient, markdownFormatter);
    const output = await bridge.dispatch("/team", "results team-live");
    assert.match(output, /running/);
    assert.match(output, /\/team status team-live/);
    assert.match(output, /No agent results recorded\./);
  });

  it("/team results without an id prints usage", async () => {
    const mockClient = {
      async request() {
        throw new Error("teamResults must not be called without an id");
      },
    };
    const bridge = new GatewayCommandBridge(mockClient, markdownFormatter);
    const output = await bridge.dispatch("/team", "results");
    assert.match(output, /Usage/);
    assert.match(output, /\/team results <team-id>/);
  });

  it("dispatches /team pause with the checkpoint ack", async () => {
    const mockClient = {
      async request(method: string, params: any) {
        assert.equal(method, "teamPause");
        assert.equal(params.team_id, "team-p1");
        // Wire-true scm_team_pause ack (shared_client/team.rs).
        return {
          team_id: "team-p1",
          paused: true,
          message: "Pause requested for next checkpoint",
        };
      },
    };

    const bridge = new GatewayCommandBridge(mockClient, markdownFormatter);
    const output = await bridge.dispatch("/team", "pause team-p1");
    assert.match(output, /Pause requested/);
    assert.match(output, /team-p1/);
    assert.match(output, /next checkpoint/);
  });

  it("dispatches /team resume with the resumed ack", async () => {
    const mockClient = {
      async request(method: string, params: any) {
        assert.equal(method, "teamResume");
        assert.equal(params.team_id, "team-r1");
        return { team_id: "team-r1", resumed: true, message: "Team resumed" };
      },
    };

    const bridge = new GatewayCommandBridge(mockClient, markdownFormatter);
    const output = await bridge.dispatch("/team", "resume team-r1");
    assert.match(output, /Team Resumed/);
    assert.match(output, /team-r1/);
  });

  it("/team pause and resume without an id print usage", async () => {
    const mockClient = {
      async request() {
        throw new Error(
          "teamPause/teamResume must not be called without an id",
        );
      },
    };
    const bridge = new GatewayCommandBridge(mockClient, markdownFormatter);
    const pauseOut = await bridge.dispatch("/team", "pause");
    assert.match(pauseOut, /Usage/);
    assert.match(pauseOut, /\/team pause <team-id>/);
    const resumeOut = await bridge.dispatch("/team", "resume");
    assert.match(resumeOut, /Usage/);
    assert.match(resumeOut, /\/team resume <team-id>/);
  });

  it("test_gateway_defaults_to_home_session verifies default session is home", () => {
    const mockClient = {
      async request() {
        return {};
      },
    };
    const bridge = new GatewayCommandBridge(mockClient, markdownFormatter);
    assert.equal(bridge.currentSessionId, "home");
  });

  it("isRegisteredCommand detects /home and /back", () => {
    assert.equal(isRegisteredCommand("/home"), true);
    assert.equal(isRegisteredCommand("/back"), true);
  });

  it("navigates between home and projects via /home and /back", async () => {
    let lastSwitchPrefix = "";
    const mockClient = {
      async request(method: string, params: any) {
        if (method === "projectsSwitch") {
          lastSwitchPrefix = params.id_prefix;
          if (params.id_prefix === "home") {
            return {
              project: { id: "home", name: "Home HQ" },
              session_id: "home",
            };
          }
          return {
            project: { id: "p1", name: "Project One" },
            session_id: "cwd12345-main",
          };
        }
        return {};
      },
    };

    const bridge = new GatewayCommandBridge(mockClient, markdownFormatter);
    assert.equal(bridge.currentSessionId, "home");

    // Switching to project 'p1'
    const projRes = await bridge.dispatch("/projects", "p1");
    assert.match(projRes!, /Switched Project/);
    assert.equal(lastSwitchPrefix, "p1");
    assert.equal(bridge.currentSessionId, "cwd12345-main");
    assert.equal(bridge.lastProjectId, "p1");

    // Calling /home switches to home HQ
    const homeRes = await bridge.dispatch("/home");
    assert.match(homeRes!, /Switched to Home HQ/);
    assert.equal(lastSwitchPrefix, "home");
    assert.equal(bridge.currentSessionId, "home");
    assert.equal(bridge.lastProjectSession, "cwd12345-main");

    // Calling /home again while at home
    const alreadyHomeRes = await bridge.dispatch("/home");
    assert.match(alreadyHomeRes!, /Already at Home HQ/);

    // Calling /back switches back to project 'p1'
    const backRes = await bridge.dispatch("/back");
    assert.match(backRes!, /Switched Back/);
    assert.equal(lastSwitchPrefix, "p1");
    assert.equal(bridge.currentSessionId, "cwd12345-main");
  });

  it("preserves project session state across bridges sharing GatewaySessionState", async () => {
    // Gateways construct a fresh bridge per dispatch; the session state
    // must outlive each instance or /back and /projects status lose
    // their memory of the previous switch.
    let lastSwitchPrefix = "";
    const mockClient = {
      async request(method: string, params: any) {
        if (method === "projectsSwitch") {
          lastSwitchPrefix = params.id_prefix;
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

    const sharedState: GatewaySessionState = {
      lastProjectSession: null,
      lastProjectId: null,
      currentSessionId: "home",
    };

    // First dispatch cycle: a fresh bridge per command, like a gateway.
    await new GatewayCommandBridge(
      mockClient,
      markdownFormatter,
      "home",
      sharedState,
    ).dispatch("/projects", "p1");
    assert.equal(lastSwitchPrefix, "p1");

    // A LATER dispatch on a brand-new bridge instance still remembers p1.
    await new GatewayCommandBridge(
      mockClient,
      markdownFormatter,
      "home",
      sharedState,
    ).dispatch("/back");
    assert.equal(lastSwitchPrefix, "p1");
    assert.equal(sharedState.currentSessionId, "cwd-p1");
  });

  it("handles /back when no previous project exists", async () => {
    const mockClient = {
      async request() {
        return {};
      },
    };
    const bridge = new GatewayCommandBridge(mockClient, markdownFormatter);
    const backRes = await bridge.dispatch("/back");
    assert.match(backRes!, /No previous project session/);
  });

  it("test_projects_command_fleet_formatting renders fleet list and status cards", async () => {
    let requestedMethod = "";
    let requestedParams: any = null;

    const mockClient = {
      async request(method: string, params: any) {
        requestedMethod = method;
        requestedParams = params;
        if (method === "projectsList") {
          return {
            projects: [
              {
                id: "p1",
                name: "backend",
                cwd: "/home/user/backend",
                description: "API server",
                active_teams: [],
              },
              {
                id: "p2",
                name: "web",
                cwd: "/home/user/web",
                description: "Web frontend",
                active_teams: [
                  {
                    id: "team-8a1c",
                    task: "Build dashboard",
                    mode: "parallel",
                    agent_count: 3,
                  },
                ],
              },
              {
                id: "p3",
                name: "gone",
                cwd: "/tmp/baoclaw-e2e",
                description: "Deleted scratch checkout",
                active_teams: [],
                // #788: the registry outlives the directory. Reported by the
                // daemon as `exists`, and the chat surface must say so instead of
                // offering a workspace that can only be refused.
                exists: false,
              },
            ],
            count: 3,
          };
        }
        if (method === "projectsStatus") {
          return {
            project: {
              id: "p2",
              name: "web",
              cwd: "/home/user/web",
              description: "Web frontend",
              session_id: "web-session",
              last_accessed: "2026-09-12T01:00:00Z",
            },
            active_teams: [
              {
                id: "team-8a1c",
                task: "Build dashboard",
                mode: "parallel",
                agent_count: 3,
                total_tokens: 1500,
                total_cost_usd: 0.05,
              },
            ],
            recent_teams: [
              {
                id: "team-old1",
                status: "Completed",
                task: "Setup Tailwind",
              },
            ],
          };
        }
        if (method === "projectsSwitch") {
          return {
            project: { id: params.id_prefix, name: "switched-proj" },
            session_id: `sess-${params.id_prefix}`,
          };
        }
        return {};
      },
    };

    const bridge = new GatewayCommandBridge(mockClient, markdownFormatter);

    // Verify /project and /projects are registered
    assert.equal(isRegisteredCommand("/project"), true);
    assert.equal(isRegisteredCommand("/projects"), true);

    // Test fleet list formatting
    const listRes = await bridge.dispatch("/project", "list");
    assert.match(listRes!, /Registered Projects/);
    assert.match(
      listRes!,
      /1\. \*\*backend\*\* \(`\/home\/user\/backend`\) — 🟢 Idle/,
    );
    assert.match(
      listRes!,
      /2\. \*\*web\*\* \(`\/home\/user\/web`\) — ⏳ Active Team \(team-8a1c\)/,
    );
    assert.match(
      listRes!,
      /\*\*gone\*\* \(`\/tmp\/baoclaw-e2e`\) — ⚠ Not openable/,
      "a registered workspace whose directory is gone is marked, not offered",
    );
    assert.match(
      listRes!,
      /1 of 3 registered workspaces cannot be opened from this host/,
      "and counted once, so the list reads as a problem rather than noise",
    );
    assert.match(listRes!, /\/project focus <id\|index>/);

    // Test /project status
    const statusRes = await bridge.dispatch("/project", "status p2");
    assert.equal(requestedMethod, "projectsStatus");
    assert.deepEqual(requestedParams, { id_prefix: "p2" });
    assert.match(statusRes!, /Project Details/);
    assert.match(statusRes!, /ID: `p2`/);
    assert.match(statusRes!, /\*\*Active Teams\*\* \(1\)/);
    assert.match(
      statusRes!,
      /\[`team-8a1c`\] \(parallel\) — Build dashboard \(3 agents\)/,
    );
    assert.match(statusRes!, /Recent Teams/);
    assert.match(statusRes!, /\[`team-old1`\] \(Completed\) — Setup Tailwind/);

    // Test /project focus
    const focusRes = await bridge.dispatch("/project", "focus p2");
    assert.equal(requestedMethod, "projectsSwitch");
    assert.deepEqual(requestedParams, { id_prefix: "p2" });
    assert.match(focusRes!, /Switched Project/);
    assert.equal(bridge.currentSessionId, "sess-p2");

    // Test bare /project status defaults to active project (p2)
    const bareStatusRes = await bridge.dispatch("/project", "status");
    assert.equal(requestedMethod, "projectsStatus");
    assert.deepEqual(requestedParams, { id_prefix: "p2" });
    assert.match(bareStatusRes!, /Project Details/);
  });

  it("dispatches /team run with target project", async () => {
    let requestedMethod = "";
    let requestedParams: any = null;

    const mockClient = {
      async request(method: string, params: any) {
        requestedMethod = method;
        requestedParams = params;
        return {
          team_id: "team-xyz",
          status: "completed",
          success: true,
          duration_ms: 1200,
          total_tokens: 340,
          total_cost_usd: 0.0012,
        };
      },
    };

    const bridge = new GatewayCommandBridge(mockClient, markdownFormatter);
    const runRes = await bridge.dispatch(
      "/team",
      "run --project backend parallel 3 Security audit",
    );
    assert.equal(requestedMethod, "teamSpawnAndRun");
    assert.equal(requestedParams.project, "backend");
    assert.equal(requestedParams.mode, "parallel");
    assert.equal(requestedParams.count, 3);
    assert.equal(requestedParams.task, "Security audit");
    assert.match(runRes!, /Team Execution Started/);
    assert.match(runRes!, /\*\*Project\*\*:\s*`backend`/);
  });

  it("dispatches /catalog list and status commands", async () => {
    assert.equal(isRegisteredCommand("/catalog"), true);

    let calledMethod = "";
    let calledParams: any = null;

    const mockClient = {
      async request(method: string, params: any) {
        calledMethod = method;
        calledParams = params;
        if (method === "catalogList") {
          // Wire shape {entries, count} (scm_catalog_list, #1005).
          return {
            entries: [
              {
                urn: "urn:kervan:artifact:kervan:audit",
                name: "Audit Report",
                category: "artifact",
                relative_path: "docs/audit.md",
                size_bytes: 1200,
              },
            ],
            count: 1,
          };
        }
        if (method === "catalogFreshness") {
          return {
            urn: "urn:kervan:artifact:kervan:audit",
            status: "fresh",
            checked_at: "2026-09-12T12:00:00Z",
          };
        }
        if (method === "catalogGet") {
          return {
            urn: "urn:kervan:artifact:kervan:audit",
            name: "Audit Report",
            category: "artifact",
            relative_path: "docs/audit.md",
            size_bytes: 1200,
            provenance: { project_slug: "kervan" },
          };
        }
        if (method === "catalogQuery") {
          // Wire shape {results, count} (scm_catalog_query, #1005).
          return {
            results: [
              {
                urn: "urn:kervan:prompt:kervan:audit_flow",
                name: "Audit Flow DAG",
                category: "prompt",
                relative_path: "dags/audit.json",
                size_bytes: 800,
              },
            ],
            count: 1,
          };
        }
        if (method === "catalogHistory") {
          return {
            urn: calledParams.urn_or_path,
            count: 2,
            events: [
              {
                seq: 1,
                stream_id: "entry/test",
                version: 1,
                event_type: "EntryRecorded",
                recorded_at: "2026-10-04T10:00:00Z",
                causation_id: "init-1",
                summary: "Recorded version 1",
              },
              {
                seq: 2,
                stream_id: "entry/test",
                version: 2,
                event_type: "EntryInvalidated",
                recorded_at: "2026-10-04T11:00:00Z",
                causation_id: "run-42",
                summary: "Invalidated by spec",
              },
            ],
          };
        }
        if (method === "catalogWhy") {
          return {
            target_urn: calledParams.urn_or_path,
            is_stale: true,
            root_cause: "urn:kervan:artifact:test:spec (Spec modified)",
            root_seq: 1,
            root_causation_id: "run-spec-1",
            chain: [
              {
                seq: 2,
                node: "urn:kervan:artifact:test:spec",
                relation: "wasInvalidatedBy",
                description: "Upstream spec changed",
                causation_id: "run-spec-1",
              },
            ],
            notes: ["Root cause is upstream spec"],
          };
        }
        return {};
      },
    };

    const bridge = new GatewayCommandBridge(mockClient, markdownFormatter);

    // Test list
    const listRes = await bridge.dispatch("/catalog", "list");
    assert.equal(calledMethod, "catalogList");
    assert.match(listRes!, /Central Catalog/);
    assert.match(listRes!, /Audit Report/);

    // Test status
    const statusRes = await bridge.dispatch("/catalog", "status docs/audit.md");
    assert.equal(calledMethod, "catalogFreshness");
    assert.equal(calledParams.urn_or_path, "docs/audit.md");
    assert.match(statusRes!, /Catalog Freshness/);
    assert.match(statusRes!, /FRESH/);

    // Test inspect
    const inspectRes = await bridge.dispatch(
      "/catalog",
      "inspect urn:kervan:artifact:kervan:audit",
    );
    assert.equal(calledMethod, "catalogGet");
    assert.equal(calledParams.urn_or_path, "urn:kervan:artifact:kervan:audit");
    assert.match(inspectRes!, /Catalog Entry/);
    assert.match(inspectRes!, /Audit Report/);

    // Test search
    const searchRes = await bridge.dispatch("/catalog", "search audit");
    assert.equal(calledMethod, "catalogQuery");
    assert.equal(calledParams.query, "audit");
    assert.match(searchRes!, /Catalog Search/);
    assert.match(searchRes!, /Audit Flow DAG/);

    // Test history
    const histRes = await bridge.dispatch(
      "/catalog",
      "history urn:kervan:artifact:kervan:audit --at 2",
    );
    assert.equal(calledMethod, "catalogHistory");
    assert.equal(calledParams.urn_or_path, "urn:kervan:artifact:kervan:audit");
    assert.equal(calledParams.at, "2");
    assert.match(histRes!, /Catalog History/);
    assert.match(histRes!, /\[seq 1\]/);
    assert.match(histRes!, /\[seq 2\]/);

    // Test why
    const whyRes = await bridge.dispatch(
      "/catalog",
      "why urn:kervan:artifact:kervan:audit --at 2",
    );
    assert.equal(calledMethod, "catalogWhy");
    assert.equal(calledParams.urn_or_path, "urn:kervan:artifact:kervan:audit");
    assert.equal(calledParams.at, "2");
    assert.match(whyRes!, /Causality & Staleness Explanation/);
    assert.match(whyRes!, /STALE/);
    assert.match(whyRes!, /Root Cause: urn:kervan:artifact:test:spec/);
    assert.match(whyRes!, /wasInvalidatedBy/);

    // Test sync
    const syncRes = await bridge.dispatch("/catalog", "sync");
    assert.match(syncRes!, /kervan-team catalog sync/);
  });

  it("dispatches /catalog decisions and filters decision memories", async () => {
    let calledMethod = "";
    const mockClient = {
      async request(method: string) {
        calledMethod = method;
        if (method === "memoryList") {
          return {
            count: 2,
            memories: [
              {
                id: "mem-dec-1",
                content: "Adopt SQLite for the event log",
                category: "decision",
                created_at: "2026-10-07T10:00:00Z",
                importance: 0.9,
                source: "urn:kervan:artifact:kervan:adr-001",
              },
              {
                id: "mem-fact-1",
                content: "The daemon listens on a Unix socket",
                category: "fact",
                created_at: "2026-10-07T10:00:00Z",
              },
            ],
          };
        }
        return {};
      },
    };

    const bridge = new GatewayCommandBridge(mockClient, markdownFormatter);
    const res = await bridge.dispatch("/catalog", "decisions");

    assert.equal(calledMethod, "memoryList");
    assert.match(res!, /Architectural Decisions/);
    assert.match(res!, /Adopt SQLite for the event log/);
    assert.match(res!, /urn:kervan:artifact:kervan:adr-001/);
    assert.doesNotMatch(res!, /Unix socket/);
  });

  it("reports an empty decision set with a backfill hint", async () => {
    const mockClient = {
      async request() {
        return {
          count: 1,
          memories: [{ id: "m1", content: "x", category: "fact" }],
        };
      },
    };
    const bridge = new GatewayCommandBridge(mockClient, markdownFormatter);
    const res = await bridge.dispatch("/catalog", "decisions");
    assert.match(res!, /No architectural decisions/);
    assert.match(res!, /extract-decisions/);
  });

  it("dispatches /mesh status and formats topology", async () => {
    const mockClient = {
      async request(method: string) {
        assert.equal(method, "meshStatus");
        return {
          enabled: true,
          node_id: "node_1",
          node_urn: "urn:kervan:node:1",
          alias: "alpha-node",
          bind_addr: "0.0.0.0",
          listen_port: 7100,
          active_peer_count: 2,
          pending_consent_count: 1,
          pinned_peer_count: 3,
        };
      },
    };
    const bridge = new GatewayCommandBridge(mockClient, markdownFormatter);
    const res = await bridge.dispatch("/mesh", "status");
    assert.match(res!, /Fleet Mesh Topology Status/);
    assert.match(res!, /alpha-node/);
    assert.match(res!, /urn:kervan:node:1/);
    assert.match(res!, /0\.0\.0\.0:7100/);
    assert.match(res!, /2 connected/);
    assert.match(res!, /1 pending approval/);
  });

  it("dispatches /mesh pair with direct endpoint and handles established", async () => {
    let pairedEndpoint = "";
    const mockClient = {
      async request(method: string, params: any) {
        assert.equal(method, "meshPair");
        pairedEndpoint = params.endpoint;
        return {
          status: "established",
          peer: {
            alias: "remote-peer",
            node_urn: "urn:kervan:node:remote",
            node_id: "remote_id",
            trust_tier: "worker",
          },
        };
      },
    };
    const bridge = new GatewayCommandBridge(mockClient, markdownFormatter);
    const res = await bridge.dispatch("/mesh", "pair 192.168.1.50:7100");
    assert.equal(pairedEndpoint, "192.168.1.50:7100");
    assert.match(res!, /Mesh Pairing Established!/);
    assert.match(res!, /remote-peer/);
    assert.match(res!, /worker/);
  });

  it("dispatches /mesh pair with direct endpoint and handles quarantined consent gate", async () => {
    const mockClient = {
      async request(method: string) {
        assert.equal(method, "meshPair");
        return {
          status: "pending_consent",
          candidate_peer: {
            alias: "new-peer",
            node_urn: "urn:kervan:node:new",
            node_id: "new_id",
          },
          sas_code: "543210",
        };
      },
    };
    const bridge = new GatewayCommandBridge(mockClient, markdownFormatter);
    const res = await bridge.dispatch("/mesh", "pair 10.0.0.5:7100");
    assert.match(res!, /Quarantined at Consent Gate/);
    assert.match(res!, /new-peer/);
    assert.match(res!, /543210/);
    assert.match(res!, /\/mesh approve new_id/);
  });

  it("dispatches /mesh pair with alias resolved via scan", async () => {
    let pairedEndpoint = "";
    const mockClient = {
      async request(method: string, params: any) {
        if (method === "meshScan") {
          return {
            discovered: [
              {
                alias: "peer-beta",
                node_id: "beta_id",
                node_urn: "urn:kervan:node:beta",
                endpoint: "192.168.1.99:7100",
              },
            ],
          };
        }
        if (method === "meshPair") {
          pairedEndpoint = params.endpoint;
          return {
            status: "established",
            peer: {
              alias: "peer-beta",
              node_urn: "urn:kervan:node:beta",
              node_id: "beta_id",
              trust_tier: "worker",
            },
          };
        }
        throw new Error(`Unexpected method ${method}`);
      },
    };
    const bridge = new GatewayCommandBridge(mockClient, markdownFormatter);
    const res = await bridge.dispatch("/mesh", "pair peer-beta");
    assert.equal(pairedEndpoint, "192.168.1.99:7100");
    assert.match(res!, /Mesh Pairing Established!/);
    assert.match(res!, /peer-beta/);
  });

  it("dispatches /mesh pair with unresolved alias returns actionable error", async () => {
    const mockClient = {
      async request(method: string) {
        if (method === "meshScan") {
          return { discovered: [] };
        }
        throw new Error(`Unexpected method ${method}`);
      },
    };
    const bridge = new GatewayCommandBridge(mockClient, markdownFormatter);
    const res = await bridge.dispatch("/mesh", "pair unknown-alias");
    assert.match(res!, /Cannot resolve 'unknown-alias' to an endpoint/);
    assert.match(res!, /Specify an endpoint directly/);
  });

  it("dispatches /session info and /session list", async () => {
    const mockClient = {
      async request(method: string) {
        if (method === "session.info") {
          return {
            session_id: "sess_12345",
            cwd: "/home/user/project",
            model: "claude-3-5-sonnet",
            message_count: 12,
            client_count: 1,
            created_at: "2026-10-14T10:00:00Z",
          };
        }
        if (method === "projectsList") {
          return {
            projects: [
              {
                id: "proj_1",
                name: "Main Repo",
                session_id: "sess_12345",
                cwd: "/home/user/project",
                last_accessed: "2026-10-14 10:00:00",
              },
            ],
          };
        }
        throw new Error(`Unexpected method ${method}`);
      },
    };
    const bridge = new GatewayCommandBridge(mockClient, markdownFormatter);
    const infoRes = await bridge.dispatch("/session", "");
    assert.match(infoRes!, /Session Info/);
    assert.match(infoRes!, /sess_12345/);
    assert.match(infoRes!, /claude-3-5-sonnet/);

    const listRes = await bridge.dispatch("/session", "list");
    assert.match(listRes!, /Active Sessions/);
    assert.match(listRes!, /Main Repo/);
    assert.match(listRes!, /sess_12345/);

    const aliasRes = await bridge.dispatch("/sessions", "");
    assert.match(aliasRes!, /Active Sessions/);
  });

  it("dispatches /config reload and /config show", async () => {
    let reloadCalled = false;
    const mockClient = {
      async request(method: string) {
        if (method === "config.reload") {
          reloadCalled = true;
          return {
            status: "ok",
            non_reloadable_ignored: ["listen_port"],
          };
        }
        if (method === "config.show") {
          // Wire shape {config: {...}} (scm_config_show, #1005).
          return {
            config: {
              model: "claude-3-5-sonnet",
              primary_profile: "default",
              mesh: { enabled: true },
            },
          };
        }
        throw new Error(`Unexpected method ${method}`);
      },
    };
    const bridge = new GatewayCommandBridge(mockClient, markdownFormatter);
    const reloadRes = await bridge.dispatch("/config", "reload");
    assert.equal(reloadCalled, true);
    assert.match(reloadRes!, /Configuration reloaded successfully/);
    assert.match(reloadRes!, /listen_port/);

    const showRes = await bridge.dispatch("/config", "show");
    assert.match(showRes!, /Configuration Overview/);
    assert.match(showRes!, /claude-3-5-sonnet/);
  });

  it("slash-command parity: all documented slash commands in docs/usage/slash-commands.md are registered or explicitly CLI-only", () => {
    const usagePath = fileURLToPath(
      new URL("../../docs/usage/slash-commands.md", import.meta.url),
    );
    assert.ok(
      fs.existsSync(usagePath),
      `docs/usage/slash-commands.md must exist at ${usagePath} for the parity check`,
    );
    // Normalize CRLF so the section regex holds on Windows checkouts too.
    const content = fs.readFileSync(usagePath, "utf8").replace(/\r\n/g, "\n");

    // Extract section 5 "Useful Slash Commands" code block
    const sectionMatch = content.match(
      /## 5\. Useful Slash Commands[^\n]*\n\n```([^\n]*\n[\s\S]*?)```/,
    );
    assert.ok(
      sectionMatch,
      "Should find Useful Slash Commands section in docs/usage/slash-commands.md",
    );

    const lines = sectionMatch[1].split("\n");
    const documentedCommands: { cmd: string; isCliOnly: boolean }[] = [];

    for (const line of lines) {
      const match = line.match(/^(\/[a-zA-Z0-9_]+)\s+(.*)$/);
      if (match) {
        const cmd = match[1];
        const rest = match[2];
        const isCliOnly = rest.includes("(CLI-only)");
        documentedCommands.push({ cmd, isCliOnly });
      }
    }

    assert.ok(
      documentedCommands.length >= 10,
      "Should extract documented slash commands",
    );

    for (const { cmd, isCliOnly } of documentedCommands) {
      const registered = isRegisteredCommand(cmd);
      if (isCliOnly) {
        // CLI-only commands must not be registered in the gateway bridge
        assert.ok(
          !registered,
          `${cmd} is marked CLI-only but is registered in CANONICAL_COMMAND_REGISTRY`,
        );
      } else {
        // Must be registered in gateway command bridge
        assert.ok(
          registered,
          `Documented command ${cmd} must be registered in CANONICAL_COMMAND_REGISTRY or marked (CLI-only) in docs/usage/slash-commands.md`,
        );
      }
    }
  });

  // ── Wire-true payload regression tests (pass 6) ──
  // The gateway renderers used to read phantom fields (res.crons, res.entries,
  // res.id, s.name) that never existed on the wire — each test pins the real
  // Rust handler shape with value assertions.

  it("renders /cron list from the wire { jobs, count } shape", async () => {
    const mockClient = {
      async request(method: string) {
        assert.equal(method, "cronList");
        return {
          jobs: [
            {
              id: "job-1",
              name: "nightly sweep",
              prompt: "sweep the catalog",
              schedule: "daily 03:00",
              cwd: null,
              enabled: true,
              created_at: "2026-11-12T00:00:00Z",
              last_run: null,
              last_result: null,
            },
          ],
          count: 1,
        };
      },
    };
    const bridge = new GatewayCommandBridge(mockClient, markdownFormatter);
    const output = await bridge.handleCron("");
    assert.match(output, /nightly sweep/);
    assert.match(output, /daily 03:00/);
    assert.ok(!output.includes("No cron jobs configured."));
  });

  it("renders /memory list from the wire { memories, count } shape", async () => {
    const mockClient = {
      async request(method: string) {
        assert.equal(method, "memoryList");
        return {
          memories: [
            {
              id: "mem-9",
              content: "deploy uses blue-green",
              category: "fact",
              created_at: "2026-11-12T00:00:00Z",
            },
          ],
          count: 1,
        };
      },
    };
    const bridge = new GatewayCommandBridge(mockClient, markdownFormatter);
    const output = await bridge.handleMemory("list");
    assert.match(output, /mem-9/);
    assert.match(output, /deploy uses blue-green/);
    assert.ok(!output.includes("No long-term memories stored."));
  });

  it("renders /memory add from the wire { memory, created } shape", async () => {
    const mockClient = {
      async request(method: string, params?: unknown) {
        assert.equal(method, "memoryAdd");
        assert.deepEqual(params, {
          content: "remember this",
          category: "general",
        });
        return {
          memory: {
            id: "mem-42",
            content: "remember this",
            category: "fact",
            created_at: "2026-11-12T00:00:00Z",
          },
          created: true,
        };
      },
    };
    const bridge = new GatewayCommandBridge(mockClient, markdownFormatter);
    const output = await bridge.handleMemory("add remember this");
    assert.match(output, /mem-42/);
    assert.ok(!output.includes("undefined"));
  });

  it("treats { cleared: 0 } as a successful /memory clear", async () => {
    const mockClient = {
      async request(method: string) {
        assert.equal(method, "memoryClear");
        return { cleared: 0 };
      },
    };
    const bridge = new GatewayCommandBridge(mockClient, markdownFormatter);
    const output = await bridge.handleMemory("clear");
    assert.match(output, /All Memories Cleared/);
    assert.match(output, /\(0\)/);
    assert.ok(!output.includes("Failed"));
  });

  it("renders /spec list names from the wire feature_name field", async () => {
    const mockClient = {
      async request(method: string) {
        assert.equal(method, "specList");
        return {
          specs: [
            {
              feature_name: "mesh-pairing",
              workflow: "requirements_first",
              phase: "requirements",
              spec_type: "feature",
              task_progress: null,
            },
          ],
        };
      },
    };
    const bridge = new GatewayCommandBridge(mockClient, markdownFormatter);
    const output = await bridge.handleSpec("list");
    assert.match(output, /mesh-pairing/);
    assert.match(output, /requirements_first/);
    assert.match(output, /feature/);
    assert.ok(!output.includes("No specs found."));
  });

  it("renders /spec show phase from the wire phase field", async () => {
    const mockClient = {
      async request(method: string, params?: unknown) {
        assert.equal(method, "specShow");
        assert.deepEqual(params, { feature_name: "mesh-pairing" });
        return {
          feature_name: "mesh-pairing",
          workflow: "requirements_first",
          phase: "requirements_complete",
          spec_type: "bugfix",
          task_progress: { total: 4, completed: 1, in_progress: 1 },
        };
      },
    };
    const bridge = new GatewayCommandBridge(mockClient, markdownFormatter);
    const output = await bridge.handleSpec("show mesh-pairing");
    assert.match(output, /mesh-pairing/);
    assert.match(output, /requirements_complete/);
    assert.match(output, /1\/4 completed/);
  });

  it("renders /tasks statuses from the externally-tagged wire enum", async () => {
    const mockClient = {
      async request(method: string) {
        assert.equal(method, "taskList");
        return {
          tasks: [
            {
              id: "t1",
              description: "compile docs",
              status: "Running",
              created_at: "2026-11-12T00:00:00Z",
              completed_at: null,
              result: null,
              on_completion: null,
            },
            {
              id: "t2",
              description: "index assets",
              status: { Failed: "disk full" },
              created_at: "2026-11-12T00:00:00Z",
              completed_at: null,
              result: null,
              on_completion: null,
            },
          ],
          count: 2,
        };
      },
    };
    const bridge = new GatewayCommandBridge(mockClient, markdownFormatter);
    const output = await bridge.handleTasks();
    assert.match(output, /t1.*\[Running\]/);
    assert.match(output, /Failed: disk full/);
  });
});

describe("/export argument forwarding (#471)", () => {
  it("passes the optional output path through dispatch", async () => {
    let seenParams: unknown;
    const mockClient = {
      async request(_method: string, params?: unknown) {
        seenParams = params;
        return {
          file_path: "/tmp/out.json",
          message_count: 2,
          size_bytes: 2048,
        };
      },
    };
    const bridge = new GatewayCommandBridge(mockClient, markdownFormatter);
    const out = await bridge.dispatch("/export", "/tmp/chosen.json");
    assert.deepEqual(seenParams, { output_path: "/tmp/chosen.json" });
    assert.match(out ?? "", /Conversation Exported/);

    await bridge.dispatch("/export", "");
    assert.deepEqual(seenParams, {});
  });

  it("/mcp forwards refresh arguments (#527)", async () => {
    let seenMethod = "";
    let seenParams: unknown;
    const mockClient = {
      async request(method: string, params?: unknown) {
        seenMethod = method;
        seenParams = params;
        if (method === "mcpRefresh") {
          // Wire shape (shared_client/mcp.rs): servers with runtime + count.
          return {
            servers: [
              { name: "fs-server", runtime: { state: "ready" } },
              { name: "broken", runtime: { state: "failed" } },
            ],
            count: 2,
          };
        }
        return { servers: [] };
      },
    };
    const bridge = new GatewayCommandBridge(mockClient, markdownFormatter);
    const out = await bridge.dispatch("/mcp", "refresh fs-server");
    assert.equal(seenMethod, "mcpRefresh");
    assert.deepEqual(seenParams, { server: "fs-server" });
    assert.match(out ?? "", /MCP Refreshed/);
    assert.match(out ?? "", /Servers: fs-server, broken/);
    assert.match(out ?? "", /Failed: broken/);
  });

  it("/team run does not strip the word 'in' from task prompt (#527)", async () => {
    let seenParams: unknown;
    const mockClient = {
      async request(_method: string, params?: unknown) {
        seenParams = params;
        return {
          team_id: "team_1",
          status: "running",
          member_count: 2,
        };
      },
    };
    const bridge = new GatewayCommandBridge(mockClient, markdownFormatter);
    await bridge.dispatch("/team", "run fix the bug in server.ts");
    assert.deepEqual(seenParams, {
      task: "fix the bug in server.ts",
      mode: "parallel",
      count: 2,
      project: undefined,
    });
  });

  it("project navigation failure does not corrupt lastProjectSession (#527)", async () => {
    const mockClient = {
      async request(method: string) {
        if (method === "projectsSwitch") {
          throw new Error("RPC failed");
        }
        return {};
      },
    };
    const bridge = new GatewayCommandBridge(mockClient, markdownFormatter);
    bridge.lastProjectSession = "initial_session";
    bridge.currentSessionId = "current_session";

    await assert.rejects(async () => {
      await bridge.handleProjects("focus non_existent");
    }, /RPC failed/);

    assert.equal(bridge.lastProjectSession, "initial_session");
  });
});

describe("task/cron/spec subcommands never fall through to a mutation (#628)", () => {
  it("/task list lists tasks instead of creating one", async () => {
    const calls: string[] = [];
    const mockClient = {
      async request(method: string) {
        calls.push(method);
        return { tasks: [], count: 0 };
      },
    };
    const bridge = new GatewayCommandBridge(mockClient, markdownFormatter);
    const output = await bridge.handleTask("list");
    assert.deepEqual(calls, ["taskList"]);
    assert.match(output, /No background tasks/);
  });

  it("/task status <id> reads the task instead of creating one", async () => {
    let seen: unknown;
    const mockClient = {
      async request(method: string, params?: unknown) {
        assert.equal(method, "taskStatus");
        seen = params;
        return {
          id: "t-9",
          description: "scan the logs",
          status: "Running",
          created_at: "2026-11-12T00:00:00Z",
          completed_at: null,
          result: null,
          on_completion: null,
        };
      },
    };
    const bridge = new GatewayCommandBridge(mockClient, markdownFormatter);
    const output = await bridge.handleTask("status t-9");
    assert.deepEqual(seen, { task_id: "t-9" });
    assert.match(output, /Running/);
    assert.match(output, /scan the logs/);
  });

  it("/task status without an id shows usage and calls nothing", async () => {
    let called = false;
    const mockClient = {
      async request() {
        called = true;
        return {};
      },
    };
    const bridge = new GatewayCommandBridge(mockClient, markdownFormatter);
    const output = await bridge.handleTask("status");
    assert.match(output, /Usage/);
    assert.equal(called, false);
  });

  it('/task run "description" strips the verb and creates the task', async () => {
    let seen: unknown;
    const mockClient = {
      async request(method: string, params?: unknown) {
        assert.equal(method, "taskCreate");
        seen = params;
        return { task_id: "t-1" };
      },
    };
    const bridge = new GatewayCommandBridge(mockClient, markdownFormatter);
    await bridge.handleTask('run "fix the parser"');
    assert.deepEqual(seen, {
      description: "fix the parser",
      prompt: "fix the parser",
    });
  });

  it("multi-word text starting with a subcommand word still creates a task", async () => {
    let seen: unknown;
    const mockClient = {
      async request(method: string, params?: unknown) {
        assert.equal(method, "taskCreate");
        seen = params;
        return { task_id: "t-2" };
      },
    };
    const bridge = new GatewayCommandBridge(mockClient, markdownFormatter);
    await bridge.handleTask("list the pending invoices");
    assert.deepEqual(seen, {
      description: "list the pending invoices",
      prompt: "list the pending invoices",
    });
  });

  it("/cron add parses quoted name/schedule and forwards the prompt", async () => {
    let seen: unknown;
    const mockClient = {
      async request(method: string, params?: unknown) {
        assert.equal(method, "cronAdd");
        seen = params;
        return {
          job: {
            id: "c-1",
            name: "nightly",
            prompt: "sweep logs",
            schedule: "every 1h",
            cwd: null,
            enabled: true,
            created_at: "2026-11-12T00:00:00Z",
            last_run: null,
            last_result: null,
          },
        };
      },
    };
    const bridge = new GatewayCommandBridge(mockClient, markdownFormatter);
    const output = await bridge.handleCron(
      'add "nightly" "every 1h" sweep logs',
    );
    assert.deepEqual(seen, {
      name: "nightly",
      schedule: "every 1h",
      prompt: "sweep logs",
    });
    assert.match(output, /c-1/);
    assert.match(output, /nightly/);
  });

  it("/cron add without quoted args shows usage and calls nothing", async () => {
    let called = false;
    const mockClient = {
      async request() {
        called = true;
        return {};
      },
    };
    const bridge = new GatewayCommandBridge(mockClient, markdownFormatter);
    const output = await bridge.handleCron("add nightly every hour");
    assert.match(output, /Usage/);
    assert.equal(called, false);
  });

  it("/spec edit forwards the phase and returns the doc content", async () => {
    let seen: unknown;
    const mockClient = {
      async request(method: string, params?: unknown) {
        assert.equal(method, "specEdit");
        seen = params;
        return {
          feature_name: "mesh",
          phase: "design",
          content: "# Design doc",
        };
      },
    };
    const bridge = new GatewayCommandBridge(mockClient, markdownFormatter);
    const output = await bridge.handleSpec("edit mesh design");
    assert.deepEqual(seen, { feature_name: "mesh", phase: "design" });
    assert.match(output, /Design doc/);
  });

  it("/spec edit without a name shows usage and calls nothing", async () => {
    let called = false;
    const mockClient = {
      async request() {
        called = true;
        return {};
      },
    };
    const bridge = new GatewayCommandBridge(mockClient, markdownFormatter);
    const output = await bridge.handleSpec("edit");
    assert.match(output, /Usage/);
    assert.equal(called, false);
  });

  it("every canonical command has a dispatch case and /quit returns disconnect message (#673)", async () => {
    const src = fs.readFileSync(
      fileURLToPath(new URL("./commandBridge.ts", import.meta.url)),
      "utf-8",
    );
    const dispatchStart = src.indexOf("async dispatch(");
    const dispatchEnd = src.indexOf("formatTasks(", dispatchStart);
    const dispatchBody = src.slice(dispatchStart, dispatchEnd);
    const cases = new Set(
      [...dispatchBody.matchAll(/case\s+"(\/[a-z_-]+)"\s*:/g)].map((m) => m[1]),
    );
    const canonical = new Set(Object.keys(CANONICAL_COMMAND_REGISTRY));
    const missing = [...canonical].filter((c) => !cases.has(c));
    assert.deepEqual(missing, [], "canonical commands missing dispatch case");

    const bridge = new GatewayCommandBridge(
      {
        async request() {
          return {};
        },
      },
      markdownFormatter,
    );
    const quitOut = await bridge.dispatch("/quit");
    assert.ok(quitOut && quitOut.length > 0);
  });

  it("privileged commands are refused in non-DM auth contexts without calling IPC (#672)", async () => {
    let ipcCalls = 0;
    const mockClient = {
      async request() {
        ipcCalls++;
        return {};
      },
    };
    const bridge = new GatewayCommandBridge(mockClient, markdownFormatter);
    for (const [cmd, def] of Object.entries(CANONICAL_COMMAND_REGISTRY)) {
      if (def.privileged) {
        assert.equal(isPrivilegedCommand(cmd), true);
        const out = await bridge.dispatch(cmd, "", undefined, {
          isPrivateChat: false,
          transport: "web",
        });
        assert.match(out ?? "", /only available in a direct message/);
      }
    }
    assert.equal(ipcCalls, 0);

    // Non-privileged commands are allowed in non-DM contexts
    const helpOut = await bridge.dispatch("/help", "", undefined, {
      isPrivateChat: false,
      transport: "web",
    });
    assert.ok(helpOut && helpOut.length > 0);
  });
});
