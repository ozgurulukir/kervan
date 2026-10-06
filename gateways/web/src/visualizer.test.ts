import { test, describe } from "node:test";
import assert from "node:assert/strict";
import {
  escapeMermaidId,
  escapeMermaidLabel,
  normalizeWhyToGraph,
  generateCausalMermaid,
  generateTeamMermaid,
  type WhyExplanationInput,
  type CausalGraphData,
  type TeamDefinition,
} from "./visualizer.js";

describe("visualizer module", () => {
  describe("escapeMermaidId", () => {
    test("preserves valid alphanumeric and underscore ids", () => {
      assert.equal(escapeMermaidId("agent_1"), "agent_1");
      assert.equal(escapeMermaidId("WorkerTaskA"), "WorkerTaskA");
    });

    test("replaces colons, hyphens, and slashes with underscores", () => {
      assert.equal(
        escapeMermaidId("urn:baoclaw:artifact:proj:report"),
        "urn_baoclaw_artifact_proj_report",
      );
      assert.equal(escapeMermaidId("task-run/01"), "task_run_01");
    });

    test("prefixes leading digits with n_", () => {
      assert.equal(escapeMermaidId("123node"), "n_123node");
      assert.equal(escapeMermaidId("9"), "n_9");
    });

    test("falls back to 'node' for empty string", () => {
      assert.equal(escapeMermaidId(""), "node");
    });
  });

  describe("escapeMermaidLabel", () => {
    test("escapes double quotes and angle brackets", () => {
      const input = 'Artifact "spec" <v1.0>';
      const result = escapeMermaidLabel(input);
      assert.equal(result, "Artifact #quot;spec#quot; &lt;v1.0&gt;");
    });

    test("converts newlines to <br/> tags", () => {
      const input = "Step 1\nStep 2\r\nStep 3";
      const result = escapeMermaidLabel(input);
      assert.equal(result, "Step 1<br/>Step 2<br/>Step 3");
    });

    test("handles empty text gracefully", () => {
      assert.equal(escapeMermaidLabel(""), "");
    });
  });

  describe("normalizeWhyToGraph", () => {
    test("returns raw nodes and edges if already structured", () => {
      const raw: CausalGraphData = {
        nodes: [{ id: "n1", label: "Node 1", kind: "Entity" }],
        edges: [{ from: "n1", to: "n2", kind: "WasDerivedFrom" }],
      };
      const res = normalizeWhyToGraph(raw);
      assert.equal(res.nodes.length, 1);
      assert.equal(res.edges.length, 1);
    });

    test("creates fresh single-node graph for fresh URN", () => {
      const why: WhyExplanationInput = {
        target_urn: "urn:baoclaw:artifact:proj:spec",
        is_stale: false,
        notes: ["Entry is fresh; no staleness detected."],
      };
      const res = normalizeWhyToGraph(why);
      assert.equal(res.nodes.length, 1);
      assert.equal(res.nodes[0].id, "urn:baoclaw:artifact:proj:spec");
      assert.equal(res.nodes[0].is_stale, false);
      assert.equal(res.edges.length, 0);
    });

    test("creates causal chain and connects root cause", () => {
      const why: WhyExplanationInput = {
        target_urn: "urn:baoclaw:artifact:proj:binary",
        is_stale: true,
        root_cause: "urn:baoclaw:artifact:proj:spec",
        root_seq: 14,
        chain: [
          {
            seq: 18,
            node: "urn:baoclaw:artifact:proj:impl",
            relation: "WasInvalidatedBy",
            description: "Upstream impl changed",
          },
        ],
      };
      const res = normalizeWhyToGraph(why);
      assert.equal(res.nodes.length, 3);
      assert.equal(res.edges.length, 2);
      assert.equal(res.edges[0].kind, "WasInvalidatedBy");
      assert.equal(res.edges[1].kind, "WasInvalidatedBy");
    });
  });

  describe("generateCausalMermaid", () => {
    test("generates valid Mermaid flowchart for fresh artifact", () => {
      const mermaid = generateCausalMermaid({
        target_urn: "urn:baoclaw:artifact:proj:readme",
        is_stale: false,
      });

      assert.match(mermaid, /^graph TD/);
      assert.match(
        mermaid,
        /urn_baoclaw_artifact_proj_readme\["📄 readme"\]:::freshNode/,
      );
      assert.match(mermaid, /classDef freshNode/);
      assert.match(mermaid, /classDef staleNode/);
    });

    test("generates valid Mermaid diagram with Entity, Activity, and Agent nodes", () => {
      const input: CausalGraphData = {
        nodes: [
          {
            id: "urn:baoclaw:artifact:doc",
            label: "doc",
            kind: "Entity",
            is_stale: false,
          },
          { id: "act:build:1", label: "Build Step", kind: "Activity" },
          { id: "agent:coder:1", label: "Coder Agent", kind: "Agent" },
          {
            id: "urn:baoclaw:artifact:stale",
            label: "stale_doc",
            kind: "Entity",
            is_stale: true,
          },
        ],
        edges: [
          {
            from: "urn:baoclaw:artifact:doc",
            to: "act:build:1",
            kind: "WasGeneratedBy",
          },
          { from: "act:build:1", to: "agent:coder:1", kind: "WasDerivedFrom" },
          {
            from: "urn:baoclaw:artifact:stale",
            to: "act:build:1",
            kind: "WasInvalidatedBy",
          },
        ],
      };

      const mermaid = generateCausalMermaid(input);
      assert.match(mermaid, /urn_baoclaw_artifact_doc\["📄 doc"\]:::freshNode/);
      assert.match(
        mermaid,
        /act_build_1\{\{"⚡ Build Step"\}\}:::activityNode/,
      );
      assert.match(
        mermaid,
        /agent_coder_1\(\["🤖 Coder Agent"\]\):::agentNode/,
      );
      assert.match(
        mermaid,
        /urn_baoclaw_artifact_stale\["📄 stale_doc"\]:::staleNode/,
      );

      // Edge assertions
      assert.match(mermaid, /==>\|generated by\|/);
      assert.match(mermaid, /-->\|derived from\|/);
      assert.match(mermaid, /-\.->\|invalidated by\|/);
    });
  });

  describe("generateTeamMermaid", () => {
    test("generates valid Mermaid flowchart for team task DAG", () => {
      const teamDef: TeamDefinition = {
        id: "team-alpha",
        name: "Feature Team",
        agents: [
          { id: "planner", name: "Planner", status: "completed" },
          {
            id: "coder",
            name: "Coder",
            status: "running",
            dependencies: ["planner"],
          },
          {
            id: "tester",
            name: "Tester",
            status: "pending",
            dependencies: ["coder"],
          },
        ],
      };

      const mermaid = generateTeamMermaid(teamDef);
      assert.match(mermaid, /^graph LR/);
      assert.match(
        mermaid,
        /planner\["Planner<br\/><i>completed<\/i>"\]:::status_completed/,
      );
      assert.match(
        mermaid,
        /coder\["Coder<br\/><i>running<\/i>"\]:::status_running/,
      );
      assert.match(
        mermaid,
        /tester\["Tester<br\/><i>pending<\/i>"\]:::status_pending/,
      );
      assert.match(mermaid, /planner --> coder/);
      assert.match(mermaid, /coder --> tester/);
      assert.match(mermaid, /classDef status_running/);
    });

    test("applies active status overrides", () => {
      const teamDef: TeamDefinition = {
        agents: [
          { id: "agent_a", name: "Agent A", status: "pending" },
          { id: "agent_b", name: "Agent B", status: "pending" },
        ],
      };

      const overrides = {
        agent_a: "running",
        agent_b: "failed",
      };

      const mermaid = generateTeamMermaid(teamDef, overrides);
      assert.match(
        mermaid,
        /agent_a\["Agent A<br\/><i>running<\/i>"\]:::status_running/,
      );
      assert.match(
        mermaid,
        /agent_b\["Agent B<br\/><i>failed<\/i>"\]:::status_failed/,
      );
    });

    test("handles empty or null team definition gracefully", () => {
      const mermaidNull = generateTeamMermaid(null);
      assert.match(mermaidNull, /emptyTeam\["No active team"\]/);
      const mermaidEmpty = generateTeamMermaid({ agents: [] });
      assert.match(mermaidEmpty, /emptyTeam\["No active team"\]/);
    });
  });

  describe("edge cases & defensive fallbacks", () => {
    test("hashes non-ASCII identifiers uniquely to prevent collisions", () => {
      const id1 = escapeMermaidId("测试A");
      const id2 = escapeMermaidId("测试B");
      assert.match(id1, /^n_/);
      assert.match(id2, /^n_/);
      assert.notEqual(id1, id2);
    });

    test("normalizeWhyToGraph handles null or non-object input", () => {
      const resNull = normalizeWhyToGraph(null as any);
      assert.deepEqual(resNull, { nodes: [], edges: [] });
      const resUndef = normalizeWhyToGraph(undefined as any);
      assert.deepEqual(resUndef, { nodes: [], edges: [] });
    });

    test("generateCausalMermaid returns fallback diagram for empty data", () => {
      const mermaid = generateCausalMermaid({} as any);
      assert.match(mermaid, /emptyNode\["No graph data"\]/);
    });
  });
});
