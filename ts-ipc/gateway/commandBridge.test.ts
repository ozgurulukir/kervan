import { describe, it } from "node:test";
import * as assert from "node:assert/strict";
import {
  GatewayCommandBridge,
  parseCommand,
  isRegisteredCommand,
} from "./commandBridge.js";
import { markdownFormatter } from "./formatters/markdown.js";

describe("Gateway CommandBridge", () => {
  it("parseCommand parses slash command and arguments", () => {
    assert.equal(parseCommand("not a command"), null);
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

  it("isRegisteredCommand detects known commands", () => {
    assert.equal(isRegisteredCommand("/tools"), true);
    assert.equal(isRegisteredCommand("/compact"), true);
    assert.equal(isRegisteredCommand("/unknown_foo"), false);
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
              total_agents: 3,
              completed_agents: 3,
              failed_agents: 0,
              total_tokens: 1500,
              total_cost_usd: 0.02,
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
    assert.match(output, /3\/3/);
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
              { id: "agent-1", role: "scanner", status: "completed" },
              { id: "agent-2", role: "verifier", status: "running" },
            ],
            total_tokens: 800,
            total_cost_usd: 0.012,
          },
          summary: {
            id: "team-456",
            mode: "parallel",
            status: "running",
            task: "Analyze dependencies",
            total_agents: 2,
            completed_agents: 1,
            failed_agents: 0,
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
});
